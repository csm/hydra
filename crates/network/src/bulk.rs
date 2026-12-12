//! Resumable one-way bulk downloads of large immutable byte objects.
//!
//! This module only moves bytes. It does not depend on any application type:
//! the application decides what a `request` means, authorizes the peer inside
//! its handler, and verifies what it receives.
//!
//! # Wire format (`BULK_ALPN`, one bidirectional stream per transfer)
//!
//! Client to server: `offset: u64 BE`, `expected_size: u64 BE`, then an opaque
//! application `request` (at most `max_request_bytes`), then the client
//! finishes its send side.
//!
//! Server to client: status byte `1` followed by a short UTF-8 message (at most
//! 256 bytes) on failure; or status byte `0`, `total_len: u64 BE`, then bytes
//! `[offset, total_len)` of the object.
//!
//! # Trust
//!
//! The server trusts only the authenticated peer id passed to its handler and
//! whatever the handler decides. The client trusts nothing: bytes are
//! **unverified** until the application checks the object digest after the
//! download. The client enforces only framing: the announced total length must
//! equal `expected_size` and the stream must carry exactly the remaining bytes.
//!
//! # Resume
//!
//! Resume by calling `fetch_bulk` again with `offset` equal to the number of
//! bytes the application retained. Retained bytes should be re-verified (or the
//! final digest checked) by the application. Timeouts: `open_timeout` bounds
//! connect plus header; `idle_timeout` bounds each read or write, not the total
//! transfer time.
use std::{future::Future, io, sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use iroh::{
    EndpointAddr, EndpointId,
    endpoint::Connection,
    protocol::{AcceptError, ProtocolHandler},
};
use tokio::{sync::Semaphore, task::JoinSet, time::timeout};

use crate::transport::{Transport, filter_hint};

pub const BULK_ALPN: &[u8] = b"hydra/bulk/1";

const MAX_STREAMS_PER_CONNECTION: usize = 4;
const MAX_ERROR_BYTES: usize = 256;
const STATUS_OK: u8 = 0;
const STATUS_ERROR: u8 = 1;

#[derive(Clone, Copy, Debug)]
pub struct BulkLimits {
    pub max_request_bytes: usize,
    pub open_timeout: Duration,
    pub idle_timeout: Duration,
    pub chunk_bytes: usize,
}
impl Default for BulkLimits {
    fn default() -> Self {
        Self {
            max_request_bytes: 4 * 1024,
            open_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(30),
            chunk_bytes: 256 * 1024,
        }
    }
}
impl BulkLimits {
    fn validate(self) -> Result<()> {
        if self.max_request_bytes == 0
            || self.chunk_bytes == 0
            || self.open_timeout.is_zero()
            || self.idle_timeout.is_zero()
        {
            bail!("bulk limits and timeouts must be positive");
        }
        Ok(())
    }
}

/// A random-access, immutable byte source.
pub trait Source: Send + 'static {
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Read at most `buf.len()` bytes at `offset`. Returning 0 before `len()`
    /// is an error.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize>;
}

/// A file with its length captured at construction.
pub struct FileSource {
    file: std::fs::File,
    len: u64,
}
impl FileSource {
    pub fn new(file: std::fs::File) -> io::Result<Self> {
        let len = file.metadata()?.len();
        Ok(Self { file, len })
    }
}
impl Source for FileSource {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        read_file_at(&self.file, offset, buf)
    }
}
#[cfg(unix)]
fn read_file_at(file: &std::fs::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, offset)
}
#[cfg(windows)]
fn read_file_at(file: &std::fs::File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, offset)
}

fn truncate_message(message: &str) -> &[u8] {
    let mut end = message.len().min(MAX_ERROR_BYTES);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    &message.as_bytes()[..end]
}

