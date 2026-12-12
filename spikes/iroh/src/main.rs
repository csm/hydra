use anyhow::{Context, Result, anyhow, bail};
use futures_lite::StreamExt;
use iroh::{Endpoint, EndpointAddr, RelayMode, RelayUrl, endpoint::presets, protocol::Router};
use iroh_blobs::{
    BlobFormat, BlobsProtocol, protocol::GetRequest, store::fs::FsStore, ticket::BlobTicket,
};
use rustls_pki_types::{CertificateDer, pem::PemObject};
use std::{io::Read, path::Path, sync::OnceLock, time::Instant};

static PROCESS_START: OnceLock<Instant> = OnceLock::new();

#[tokio::main]
async fn main() -> Result<()> {
    PROCESS_START.get_or_init(Instant::now);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (policy, args) = parse_args(&args)?;
    match args {
        [command, file, store] if command == "send" => send(file, store, &policy).await,
        [command, ticket, output, store] if command == "receive" => {
            receive(ticket, output, store, &policy).await
        }
        _ => bail!(
            "invalid command; use --public-network [--path-policy any|relay-only] [--relay-url URL] [--relay-ca PATH] send FILE STORE or receive TICKET OUTPUT STORE"
        ),
    }
}

#[derive(Debug, Default)]
struct Policy {
    relay_only: bool,
    relay_url: Option<RelayUrl>,
    relay_ca: Option<Vec<CertificateDer<'static>>>,
}

fn parse_args(args: &[String]) -> Result<(Policy, &[String])> {
    if args.first().map(String::as_str) != Some("--public-network") {
        bail!("--public-network is required");
    }
    let mut policy = Policy::default();
    let mut i = 1;
    let mut path_policy_seen = false;
    let mut relay_ca_path = None;
    while let Some(arg) = args.get(i) {
        match arg.as_str() {
            "--path-policy" if !path_policy_seen => {
                path_policy_seen = true;
                i += 1;
                policy.relay_only = match args.get(i).map(String::as_str) {
                    Some("any") => false,
                    Some("relay-only") => true,
                    _ => bail!("--path-policy requires any or relay-only"),
                };
            }
            "--relay-url" if policy.relay_url.is_none() => {
                i += 1;
                policy.relay_url = Some(
                    args.get(i)
                        .context("--relay-url requires a URL")?
                        .parse()
                        .context("invalid relay URL")?,
                );
            }
            "--relay-ca" if relay_ca_path.is_none() => {
                i += 1;
                relay_ca_path = Some(args.get(i).context("--relay-ca requires a path")?);
            }
            "send" | "receive" => break,
            _ => bail!("unknown or duplicate option: {arg}"),
        }
        i += 1;
    }
    if policy.relay_url.is_some() && !policy.relay_only {
        bail!("--relay-url requires --path-policy relay-only");
    }
    if let Some(path) = relay_ca_path {
        if policy
            .relay_url
            .as_ref()
            .is_none_or(|url| url.scheme() != "https")
        {
            bail!("--relay-ca requires an HTTPS --relay-url with --path-policy relay-only");
        }
        let roots = CertificateDer::pem_file_iter(path)
            .context("read --relay-ca")?
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("parse --relay-ca")?;
        if roots.is_empty() {
            bail!("--relay-ca contains no certificates");
        }
        policy.relay_ca = Some(roots);
    }
    Ok((policy, &args[i..]))
}

async fn bind_endpoint(policy: &Policy) -> Result<Endpoint> {
    let mut builder = Endpoint::builder(presets::N0);
    if policy.relay_only {
        // Disable IP transports for the lifetime of the endpoint, including
        // path changes, and do not publish or resolve through N0 discovery.
        builder = builder.clear_ip_transports().clear_address_lookup();
        if let Some(roots) = &policy.relay_ca {
            builder = builder
                .ca_tls_config(iroh::tls::CaTlsConfig::embedded().with_extra_roots(roots.clone()));
        }
        if let Some(url) = &policy.relay_url {
            builder = builder.relay_mode(RelayMode::custom([url.clone()]));
        }
    }
    Ok(builder.bind().await?)
}

