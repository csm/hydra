//! Streaming uploads. Each stream sends a u32 request length, u64 size, and
//! request bytes (all integers big endian), waits for authorization, then
//! sends exactly size bytes and FIN. A final status follows sink finalization.
use super::*;

pub const UPLOAD_ALPN: &[u8] = b"hydra/upload/1";

/// Receives unverified bytes; applications must validate them before committing.
pub trait UploadSink: Send + 'static {
    fn write_chunk(&mut self, chunk: &[u8]) -> Result<()>;
    /// Called after the complete payload and FIN arrive. Finalization may
    /// complete even if the client disconnects before receiving the reply.
    fn finish(self: Box<Self>) -> Result<()>;
}

pub struct UploadHandler<F> {
    limits: BulkLimits,
    handler: Arc<F>,
}
impl<F> std::fmt::Debug for UploadHandler<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UploadHandler")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}
impl<F> UploadHandler<F> {
    pub fn new(limits: BulkLimits, handler: F) -> Result<Self> {
        limits.validate()?;
        Ok(Self {
            limits,
            handler: Arc::new(handler),
        })
    }
}

// Reset both halves on cancellation or failure. Explicit FIN remains intact on success.
struct Streams {
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
    done: bool,
}
impl Drop for Streams {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.send.reset(1u32.into());
            let _ = self.recv.stop(1u32.into());
        }
    }
}

async fn status(
    send: &mut iroh::endpoint::SendStream,
    error: Option<&anyhow::Error>,
    limits: BulkLimits,
) -> Result<()> {
    let message = error.map(|e| format!("{e:#}"));
    let bytes = message.as_deref().map(truncate_message).unwrap_or_default();
    let mut reply = vec![if error.is_some() {
        STATUS_ERROR
    } else {
        STATUS_OK
    }];
    reply.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    reply.extend_from_slice(bytes);
    write_idle(send, &reply, limits).await
}
async fn read_status(recv: &mut iroh::endpoint::RecvStream, limits: BulkLimits) -> Result<()> {
    let mut head = [0; 3];
    timeout(limits.idle_timeout, recv.read_exact(&mut head))
        .await
        .context("upload status timeout")??;
    let len = u16::from_be_bytes([head[1], head[2]]) as usize;
    if len > MAX_ERROR_BYTES || (head[0] == STATUS_OK && len != 0) {
        bail!("invalid upload status length");
    }
    let mut msg = vec![0; len];
    timeout(limits.idle_timeout, recv.read_exact(&mut msg))
        .await
        .context("upload status timeout")??;
    match head[0] {
        STATUS_OK => Ok(()),
        STATUS_ERROR => Err(Refused(String::from_utf8_lossy(&msg).into_owned()).into()),
        _ => bail!("invalid upload status"),
    }
}