/// The server's handler rejected the request, for example because the
/// application no longer authorizes it. Retrying the same request is not
/// expected to succeed. Callers can detect it with `anyhow::Error::is`.
#[derive(Debug)]
pub struct Refused(pub String);
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "bulk server refused: {}", self.0)
    }
}
impl std::error::Error for Refused {}

/// How a failed fetch affects the cached connection.
enum Failure {
    /// The connection is fine (application or remote handler error).
    Keep(anyhow::Error),
    /// I/O, timeout, or framing failure: reconnect next time.
    Drop(anyhow::Error),
}

impl Transport {
    /// Replace the bulk limits (defaults to `BulkLimits::default()`).
    pub fn with_bulk_limits(mut self, limits: BulkLimits) -> Result<Self> {
        limits.validate()?;
        self.bulk_limits = limits;
        Ok(self)
    }

    /// Get or establish the bulk connection. The per-peer lock is held only
    /// for this, never during a transfer.
    async fn bulk_connection(&self, peer: EndpointAddr) -> Result<Connection> {
        let peer = filter_hint(peer, &self.allowed_relays, self.policy);
        let slot = self
            .bulk_connections
            .lock()
            .await
            .entry(peer.id)
            .or_default()
            .clone();
        let mut guard = slot.lock().await;
        if guard.as_ref().is_some_and(|c| c.close_reason().is_some()) {
            *guard = None;
        }
        if let Some(conn) = guard.as_ref() {
            return Ok(conn.clone());
        }
        let conn = self
            .endpoint()
            .connect(peer, BULK_ALPN)
            .await
            .context("connect")?;
        *guard = Some(conn.clone());
        Ok(conn)
    }

    async fn forget_bulk_connection(&self, id: EndpointId, stable_id: usize) {
        let slot = self.bulk_connections.lock().await.get(&id).cloned();
        if let Some(slot) = slot {
            let mut guard = slot.lock().await;
            if guard.as_ref().is_some_and(|c| c.stable_id() == stable_id) {
                *guard = None;
            }
        }
    }

    /// Download bytes `[offset, expected_size)` of the object named by
    /// `request`, calling `on_chunk` in order. Returns the final offset, which
    /// equals `expected_size` on success. Bytes are unverified until the
    /// application checks them.
    pub async fn fetch_bulk<F>(
        &self,
        peer: EndpointAddr,
        request: &[u8],
        offset: u64,
        expected_size: u64,
        mut on_chunk: F,
    ) -> Result<u64>
    where
        F: FnMut(&[u8]) -> Result<()>,
    {
        let limits = self.bulk_limits;
        if request.len() > limits.max_request_bytes {
            bail!("bulk request exceeds limit");
        }
        if offset > expected_size {
            bail!("bulk offset {offset} exceeds expected size {expected_size}");
        }
        let id = peer.id;
        let open = async {
            let conn = self.bulk_connection(peer).await?;
            Ok::<_, anyhow::Error>(conn)
        };
        let conn = timeout(limits.open_timeout, open)
            .await
            .context("bulk open timed out")??;
        let stable_id = conn.stable_id();
        match run_fetch(&conn, limits, request, offset, expected_size, &mut on_chunk).await {
            Ok(end) => Ok(end),
            Err(Failure::Keep(e)) => Err(e),
            Err(Failure::Drop(e)) => {
                self.forget_bulk_connection(id, stable_id).await;
                Err(e)
            }
        }
    }
}

