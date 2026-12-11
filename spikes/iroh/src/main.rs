use anyhow::{Context, Result, anyhow, bail};
use futures_lite::StreamExt;
use iroh::{Endpoint, endpoint::presets, protocol::Router};
use iroh_blobs::{
    BlobFormat, BlobsProtocol, protocol::GetRequest, store::fs::FsStore, ticket::BlobTicket,
};
use std::{io::Read, path::Path, time::Instant};

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !((args.len() == 4 && args[1] == "send") || (args.len() == 5 && args[1] == "receive"))
        || args[0] != "--public-network"
    {
        bail!(
            "usage: hydra-iroh-spike --public-network send FILE STORE\n       hydra-iroh-spike --public-network receive TICKET OUTPUT STORE"
        );
    }
    if args[1] == "send" {
        send(&args[2], &args[3]).await
    } else {
        receive(&args[2], &args[3], &args[4]).await
    }
}

async fn send(file: &str, store_path: &str) -> Result<()> {
    let file = std::path::absolute(file)?;
    if !std::fs::metadata(&file)?.is_file() {
        bail!("input must be a regular file");
    }
    let store = FsStore::load(store_path).await?;
    let started = Instant::now();
    let tag = store.blobs().add_path(&file).await?;
    let bytes = std::fs::metadata(&file)?.len();
    let import_seconds = started.elapsed().as_secs_f64();
    let endpoint = Endpoint::bind(presets::N0).await?;
    tokio::time::timeout(std::time::Duration::from_secs(30), endpoint.online())
        .await
        .context("endpoint did not come online within 30 seconds")?;
    let ticket = BlobTicket::new(endpoint.addr(), tag.hash, tag.format);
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

async fn receive(ticket: &str, output: &str, store_path: &str) -> Result<()> {
    let ticket: BlobTicket = ticket.parse().context("invalid blob ticket")?;
    if ticket.format() != BlobFormat::Raw {
        bail!("only raw blob tickets are supported");
    }
    let output = std::path::absolute(output)?;
    if output.exists() {
        bail!("output already exists: {}", output.display());
    }
    let store = FsStore::load(store_path).await?;
    let result = tokio::select! {
        result = fetch_and_export(&ticket, &output, &store) => result,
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

async fn fetch_and_export(ticket: &BlobTicket, output: &Path, store: &FsStore) -> Result<()> {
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
        let endpoint = Endpoint::bind(presets::N0).await?;
        let conn = endpoint
            .connect(ticket.addr().clone(), iroh_blobs::ALPN)
            .await?;
        let download = remote.execute_get(conn, local.missing()).await;
        endpoint.close().await;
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
        let mut events = conn.path_events();
        let initial = conn
            .paths()
            .iter()
            .find(|p| p.is_selected())
            .map(|p| category(p.remote_addr()))
            .unwrap_or("unknown");
        println!("sender_selected_path={initial}");
        let observer = tokio::spawn(async move {
            while let Some(event) = events.next().await {
                match event {
                    iroh::endpoint::PathEvent::Selected { remote_addr, .. } => {
                        println!("sender_selected_path={}", category(&remote_addr))
                    }
                    iroh::endpoint::PathEvent::Lagged { .. } => {
                        println!("sender_selected_path=unknown (events missed)")
                    }
                    _ => {}
                }
            }
        });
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