fn relay_addr(addr: &EndpointAddr, selected: Option<&RelayUrl>) -> Result<EndpointAddr> {
    let addrs: Vec<_> = addr
        .addrs
        .iter()
        .filter(|a| match a {
            iroh::TransportAddr::Relay(url) => selected.is_none_or(|selected| url == selected),
            _ => false,
        })
        .cloned()
        .collect();
    if addrs.is_empty() {
        bail!("relay-only policy requires an address for the selected relay");
    }
    Ok(EndpointAddr::from_parts(addr.id, addrs))
}

async fn send(file: &str, store_path: &str, policy: &Policy) -> Result<()> {
    let file = std::path::absolute(file)?;
    if !std::fs::metadata(&file)?.is_file() {
        bail!("input must be a regular file");
    }
    let store = FsStore::load(store_path).await?;
    let started = Instant::now();
    let tag = store.blobs().add_path(&file).await?;
    let bytes = std::fs::metadata(&file)?.len();
    let import_seconds = started.elapsed().as_secs_f64();
    let endpoint = bind_endpoint(policy).await?;
    tokio::time::timeout(std::time::Duration::from_secs(30), endpoint.online())
        .await
        .context("endpoint did not come online within 30 seconds")?;
    let addr = endpoint.addr();
    let addr = if policy.relay_only {
        relay_addr(&addr, policy.relay_url.as_ref())?
    } else {
        addr
    };
    let ticket = BlobTicket::new(addr, tag.hash, tag.format);
    log_ticket_addresses(&ticket);
    let router = Router::builder(endpoint)
        .accept(
            iroh_blobs::ALPN,
            ObservedBlobs(BlobsProtocol::new(&store, None)),
        )
        .spawn();
    println!(
        "artifact_bytes={bytes} blake3={} import_seconds={:.3}",
        tag.hash, import_seconds
    );
    println!("ticket={ticket}\nServing until Ctrl-C; share the ticket over a trusted channel.");
    tokio::signal::ctrl_c().await?;
    router.shutdown().await?;
    Ok(())
}

async fn receive(ticket: &str, output: &str, store_path: &str, policy: &Policy) -> Result<()> {
    let ticket: BlobTicket = ticket.parse().context("invalid blob ticket")?;
    log_ticket_addresses(&ticket);
    let addr = if policy.relay_only {
        relay_addr(ticket.addr(), policy.relay_url.as_ref())?
    } else {
        ticket.addr().clone()
    };
    if ticket.format() != BlobFormat::Raw {
        bail!("only raw blob tickets are supported");
    }
    let output = std::path::absolute(output)?;
    if output.exists() {
        bail!("output already exists: {}", output.display());
    }
    let store = FsStore::load(store_path).await?;
    let result = tokio::select! {
        result = fetch_and_export(&ticket, &addr, &output, &store, policy) => result,
        signal = tokio::signal::ctrl_c() => {
            match signal {
                Ok(()) => Err(anyhow!("receive interrupted")),
                Err(error) => Err(anyhow!("cannot listen for Ctrl-C: {error}")),
            }
        }
    };
    let shutdown = store.shutdown().await;
    result?;
    shutdown?;
    Ok(())
}