async fn run_fetch<F>(
    conn: &Connection,
    limits: BulkLimits,
    request: &[u8],
    offset: u64,
    expected_size: u64,
    on_chunk: &mut F,
) -> std::result::Result<u64, Failure>
where
    F: FnMut(&[u8]) -> Result<()>,
{
    use Failure::{Drop, Keep};
    let opened = timeout(limits.open_timeout, async {
        let (mut send, mut recv) = conn.open_bi().await.context("open bulk stream")?;
        let mut header = Vec::with_capacity(16 + request.len());
        header.extend_from_slice(&offset.to_be_bytes());
        header.extend_from_slice(&expected_size.to_be_bytes());
        header.extend_from_slice(request);
        send.write_all(&header).await.context("send bulk request")?;
        send.finish().context("finish bulk request")?;
        let mut status = [0u8; 1];
        recv.read_exact(&mut status).await.context("read status")?;
        if status[0] == STATUS_ERROR {
            let msg = recv
                .read_to_end(2 * MAX_ERROR_BYTES)
                .await
                .context("read error message")?;
            return Ok::<_, anyhow::Error>(Err(String::from_utf8_lossy(&msg).into_owned()));
        }
        if status[0] != STATUS_OK {
            bail!("unknown bulk status {}", status[0]);
        }
        let mut total = [0u8; 8];
        recv.read_exact(&mut total).await.context("read length")?;
        let total = u64::from_be_bytes(total);
        if total != expected_size {
            bail!("server announced {total} bytes, expected {expected_size}");
        }
        Ok(Ok((send, recv)))
    })
    .await
    .context("bulk open timed out");
    let (_send, mut recv) = opened
        .and_then(|inner| inner)
        .map_err(Drop)?
        .map_err(|message| Keep(Refused(message).into()))?;

    let mut buf = vec![0u8; limits.chunk_bytes];
    let mut position = offset;
    while position < expected_size {
        let want = buf.len().min((expected_size - position) as usize);
        match timeout(limits.idle_timeout, recv.read(&mut buf[..want])).await {
            Err(_) => return Err(Drop(anyhow!("bulk transfer idle timeout"))),
            Ok(Err(e)) => return Err(Drop(anyhow!(e).context("bulk read"))),
            Ok(Ok(None)) => {
                return Err(Drop(anyhow!(
                    "bulk stream ended at {position}, expected {expected_size}"
                )));
            }
            Ok(Ok(Some(n))) => {
                if let Err(e) = on_chunk(&buf[..n]) {
                    let _ = recv.stop(0u32.into());
                    return Err(Keep(e));
                }
                position += n as u64;
            }
        }
    }
    // The stream must end exactly here.
    let mut extra = [0u8; 1];
    match timeout(limits.idle_timeout, recv.read(&mut extra)).await {
        Ok(Ok(None)) => Ok(position),
        Ok(Ok(Some(_))) => {
            let _ = recv.stop(0u32.into());
            Err(Drop(anyhow!("server sent more than expected_size bytes")))
        }
        Ok(Err(e)) => Err(Drop(anyhow!(e).context("bulk read"))),
        Err(_) => Err(Drop(anyhow!("bulk transfer idle timeout"))),
    }
}

/// A router protocol handler serving `BULK_ALPN`. Streams on a connection are
/// served concurrently, at most four at a time.
pub struct BulkHandler<F> {
    limits: BulkLimits,
    handler: Arc<F>,
}
impl<F> std::fmt::Debug for BulkHandler<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BulkHandler")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}
impl<F> BulkHandler<F> {
    pub fn new(limits: BulkLimits, handler: F) -> Result<Self> {
        limits.validate()?;
        Ok(Self {
            limits,
            handler: Arc::new(handler),
        })
    }
}

