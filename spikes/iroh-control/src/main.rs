use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand, ValueEnum};
use futures_lite::StreamExt;
use iroh::{
    Endpoint, EndpointId, PublicKey, SecretKey, Signature,
    address_lookup::{AddrFilter, PkarrPublisher, PkarrResolver},
    endpoint::{Connection, presets},
    protocol::{AcceptError, ProtocolHandler, Router},
};
use iroh_gossip::{Event, Gossip, TopicId};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::RwLock;

const ALPN: &[u8] = b"hydra/control/0";
const DOMAIN: &[u8] = b"hydra/phase0/record/v1\0";
static START: OnceLock<Instant> = OnceLock::new();
macro_rules! log { ($($arg:tt)*) => { println!("{} process_elapsed_ms={}", format!($($arg)*), START.get().unwrap().elapsed().as_millis()) }; }

#[derive(Parser)]
struct Args {
    #[arg(long, required = true)]
    public_network: bool,
    #[arg(long, value_enum, default_value = "any")]
    path_policy: Policy,
    #[arg(long, value_enum, default_value = "n0-dns")]
    lookup: Lookup,
    #[arg(long)]
    pkarr_url: Option<String>,
    #[arg(long)]
    relay_url: Option<String>,
    /// PEM root certificate to trust in addition to the embedded web roots,
    /// for a self-hosted lookup server with a private CA.
    #[arg(long)]
    lookup_ca: Option<PathBuf>,
    #[arg(long, default_value_t = 15)]
    timeout: u64,
    #[arg(long, default_value_t = 5)]
    interval: u64,
    #[command(subcommand)]
    command: Command,
}
#[derive(Clone, Copy, ValueEnum, PartialEq)]
enum Lookup {
    N0Dns,
    SelfHosted,
}
#[derive(Clone, Copy, ValueEnum, PartialEq)]
enum Policy {
    Any,
    RelayOnly,
}
#[derive(Subcommand)]
enum Command {
    Publish {
        state_dir: PathBuf,
    },
    Read {
        endpoint: EndpointId,
        project: PublicKey,
        #[arg(long, default_value_t = 5)]
        calls: u64,
        #[arg(long, default_value_t = 30)]
        duration: u64,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    version: u32,
    project: PublicKey,
    seq: u64,
    payload: String,
    timestamp: u64,
    signature: Vec<u8>,
}
impl Record {
    fn bytes(&self) -> Vec<u8> {
        let mut b = DOMAIN.to_vec();
        b.extend(self.version.to_be_bytes());
        b.extend(self.project.as_bytes());
        b.extend(self.seq.to_be_bytes());
        b.extend((self.payload.len() as u64).to_be_bytes());
        b.extend(self.payload.as_bytes());
        b.extend(self.timestamp.to_be_bytes());
        b
    }
    fn new(key: &SecretKey, seq: u64) -> Self {
        let mut r = Self {
            version: 1,
            project: key.public(),
            seq,
            payload: format!("synthetic-{seq}"),
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            signature: vec![],
        };
        r.signature = key.sign(&r.bytes()).to_bytes().to_vec();
        r
    }
    fn verify(&self, key: PublicKey, last: u64) -> Result<()> {
        if self.project != key || self.version != 1 {
            bail!("wrong_key_or_version");
        }
        let signature: [u8; 64] = self
            .signature
            .as_slice()
            .try_into()
            .map_err(|_| anyhow!("signature_length"))?;
        key.verify(&self.bytes(), &Signature::from_bytes(&signature))
            .map_err(|_| anyhow!("bad_signature"))?;
        if self.seq <= last {
            bail!("stale_or_duplicate");
        }
        Ok(())
    }
}
fn topic(key: PublicKey) -> TopicId {
    let mut h = blake3::Hasher::new();
    h.update(b"hydra/phase0/topic/v1\0");
    h.update(key.as_bytes());
    TopicId::from_bytes(*h.finalize().as_bytes())
}
fn key(dir: &PathBuf, name: &str) -> Result<SecretKey> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let path = dir.join(name);
    if path.exists() {
        let bytes = std::fs::read(path)?;
        let bytes: [u8; 32] = bytes.try_into().map_err(|_| anyhow!("invalid key"))?;
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let key = SecretKey::generate();
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    use std::io::Write;
    file.write_all(&key.to_bytes())?;
    Ok(key)
}
fn observe(conn: &Connection, side: &'static str, policy: Policy) {
    let mut events = conn.path_events();
    let check = move |addr: Option<&iroh::TransportAddr>| {
        let class = match addr {
            Some(a) if a.is_relay() => "relay",
            Some(a) if a.is_ip() => "direct",
            _ => "unknown",
        };
        log!("event=path side={} path={}", side, class);
        if policy == Policy::RelayOnly && class == "direct" {
            eprintln!("relay-only policy violation");
            std::process::exit(1);
        }
    };
    let selected = conn
        .paths()
        .iter()
        .find(|p| p.is_selected())
        .map(|p| p.remote_addr().clone());
    check(selected.as_ref());
    tokio::spawn(async move {
        while let Some(event) = events.next().await {
            match event {
                iroh::endpoint::PathEvent::Selected { remote_addr, .. } => {
                    check(Some(&remote_addr))
                }
                iroh::endpoint::PathEvent::Lagged { .. } => {
                    log!("event=path side={} path=unknown reason=lagged", side);
                    if policy == Policy::RelayOnly {
                        std::process::exit(1);
                    }
                }
                _ => {}
            }
        }
    });
}
#[derive(Debug, Clone)]
struct Server {
    record: Arc<RwLock<Record>>,
    deadline: Duration,
    policy: Policy,
}
impl std::fmt::Debug for Policy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("policy")
    }
}
impl ProtocolHandler for Server {
    async fn accept(&self, conn: Connection) -> std::result::Result<(), AcceptError> {
        observe(&conn, "publisher", self.policy);
        let result = tokio::time::timeout(self.deadline, async {
            let (mut send, mut recv) = conn.accept_bi().await?;
            let msg = recv.read_to_end(1024).await?;
            let reply = if msg == b"fetch" {
                serde_json::to_vec(&*self.record.read().await)?
            } else {
                let id: u64 = std::str::from_utf8(&msg)?.parse()?;
                log!("event=call_received call_id={}", id);
                id.to_string().into_bytes()
            };
            send.write_all(&reply).await?;
            send.finish()?;
            conn.closed().await;
            Ok::<_, anyhow::Error>(())
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            log!("event=serve outcome=failed_or_timeout");
        }
        Ok(())
    }
}
async fn request(
    ep: &Endpoint,
    peer: EndpointId,
    msg: Vec<u8>,
    timeout: Duration,
    policy: Policy,
) -> Result<(u128, Vec<u8>)> {
    tokio::time::timeout(timeout, async {
        let began = Instant::now();
        let conn = ep.connect(peer, ALPN).await?;
        let connect_ms = began.elapsed().as_millis();
        observe(&conn, "reader", policy);
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(&msg).await?;
        send.finish()?;
        let out = recv.read_to_end(65536).await?;
        Ok::<_, anyhow::Error>((connect_ms, out))
    })
    .await
    .context("timeout")?
}
#[tokio::main]
async fn main() -> Result<()> {
    START.set(Instant::now()).unwrap();
    let a = Args::parse();
    if a.timeout == 0 || a.interval == 0 {
        bail!("timeout and interval must be positive");
    }
    let deadline = Duration::from_secs(a.timeout);
    let mut builder = Endpoint::builder(presets::N0);
    if let Command::Publish { state_dir } = &a.command {
        // A stable endpoint ID lets readers reconnect after a publisher restart.
        builder = builder.secret_key(key(state_dir, "endpoint.key")?);
    }
    if a.path_policy == Policy::RelayOnly {
        builder = builder.clear_ip_transports();
    }
    if a.lookup == Lookup::SelfHosted {
        let url: url::Url = a
            .pkarr_url
            .as_ref()
            .context("self-hosted lookup requires --pkarr-url")?
            .parse()?;
        builder = builder
            .clear_address_lookup()
            .address_lookup(
                PkarrPublisher::builder(url.clone()).addr_filter(AddrFilter::relay_only()),
            )
            .address_lookup(PkarrResolver::builder(url));
    } else if a.pkarr_url.is_some() {
        bail!("--pkarr-url requires --lookup self-hosted");
    }
    if let Some(path) = &a.lookup_ca {
        use rustls_pki_types::{CertificateDer, pem::PemObject};
        let roots = CertificateDer::pem_file_iter(path)
            .context("read --lookup-ca")?
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("parse --lookup-ca")?;
        if roots.is_empty() {
            bail!("--lookup-ca contains no certificates");
        }
        builder = builder.ca_tls_config(iroh::tls::CaTlsConfig::embedded().with_extra_roots(roots));
    }
    if let Some(url) = &a.relay_url {
        builder = builder.relay_mode(iroh::RelayMode::custom([url.parse()?]));
    }
    let ep = tokio::time::timeout(deadline, builder.bind())
        .await
        .context("bind timeout")??;
    tokio::time::timeout(deadline, ep.online())
        .await
        .context("online timeout")?;
    let gossip = Gossip::builder().spawn(ep.clone());
    match a.command {
        Command::Publish { state_dir } => {
            let key = key(&state_dir, "project.key")?;
            let seq_path = state_dir.join("sequence");
            let seq = std::fs::read_to_string(&seq_path)
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0)
                + 1;
            std::fs::write(&seq_path, seq.to_string())?;
            let record = Arc::new(RwLock::new(Record::new(&key, seq)));
            let router = Router::builder(ep.clone())
                .accept(
                    ALPN,
                    Server {
                        record: record.clone(),
                        deadline,
                        policy: a.path_policy,
                    },
                )
                .accept(iroh_gossip::ALPN, gossip.clone())
                .spawn();
            let (sender, _receiver) =
                tokio::time::timeout(deadline, gossip.subscribe(topic(key.public()), vec![]))
                    .await??
                    .split();
            log!("event=ready endpoint={} project={}", ep.id(), key.public());
            loop {
                tokio::time::sleep(Duration::from_secs(a.interval)).await;
                let seq = record
                    .read()
                    .await
                    .seq
                    .checked_add(1)
                    .context("sequence overflow")?;
                std::fs::write(&seq_path, seq.to_string())?;
                let r = Record::new(&key, seq);
                *record.write().await = r.clone();
                let outcome = tokio::time::timeout(
                    deadline,
                    sender.broadcast(serde_json::to_vec(&r)?.into()),
                )
                .await;
                log!(
                    "event=publish seq={} outcome={}",
                    seq,
                    if matches!(outcome, Ok(Ok(()))) {
                        "ok"
                    } else {
                        "failed_or_timeout"
                    }
                );
                let _ = &router;
            }
        }
        Command::Read {
            endpoint,
            project,
            calls,
            duration,
        } => {
            let _router = Router::builder(ep.clone())
                .accept(iroh_gossip::ALPN, gossip.clone())
                .spawn();
            let join =
                tokio::time::timeout(deadline, gossip.subscribe(topic(project), vec![endpoint]))
                    .await;
            let topic_handle = match join {
                Ok(Ok(t)) => t,
                _ => bail!("watch subscription failed or timed out"),
            };
            log!("event=watch_requested");
            // Callbacks run on their own task so fetches and calls do not delay them.
            let watch = tokio::spawn(watch_loop(
                gossip.clone(),
                topic_handle,
                endpoint,
                project,
                deadline,
                Duration::from_secs(a.interval),
            ));
            let start = Instant::now();
            let mut last_fetch = 0;
            let mut failure_fetch = None;
            let mut failure_call = None;
            let mut call_id = 0;
            loop {
                let began = Instant::now();
                match request(&ep, endpoint, b"fetch".to_vec(), deadline, a.path_policy)
                    .await
                    .and_then(|(c, b)| Ok((c, serde_json::from_slice::<Record>(&b)?)))
                {
                    Ok((connect_ms, r)) => match r.verify(project, last_fetch) {
                        Ok(()) => {
                            last_fetch = r.seq;
                            log!(
                                "event=fetch outcome=verified seq={} connect_ms={} elapsed_ms={}",
                                r.seq,
                                connect_ms,
                                began.elapsed().as_millis()
                            );
                            if let Some(t) = failure_fetch.take() {
                                log!(
                                    "event=recovery operation=fetch elapsed_ms={}",
                                    Instant::now().duration_since(t).as_millis()
                                );
                            }
                        }
                        Err(e) => {
                            log!("event=fetch outcome=rejected reason={} seq={}", e, r.seq)
                        }
                    },
                    Err(_) => {
                        failure_fetch.get_or_insert(Instant::now());
                        log!(
                            "event=fetch outcome=failed_or_timeout elapsed_ms={}",
                            began.elapsed().as_millis()
                        );
                    }
                }
                for _ in 0..calls {
                    call_id += 1;
                    let began = Instant::now();
                    let id = call_id.to_string();
                    match request(
                        &ep,
                        endpoint,
                        id.as_bytes().to_vec(),
                        deadline,
                        a.path_policy,
                    )
                    .await
                    {
                        Ok((connect_ms, reply)) if reply == id.as_bytes() => {
                            log!(
                                "event=call call_id={} outcome=ok connect_ms={} rtt_ms={}",
                                id,
                                connect_ms,
                                began.elapsed().as_millis()
                            );
                            if let Some(t) = failure_call.take() {
                                log!(
                                    "event=recovery operation=call elapsed_ms={}",
                                    Instant::now().duration_since(t).as_millis()
                                );
                            }
                        }
                        _ => {
                            failure_call.get_or_insert(Instant::now());
                            log!(
                                "event=call call_id={} outcome=failed_or_timeout rtt_ms={}",
                                id,
                                began.elapsed().as_millis()
                            );
                        }
                    }
                }
                if start.elapsed() >= Duration::from_secs(duration) {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(a.interval)).await;
            }
            watch.abort();
            ep.close().await;
            Ok(())
        }
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

async fn watch_loop(
    gossip: Gossip,
    topic_handle: iroh_gossip::GossipTopic,
    endpoint: EndpointId,
    project: PublicKey,
    deadline: Duration,
    interval: Duration,
) {
    let watch_start = Instant::now();
    let mut last_watch = 0;
    let mut failure_watch: Option<Instant> = None;
    let (mut sender, mut receiver) = topic_handle.split();
    let mut tick = tokio::time::interval(interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let mut closed = false;
        tokio::select! {
            _ = tick.tick() => {
                if !matches!(
                    tokio::time::timeout(deadline, sender.join_peers(vec![endpoint])).await,
                    Ok(Ok(()))
                ) {
                    failure_watch.get_or_insert(Instant::now());
                    log!("event=watch_rejoin outcome=failed_or_timeout");
                }
            }
            event = receiver.next() => match event {
                Some(Ok(Event::Received(m))) => {
                    let Ok(r) = serde_json::from_slice::<Record>(&m.content) else {
                        log!("event=watch_callback outcome=rejected reason=decode");
                        continue;
                    };
                    match r.verify(project, last_watch) {
                        Ok(()) => {
                            let missing = if last_watch == 0 { 0 } else { r.seq.saturating_sub(last_watch + 1) };
                            last_watch = r.seq;
                            // since_publish_ms compares two host clocks; correct it with a measured offset.
                            log!(
                                "event=watch_callback seq={} missing={} since_watch_ms={} since_publish_ms={}",
                                r.seq,
                                missing,
                                watch_start.elapsed().as_millis(),
                                unix_ms() as i128 - r.timestamp as i128
                            );
                            if let Some(t) = failure_watch.take() {
                                log!("event=recovery operation=watch elapsed_ms={}", t.elapsed().as_millis());
                            }
                        }
                        Err(e) => log!("event=watch_callback outcome=rejected reason={} seq={}", e, r.seq),
                    }
                }
                Some(Ok(Event::NeighborDown(_))) | Some(Ok(Event::Lagged)) => {
                    failure_watch.get_or_insert(Instant::now());
                    log!("event=watch outcome=neighbor_down_or_lagged");
                }
                Some(Ok(_)) => {}
                _ => {
                    failure_watch.get_or_insert(Instant::now());
                    log!("event=watch outcome=closed");
                    closed = true;
                }
            }
        }
        if closed {
            tokio::time::sleep(interval).await;
            match tokio::time::timeout(deadline, gossip.subscribe(topic(project), vec![endpoint]))
                .await
            {
                Ok(Ok(t)) => {
                    (sender, receiver) = t.split();
                    log!("event=watch_resubscribe outcome=ok");
                }
                _ => log!("event=watch_resubscribe outcome=failed_or_timeout"),
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_records_reject_replay_wrong_key_and_tampering() {
        let key = SecretKey::generate();
        let other = SecretKey::generate();
        let mut r = Record::new(&key, 2);
        assert!(r.verify(key.public(), 1).is_ok());
        assert!(r.verify(key.public(), 2).is_err());
        assert!(r.verify(key.public(), 3).is_err());
        assert!(r.verify(other.public(), 0).is_err());
        assert_eq!(
            r.verify(key.public(), 2).unwrap_err().to_string(),
            "stale_or_duplicate"
        );
        r.payload.push('x');
        assert_eq!(
            r.verify(key.public(), 0).unwrap_err().to_string(),
            "bad_signature"
        );
    }
}