async fn fetch_and_export(
    ticket: &BlobTicket,
    addr: &EndpointAddr,
    output: &Path,
    store: &FsStore,
    policy: &Policy,
) -> Result<()> {
    let started = Instant::now();
    let remote = store.remote();
    let local = remote
        .local_for_request(GetRequest::blob(ticket.hash()))
        .await?;
    println!(
        "retained_bytes={} cache_complete={}",
        local.local_bytes(),
        local.is_complete()
    );
    if !local.is_complete() {
        let endpoint = bind_endpoint(policy).await?;
        let conn = endpoint.connect(addr.clone(), iroh_blobs::ALPN).await?;
        let observer = observe_paths(&conn, "receiver");
        let download = remote.execute_get(conn, local.missing()).await;
        endpoint.close().await;
        observer.abort();
        let stats = download?;
        let seconds = stats.elapsed.as_secs_f64();
        println!(
            "received_payload_bytes={} protocol_other_bytes={} request_seconds={:.3}",
            stats.payload_bytes_read, stats.other_bytes_read, seconds
        );
        if stats.payload_bytes_read > 0 && seconds > 0.0 {
            println!(
                "payload_bytes_per_second={:.0}",
                stats.payload_bytes_read as f64 / seconds
            );
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    // Export privately beside the destination, then atomically publish without
    // replacing an existing path. A crash may leave the private directory.
    let parent = output.parent().context("output has no parent")?;
    let staging = tempfile::Builder::new()
        .prefix(".iroh-spike-")
        .tempdir_in(parent)?;
    let staged_file = staging.path().join("artifact");
    let bytes = store.blobs().export(ticket.hash(), &staged_file).await?;
    let actual = hash_file(&staged_file)?;
    let expected = ticket.hash().to_string();
    if actual != expected {
        bail!("export integrity mismatch: expected {expected}, got {actual}");
    }
    std::fs::hard_link(&staged_file, output).context("publishing output without overwrite")?;
    println!("artifact_bytes={bytes} verified_blake3={actual} download_seconds={elapsed:.3}");
    Ok(())
}

fn hash_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_string())
}

#[derive(Debug)]
struct ObservedBlobs(BlobsProtocol);
impl iroh::protocol::ProtocolHandler for ObservedBlobs {
    async fn accept(
        &self,
        conn: iroh::endpoint::Connection,
    ) -> std::result::Result<(), iroh::protocol::AcceptError> {
        let observer = observe_paths(&conn, "sender");
        let result = iroh::protocol::ProtocolHandler::accept(&self.0, conn).await;
        observer.abort();
        result
    }
    async fn shutdown(&self) {
        iroh::protocol::ProtocolHandler::shutdown(&self.0).await;
    }
}
fn category(addr: &iroh::TransportAddr) -> &'static str {
    if addr.is_relay() {
        "relay"
    } else if addr.is_ip() {
        "direct"
    } else {
        "unknown"
    }
}

// Counts describe only the addresses encoded in the ticket, not addresses
// discovered later or metadata visible to a relay or discovery service.
fn log_ticket_addresses(ticket: &BlobTicket) {
    let (ipv4, ipv6, relay, other) = count_addresses(&ticket.addr().addrs);
    println!(
        "ticket_ipv4_addresses={ipv4} ticket_ipv6_addresses={ipv6} ticket_relay_addresses={relay} ticket_other_addresses={other}"
    );
}

fn count_addresses<'a>(
    addrs: impl IntoIterator<Item = &'a iroh::TransportAddr>,
) -> (usize, usize, usize, usize) {
    let (mut ipv4, mut ipv6, mut relay, mut other) = (0, 0, 0, 0);
    for addr in addrs {
        match addr {
            iroh::TransportAddr::Ip(addr) if addr.is_ipv4() => ipv4 += 1,
            iroh::TransportAddr::Ip(_) => ipv6 += 1,
            iroh::TransportAddr::Relay(_) => relay += 1,
            _ => other += 1,
        }
    }
    (ipv4, ipv6, relay, other)
}

fn observe_paths(
    conn: &iroh::endpoint::Connection,
    side: &'static str,
) -> tokio::task::JoinHandle<()> {
    // Subscribe before taking the snapshot so a concurrent change is not missed.
    let mut events = conn.path_events();
    let initial = conn
        .paths()
        .iter()
        .find(|p| p.is_selected())
        .map(|p| category(p.remote_addr()))
        .unwrap_or("unknown");
    println!(
        "{side}_selected_path={initial} path_observation=snapshot process_elapsed_ms={}",
        elapsed_ms()
    );
    tokio::spawn(async move {
        while let Some(event) = events.next().await {
            match event {
                iroh::endpoint::PathEvent::Selected { remote_addr, .. } => {
                    println!(
                        "{side}_selected_path={} path_observation=event process_elapsed_ms={}",
                        category(&remote_addr),
                        elapsed_ms()
                    )
                }
                iroh::endpoint::PathEvent::Lagged { .. } => {
                    println!(
                        "{side}_selected_path=unknown (events missed) path_observation=lagged process_elapsed_ms={}",
                        elapsed_ms()
                    )
                }
                _ => {}
            }
        }
    })
}