async fn serve_stream<F, Fut>(
    limits: BulkLimits,
    handler: Arc<F>,
    peer: EndpointId,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
) -> Result<()>
where
    F: Fn(EndpointId, Vec<u8>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Box<dyn Source>>> + Send + 'static,
{
    let prepared = async {
        let mut raw = timeout(
            limits.open_timeout,
            recv.read_to_end(16 + limits.max_request_bytes),
        )
        .await
        .context("request read timed out")?
        .context("read request")?;
        if raw.len() < 16 {
            bail!("short bulk header");
        }
        let request = raw.split_off(16);
        let offset = u64::from_be_bytes(raw[..8].try_into().expect("8 bytes"));
        let expected = u64::from_be_bytes(raw[8..16].try_into().expect("8 bytes"));
        let source = timeout(limits.open_timeout, handler(peer, request))
            .await
            .context("handler timed out")??;
        if source.len() != expected {
            bail!(
                "object size {} differs from expected {expected}",
                source.len()
            );
        }
        if offset > expected {
            bail!("offset {offset} exceeds object size {expected}");
        }
        Ok::<_, anyhow::Error>((source, offset))
    }
    .await;
    let (mut source, offset) = match prepared {
        Ok(v) => v,
        Err(e) => {
            let message = format!("{e:#}");
            let mut reply = vec![STATUS_ERROR];
            reply.extend_from_slice(truncate_message(&message));
            let _ = timeout(limits.idle_timeout, send.write_all(&reply)).await;
            let _ = send.finish();
            // Let the client read the message before the stream is dropped.
            let _ = timeout(limits.idle_timeout, send.stopped()).await;
            return Err(e);
        }
    };
    let result = async {
        let total = source.len();
        let mut head = [0u8; 9];
        head[0] = STATUS_OK;
        head[1..].copy_from_slice(&total.to_be_bytes());
        write_idle(&mut send, &head, limits).await?;
        let mut buf = vec![0u8; limits.chunk_bytes];
        let mut position = offset;
        while position < total {
            let want = buf.len().min((total - position) as usize);
            let (src, b, read) = timeout(
                limits.idle_timeout,
                tokio::task::spawn_blocking(move || {
                    let r = source.read_at(position, &mut buf[..want]);
                    (source, buf, r)
                }),
            )
            .await
            .context("source read timed out")?
            .context("source read panicked")?;
            source = src;
            buf = b;
            let n = read.context("source read")?;
            if n == 0 {
                bail!("source ended at {position} before length {total}");
            }
            write_idle(&mut send, &buf[..n], limits).await?;
            position += n as u64;
        }
        send.finish().context("finish bulk stream")?;
        // Keep the stream alive until the client has received everything.
        let _ = timeout(limits.idle_timeout, send.stopped()).await;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if result.is_err() {
        let _ = send.reset(1u32.into());
    }
    result
}

async fn write_idle(
    send: &mut iroh::endpoint::SendStream,
    data: &[u8],
    limits: BulkLimits,
) -> Result<()> {
    timeout(limits.idle_timeout, send.write_all(data))
        .await
        .context("bulk write idle timeout")?
        .context("bulk write")
}

impl<F, Fut> ProtocolHandler for BulkHandler<F>
where
    F: Fn(EndpointId, Vec<u8>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Box<dyn Source>>> + Send + 'static,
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
                Ok(streams) => streams,
                // Dropping the join set aborts any remaining streams.
                Err(_) => return Ok(()),
            };
            while tasks.try_join_next().is_some() {}
            let (limits, handler) = (self.limits, self.handler.clone());
            tasks.spawn(async move {
                let _permit = permit;
                // A failed stream affects only itself.
                let _ = serve_stream(limits, handler, peer, send, recv).await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{ALPN, Config, Limits, Policy, RpcHandler};
    use iroh::{SecretKey, protocol::Router};

    fn payload(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i.wrapping_mul(31) >> 3) as u8).collect()
    }
    struct MemSource {
        data: Arc<Vec<u8>>,
        delay: Duration,
    }
    impl Source for MemSource {
        fn len(&self) -> u64 {
            self.data.len() as u64
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            std::thread::sleep(self.delay);
            let start = offset as usize;
            let n = buf.len().min(self.data.len() - start);
            buf[..n].copy_from_slice(&self.data[start..start + n]);
            Ok(n)
        }
    }
    fn config(key: Option<SecretKey>) -> Config {
        Config {
            policy: Policy::Any,
            relays: vec![],
            secret_key: key,
            bind_addr: Some("127.0.0.1:0".parse().unwrap()),
            ca_tls_config: None,
            limits: Limits {
                operation_timeout: Duration::from_secs(3),
                ..Limits::default()
            },
        }
    }
    async fn serve(
        key: Option<SecretKey>,
        data: Arc<Vec<u8>>,
        delay: Duration,
    ) -> (Transport, Router) {
        let transport = Transport::bind(config(key), |_| {}).await.unwrap();
        let bulk = BulkHandler::new(BulkLimits::default(), move |_, request: Vec<u8>| {
            let data = data.clone();
            async move {
                if request == b"fail" {
                    bail!("object unavailable");
                }
                Ok(Box::new(MemSource { data, delay }) as Box<dyn Source>)
            }
        })
        .unwrap();
        let rpc = RpcHandler::new(Limits::default(), |_, r: Vec<u8>| async move { Ok(r) }).unwrap();
        let router = Router::builder(transport.endpoint().clone())
            .accept(BULK_ALPN, bulk)
            .accept(ALPN, rpc)
            .spawn();
        (transport, router)
    }
    async fn client() -> Transport {
        Transport::bind(config(None), |_| {})
            .await
            .unwrap()
            .with_bulk_limits(BulkLimits {
                open_timeout: Duration::from_secs(3),
                idle_timeout: Duration::from_secs(3),
                ..BulkLimits::default()
            })
            .unwrap()
    }
    async fn addr(t: &Transport) -> EndpointAddr {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let addr = t.endpoint().addr();
                if !addr.addrs.is_empty() {
                    break addr;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }
    async fn collect(
        c: &Transport,
        a: &EndpointAddr,
        req: &[u8],
        offset: u64,
        size: u64,
    ) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let end = c
            .fetch_bulk(a.clone(), req, offset, size, |b| {
                out.extend_from_slice(b);
                Ok(())
            })
            .await?;
        assert_eq!(end, size);
        Ok(out)
    }
    async fn finish(c: Transport, s: Transport, r: Router) {
        r.shutdown().await.unwrap();
        s.shutdown().await.unwrap();
        c.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn full_transfer_of_multi_chunk_payload() {
        let data = Arc::new(payload(1024 * 1024 + 12345));
        let (s, r) = serve(None, data.clone(), Duration::ZERO).await;
        let c = client().await;
        let a = addr(&s).await;
        let got = collect(&c, &a, b"obj", 0, data.len() as u64).await.unwrap();
        assert!(got == *data);
        finish(c, s, r).await;
    }
    #[tokio::test]
    async fn resume_produces_exact_suffix() {
        let data = Arc::new(payload(700_000));
        let (s, r) = serve(None, data.clone(), Duration::ZERO).await;
        let c = client().await;
        let a = addr(&s).await;
        let got = collect(&c, &a, b"obj", 300_001, 700_000).await.unwrap();
        assert!(got == data[300_001..]);
        assert!(
            collect(&c, &a, b"obj", 700_000, 700_000)
                .await
                .unwrap()
                .is_empty()
        );
        finish(c, s, r).await;
    }
    #[tokio::test]
    async fn handler_error_surfaces_message() {
        let data = Arc::new(payload(10));
        let (s, r) = serve(None, data, Duration::ZERO).await;
        let c = client().await;
        let a = addr(&s).await;
        let err = collect(&c, &a, b"fail", 0, 10).await.unwrap_err();
        assert!(format!("{err:#}").contains("object unavailable"), "{err:#}");
        assert!(err.is::<Refused>());
        finish(c, s, r).await;
    }
    #[tokio::test]
    async fn size_mismatch_and_bad_offset_rejected() {
        let data = Arc::new(payload(1000));
        let (s, r) = serve(None, data, Duration::ZERO).await;
        let c = client().await;
        let a = addr(&s).await;
        let err = collect(&c, &a, b"obj", 0, 999).await.unwrap_err();
        assert!(format!("{err:#}").contains("differs"), "{err:#}");
        assert!(collect(&c, &a, b"obj", 1001, 1000).await.is_err());
        assert!(collect(&c, &a, &vec![0; 5000], 0, 1000).await.is_err());
        // Connection remains usable.
        assert_eq!(collect(&c, &a, b"obj", 0, 1000).await.unwrap().len(), 1000);
        finish(c, s, r).await;
    }
    #[tokio::test]
    async fn on_chunk_error_aborts_and_later_call_works() {
        let data = Arc::new(payload(2 * 1024 * 1024));
        let (s, r) = serve(None, data.clone(), Duration::ZERO).await;
        let c = client().await;
        let a = addr(&s).await;
        let mut seen = 0usize;
        let err = c
            .fetch_bulk(a.clone(), b"obj", 0, data.len() as u64, |b| {
                seen += b.len();
                if seen > 300_000 {
                    bail!("sink full");
                }
                Ok(())
            })
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("sink full"));
        assert!(seen < data.len());
        let got = collect(&c, &a, b"obj", 0, data.len() as u64).await.unwrap();
        assert!(got == *data);
        finish(c, s, r).await;
    }
    #[tokio::test]
    async fn resumes_after_server_restart() {
        let data = Arc::new(payload(1024 * 1024));
        let key = SecretKey::generate();
        let (s, r) = serve(Some(key.clone()), data.clone(), Duration::ZERO).await;
        let c = client().await;
        let a = addr(&s).await;
        let mut kept = Vec::new();
        let _ = c
            .fetch_bulk(a, b"obj", 0, data.len() as u64, |b| {
                kept.extend_from_slice(b);
                if kept.len() >= 256 * 1024 {
                    bail!("pause");
                }
                Ok(())
            })
            .await
            .unwrap_err();
        assert!(!kept.is_empty());
        r.shutdown().await.unwrap();
        s.shutdown().await.unwrap();
        let (s2, r2) = serve(Some(key), data.clone(), Duration::ZERO).await;
        let a2 = addr(&s2).await;
        let from = kept.len() as u64;
        let size = data.len() as u64;
        // A call racing connection closure can fail; only a new call retries.
        let rest = match collect(&c, &a2, b"obj", from, size).await {
            Ok(v) => v,
            Err(_) => collect(&c, &a2, b"obj", from, size).await.unwrap(),
        };
        kept.extend_from_slice(&rest);
        assert!(kept == *data);
        finish(c, s2, r2).await;
    }
    #[tokio::test]
    async fn rpc_not_blocked_by_slow_bulk_transfer() {
        let data = Arc::new(payload(8 * 256 * 1024));
        let (s, r) = serve(None, data.clone(), Duration::from_millis(150)).await;
        let c = Arc::new(client().await);
        let a = addr(&s).await;
        // Establish the RPC connection first so only blocking is measured.
        assert_eq!(c.call(a.clone(), b"warm").await.unwrap(), b"warm");
        let task = {
            let (c, a, size) = (c.clone(), a.clone(), data.len() as u64);
            tokio::spawn(async move { collect(&c, &a, b"obj", 0, size).await })
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        let started = tokio::time::Instant::now();
        let reply = c.call(a.clone(), b"ping").await.unwrap();
        assert_eq!(reply, b"ping");
        assert!(started.elapsed() < Duration::from_millis(500));
        // A second concurrent bulk fetch is not serialized behind the first.
        let second = collect(&c, &a, b"obj", data.len() as u64 - 10, data.len() as u64).await;
        assert_eq!(second.unwrap().len(), 10);
        assert!(!task.is_finished());
        let got = task.await.unwrap().unwrap();
        assert!(got == *data);
        r.shutdown().await.unwrap();
        s.shutdown().await.unwrap();
        c.shutdown().await.unwrap();
    }
}

mod upload;
pub use upload::{UPLOAD_ALPN, UploadHandler, UploadSink};