impl Transport {
    /// Uploads the complete source on every call. The receiver validates its contents.
    pub async fn upload_bulk(
        &self,
        peer: EndpointAddr,
        request: &[u8],
        mut source: impl Source,
    ) -> Result<()> {
        let limits = self.bulk_limits;
        if request.len() > limits.max_request_bytes || request.len() > u32::MAX as usize {
            bail!("upload request exceeds limit");
        }
        let id = peer.id;
        let deadline = tokio::time::Instant::now() + limits.open_timeout;
        let conn = tokio::time::timeout_at(deadline, async {
            let peer = filter_hint(peer, &self.allowed_relays, self.policy);
            let slot = self
                .upload_connections
                .lock()
                .await
                .entry(peer.id)
                .or_default()
                .clone();
            let mut guard = slot.lock().await;
            if guard.as_ref().is_some_and(|c| c.close_reason().is_some()) {
                *guard = None;
            }
            if guard.is_none() {
                *guard = Some(
                    self.endpoint()
                        .connect(peer, UPLOAD_ALPN)
                        .await
                        .context("connect upload")?,
                );
            }
            Ok::<_, anyhow::Error>(guard.as_ref().unwrap().clone())
        })
        .await
        .context("upload connect timed out")??;
        let stable_id = conn.stable_id();
        let result = async {
            let (send, recv) = tokio::time::timeout_at(deadline, conn.open_bi())
                .await
                .context("upload stream open timed out")??;
            let mut streams = Streams {
                send,
                recv,
                done: false,
            };
            let size = source.len();
            let open = async {
                let mut header = Vec::with_capacity(12 + request.len());
                header.extend_from_slice(&(request.len() as u32).to_be_bytes());
                header.extend_from_slice(&size.to_be_bytes());
                header.extend_from_slice(request);
                streams.send.write_all(&header).await?;
                read_status(&mut streams.recv, limits).await
            };
            tokio::time::timeout_at(deadline, open)
                .await
                .context("upload authorization timed out")??;
            let mut buf = vec![0; limits.chunk_bytes];
            let mut position = 0;
            while position < size {
                let want = buf
                    .len()
                    .min(usize::try_from(size - position).unwrap_or(usize::MAX));
                let (src, buffer, read) = timeout(
                    limits.idle_timeout,
                    tokio::task::spawn_blocking(move || {
                        let read = source.read_at(position, &mut buf[..want]);
                        (source, buf, read)
                    }),
                )
                .await
                .context("upload source timed out")??;
                source = src;
                buf = buffer;
                let n = read.context("upload source read")?;
                if n == 0 || n > want {
                    bail!("invalid upload source length");
                }
                write_idle(&mut streams.send, &buf[..n], limits).await?;
                position += n as u64;
            }
            streams.send.finish().context("finish upload")?;
            read_status(&mut streams.recv, limits).await?;
            let mut extra = [0];
            if timeout(limits.idle_timeout, streams.recv.read(&mut extra))
                .await
                .context("upload final status timeout")??
                .is_some()
            {
                bail!("trailing upload status bytes");
            }
            streams.done = true;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(e) = &result
            && !e.is::<Refused>()
        {
            let slot = self.upload_connections.lock().await.get(&id).cloned();
            if let Some(slot) = slot {
                let mut guard = slot.lock().await;
                if guard.as_ref().is_some_and(|c| c.stable_id() == stable_id) {
                    *guard = None;
                }
            }
        }
        result
    }
}

async fn serve_upload<F, Fut>(
    limits: BulkLimits,
    handler: Arc<F>,
    peer: EndpointId,
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
) -> Result<()>
where
    F: Fn(EndpointId, Vec<u8>, u64) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Box<dyn UploadSink>>> + Send + 'static,
{
    let mut streams = Streams {
        send,
        recv,
        done: false,
    };
    let deadline = tokio::time::Instant::now() + limits.open_timeout;
    let (request, size) = tokio::time::timeout_at(deadline, async {
        let mut header = [0; 12];
        streams.recv.read_exact(&mut header).await?;
        let len = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        let size = u64::from_be_bytes(header[4..].try_into().unwrap());
        if len > limits.max_request_bytes {
            bail!("upload request exceeds limit");
        }
        let mut request = vec![0; len];
        streams.recv.read_exact(&mut request).await?;
        Ok::<_, anyhow::Error>((request, size))
    })
    .await
    .context("upload header timed out")??;
    let mut sink = match tokio::time::timeout_at(deadline, handler(peer, request, size))
        .await
        .context("upload handler timed out")?
    {
        Ok(sink) => sink,
        Err(e) => {
            tokio::time::timeout_at(deadline, status(&mut streams.send, Some(&e), limits))
                .await
                .context("upload authorization status timed out")??;
            streams.send.finish()?;
            let _ = streams.recv.stop(1u32.into());
            streams.done = true;
            let _ = tokio::time::timeout_at(deadline, streams.send.stopped()).await;
            return Err(e);
        }
    };
    tokio::time::timeout_at(deadline, status(&mut streams.send, None, limits))
        .await
        .context("upload authorization status timed out")??;
    let mut buf = vec![0; limits.chunk_bytes];
    let mut received = 0;
    while received < size {
        let want = buf
            .len()
            .min(usize::try_from(size - received).unwrap_or(usize::MAX));
        let n = timeout(limits.idle_timeout, streams.recv.read(&mut buf[..want]))
            .await
            .context("upload read timeout")??
            .ok_or_else(|| anyhow!("short upload"))?;
        let (s, b, result) = timeout(
            limits.idle_timeout,
            tokio::task::spawn_blocking(move || {
                let result = sink.write_chunk(&buf[..n]);
                (sink, buf, result)
            }),
        )
        .await
        .context("upload sink timeout")??;
        sink = s;
        buf = b;
        result.context("upload sink write")?;
        received += n as u64;
    }
    let mut extra = [0];
    if timeout(limits.idle_timeout, streams.recv.read(&mut extra))
        .await
        .context("upload FIN timeout")??
        .is_some()
    {
        bail!("trailing upload bytes");
    }
    let result = tokio::task::spawn_blocking(move || sink.finish())
        .await
        .context("join upload finalization")?;
    status(&mut streams.send, result.as_ref().err(), limits).await?;
    streams.send.finish()?;
    streams.done = true;
    let _ = timeout(limits.idle_timeout, streams.send.stopped()).await;
    result
}
impl<F, Fut> ProtocolHandler for UploadHandler<F>
where
    F: Fn(EndpointId, Vec<u8>, u64) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Box<dyn UploadSink>>> + Send + 'static,
{
    async fn accept(&self, conn: Connection) -> std::result::Result<(), AcceptError> {
        let permits = Arc::new(Semaphore::new(MAX_STREAMS_PER_CONNECTION));
        let mut tasks = JoinSet::new();
        let peer = conn.remote_id();
        loop {
            let permit = permits
                .clone()
                .acquire_owned()
                .await
                .expect("semaphore open");
            let (send, recv) = match conn.accept_bi().await {
                Ok(s) => s,
                Err(_) => return Ok(()),
            };
            while tasks.try_join_next().is_some() {}
            let (limits, handler) = (self.limits, self.handler.clone());
            tasks.spawn(async move {
                let _permit = permit;
                let _ = serve_upload(limits, handler, peer, send, recv).await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{Config, Limits, Policy};
    use iroh::protocol::Router;
    use std::sync::Mutex;

    struct MemorySource(Vec<u8>);
    impl Source for MemorySource {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            let data = &self.0[offset as usize..];
            let n = data.len().min(buf.len());
            buf[..n].copy_from_slice(&data[..n]);
            Ok(n)
        }
    }
    struct FailingSource(Arc<(Mutex<bool>, std::sync::Condvar)>);
    impl Source for FailingSource {
        fn len(&self) -> u64 {
            2
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            if offset == 0 {
                buf[0] = 42;
                Ok(1)
            } else {
                let (lock, ready) = &*self.0;
                let received = lock.lock().unwrap();
                let (received, _) = ready
                    .wait_timeout_while(received, Duration::from_secs(3), |received| !*received)
                    .unwrap();
                assert!(*received, "first chunk was not received");
                Err(io::Error::other("source interrupted"))
            }
        }
    }
    struct Sink {
        bytes: Vec<u8>,
        saved: Arc<Mutex<Vec<Vec<u8>>>>,
        fail: bool,
        received: Arc<(Mutex<bool>, std::sync::Condvar)>,
    }
    impl UploadSink for Sink {
        fn write_chunk(&mut self, chunk: &[u8]) -> Result<()> {
            self.bytes.extend_from_slice(chunk);
            let (lock, ready) = &*self.received;
            *lock.lock().unwrap() = true;
            ready.notify_one();
            Ok(())
        }
        fn finish(self: Box<Self>) -> Result<()> {
            if self.fail {
                bail!("finish rejected");
            }
            self.saved.lock().unwrap().push(self.bytes);
            Ok(())
        }
    }
    fn config() -> Config {
        Config {
            policy: Policy::Any,
            relays: vec![],
            secret_key: None,
            bind_addr: Some("127.0.0.1:0".parse().unwrap()),
            ca_tls_config: None,
            limits: Limits::default(),
        }
    }
    #[tokio::test]
    async fn upload_replay_refusal_finish_and_framing() {
        let server = Transport::bind(config(), |_| {}).await.unwrap();
        let saved = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let handler = UploadHandler::new(BulkLimits::default(), {
            let saved = saved.clone();
            let received = received.clone();
            move |_, req: Vec<u8>, _| {
                let saved = saved.clone();
                let received = received.clone();
                async move {
                    if req == b"deny" {
                        bail!("denied");
                    }
                    Ok(Box::new(Sink {
                        bytes: Vec::new(),
                        saved,
                        fail: req == b"finish",
                        received,
                    }) as Box<dyn UploadSink>)
                }
            }
        })
        .unwrap();
        let router = Router::builder(server.endpoint().clone())
            .accept(UPLOAD_ALPN, handler)
            .spawn();
        let client = Transport::bind(config(), |_| {}).await.unwrap();
        let addr = timeout(Duration::from_secs(3), async {
            loop {
                let addr = server.endpoint().addr();
                if !addr.addrs.is_empty() {
                    break addr;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let data: Vec<u8> = (0..1_200_001usize).map(|i| (i % 251) as u8).collect();
        for _ in 0..2 {
            client
                .upload_bulk(addr.clone(), b"ok", MemorySource(data.clone()))
                .await
                .unwrap();
        }
        assert_eq!(*saved.lock().unwrap(), vec![data.clone(), data.clone()]);
        for request in [b"deny".as_slice(), b"finish".as_slice()] {
            let err = client
                .upload_bulk(addr.clone(), request, MemorySource(vec![1]))
                .await
                .unwrap_err();
            assert!(err.is::<Refused>(), "{err:#}");
        }
        *received.0.lock().unwrap() = false;
        let err = client
            .upload_bulk(addr.clone(), b"ok", FailingSource(received))
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("source interrupted"));
        client
            .upload_bulk(addr.clone(), b"ok", MemorySource(vec![42, 43]))
            .await
            .unwrap();
        assert_eq!(
            saved.lock().unwrap().as_slice(),
            &[data.clone(), data.clone(), vec![42, 43]]
        );
        // A malicious peer sends an extra byte; the sink must not finalize.
        let conn = client.endpoint().connect(addr, UPLOAD_ALPN).await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let mut header = Vec::new();
        header.extend_from_slice(&0u32.to_be_bytes());
        header.extend_from_slice(&1u64.to_be_bytes());
        send.write_all(&header).await.unwrap();
        read_status(&mut recv, BulkLimits::default()).await.unwrap();
        send.write_all(&[1, 2]).await.unwrap();
        send.finish().unwrap();
        assert!(read_status(&mut recv, BulkLimits::default()).await.is_err());
        assert_eq!(saved.lock().unwrap().len(), 3);
        router.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        client.shutdown().await.unwrap();
    }
}