fn elapsed_ms() -> u128 {
    PROCESS_START
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_policy_filters_mixed_addresses_and_rejects_direct_only() {
        let id = iroh::SecretKey::from_bytes(&[7; 32]).public();
        let relay: iroh::TransportAddr =
            iroh::TransportAddr::Relay("https://example.com".parse().unwrap());
        let direct: iroh::TransportAddr =
            iroh::TransportAddr::Ip("192.0.2.1:1234".parse().unwrap());
        let mixed = EndpointAddr::from_parts(id, [direct.clone(), relay.clone()]);
        assert_eq!(
            relay_addr(&mixed, None)
                .unwrap()
                .addrs
                .into_iter()
                .collect::<Vec<_>>(),
            vec![relay]
        );
        assert!(relay_addr(&EndpointAddr::from_parts(id, [direct]), None).is_err());
    }

    #[test]
    fn selected_relay_is_a_hard_ticket_boundary() {
        let id = iroh::SecretKey::from_bytes(&[7; 32]).public();
        let selected: RelayUrl = "https://selected.example".parse().unwrap();
        let other: RelayUrl = "https://other.example".parse().unwrap();
        let mixed = EndpointAddr::from_parts(
            id,
            [
                iroh::TransportAddr::Relay(selected.clone()),
                iroh::TransportAddr::Relay(other.clone()),
                iroh::TransportAddr::Ip("192.0.2.1:1234".parse().unwrap()),
            ],
        );
        let filtered = relay_addr(&mixed, Some(&selected)).unwrap();
        assert_eq!(
            filtered.addrs.into_iter().collect::<Vec<_>>(),
            vec![iroh::TransportAddr::Relay(selected.clone())]
        );
        assert!(
            relay_addr(
                &EndpointAddr::from_parts(id, [iroh::TransportAddr::Relay(other)]),
                Some(&selected)
            )
            .is_err()
        );
    }

    #[test]
    fn relay_ca_requires_policy_and_nonempty_valid_pem() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ca.pem");
        std::fs::write(&path, "").unwrap();
        let path = path.to_str().unwrap();
        let args = [
            "--public-network",
            "--relay-ca",
            path,
            "send",
            "file",
            "store",
        ]
        .map(String::from);
        assert!(parse_args(&args).is_err());
        let args = [
            "--public-network",
            "--path-policy",
            "relay-only",
            "--relay-url",
            "https://example.com",
            "--relay-ca",
            path,
            "send",
            "file",
            "store",
        ]
        .map(String::from);
        assert!(parse_args(&args).is_err());
        std::fs::write(
            path,
            "-----BEGIN CERTIFICATE-----\n%%%\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        assert!(parse_args(&args).is_err());
        let mut plaintext = args;
        plaintext[4] = "http://example.com".into();
        assert!(
            parse_args(&plaintext)
                .unwrap_err()
                .to_string()
                .contains("requires an HTTPS")
        );
    }

    #[test]
    fn optional_flags_preserve_original_arguments_and_require_policy() {
        let args = ["--public-network", "send", "file", "store"].map(String::from);
        let (policy, command) = parse_args(&args).unwrap();
        assert!(!policy.relay_only);
        assert_eq!(command, &args[1..]);
        let args = [
            "--public-network",
            "--relay-url",
            "https://example.com",
            "send",
            "file",
            "store",
        ]
        .map(String::from);
        assert!(parse_args(&args).is_err());
    }

    #[test]
    fn ticket_address_counts_do_not_depend_on_address_values() {
        let addrs = [
            iroh::TransportAddr::Ip("192.0.2.1:1234".parse().unwrap()),
            iroh::TransportAddr::Ip("[2001:db8::1]:1234".parse().unwrap()),
            iroh::TransportAddr::Relay("https://example.com".parse().unwrap()),
        ];
        assert_eq!(count_addresses(&addrs), (1, 1, 1, 0));
        assert_eq!(count_addresses(&[]), (0, 0, 0, 0));
    }
}
