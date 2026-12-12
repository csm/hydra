use std::{
    io::{self, Seek, Write},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use clap::Args;
use hydra_artifacts::{Cache, CacheError};
use hydra_network::iroh::{EndpointId, SecretKey};
use hydra_protocol::{
    ArtifactRef, PublicKey, SignedProject, SignedResult, SigningKey,
    work::{Assignment, LeaseRef, Request},
};

use crate::{
    coordinator::Coordinator,
    discovery::{self, Fetch, NetworkOptions, Reader},
    print_json, read_key, worker,
};

// The byte after this marker is the start of a JSON protocol work request.
pub(crate) const WORK_OPERATION: u8 = 2;
const CHUNK_BYTES: usize = 256 * 1024;
const MAX_WORK_REQUEST_BYTES: usize = 4096;

#[derive(Args)]
pub(crate) struct Serve {
    coordinator: PathBuf,
    project_key: PublicKey,
    /// Stable private coordinator endpoint key file created by `hydra keygen`.
    endpoint_key_file: PathBuf,
    #[command(flatten)]
    network: NetworkOptions,
}

#[derive(Args)]
pub(crate) struct Work {
    #[command(flatten)]
    reader: Fetch,
    /// The enrolled signing key, also used to authenticate the worker endpoint.
    worker_key_file: PathBuf,
    cache: PathBuf,
    /// Process at most one task and exit.
    #[arg(long)]
    once: bool,
    /// Maximum input artifact size in bytes.
    #[arg(long, default_value_t = 128 * 1024 * 1024)]
    max_input_bytes: u64,
}

impl Serve {
    pub(crate) async fn run(self) -> Result<()> {
        let coordinator = Arc::new(Coordinator::open(&self.coordinator, self.project_key)?);
        let catalog = coordinator.project()?;
        discovery::serve(
            self.network,
            self.endpoint_key_file,
            self.project_key,
            catalog,
            Some(coordinator),
        )
        .await
    }
}

pub(crate) fn respond(
    coordinator: &Coordinator,
    peer: EndpointId,
    request: &[u8],
) -> Result<Vec<u8>> {
    ensure!(
        request.len() <= MAX_WORK_REQUEST_BYTES,
        "work request exceeds size limit"
    );
    let request: Request = serde_json::from_slice(request).context("decode work request")?;
    // Iroh authenticated this Ed25519 key during the handshake. The work
    // request has no caller-supplied worker ID.
    let worker = PublicKey(*peer.as_bytes());
    match request {
        Request::Claim {
            project,
            generation,
        } => Ok(serde_json::to_vec(
            &coordinator.claim_remote(worker, project, generation)?,
        )?),
        Request::ReadInput { lease, offset } => {
            coordinator.read_remote_input(worker, lease, offset, CHUNK_BYTES)
        }
        Request::Submit { result, output } => {
            coordinator.submit_remote(worker, result, &output)?;
            Ok(Vec::new())
        }
    }
}

impl Work {
    pub(crate) async fn run(self) -> Result<()> {
        let key = read_key(&self.worker_key_file)?;
        let cache = Cache::open(self.cache)?;
        let reader = self
            .reader
            .connect(Some(SecretKey::from_bytes(&key.to_bytes())))
            .await?;
        let outcome = run_worker(&reader, &cache, &key, self.once, self.max_input_bytes).await;
        let shutdown = reader.transport.shutdown().await;
        outcome.and(shutdown)
    }
}

async fn run_worker(
    reader: &Reader,
    cache: &Cache,
    key: &SigningKey,
    once: bool,
    max_input_bytes: u64,
) -> Result<()> {
    let catalog = reader.fetch().await?;
    ensure!(
        catalog.project.workers.contains(&PublicKey::from(key)),
        "worker is outside the project allowlist"
    );
    loop {
        match run_once(reader, &catalog, cache, key, max_input_bytes).await {
            Ok(Some(result)) => print_json(&result)?,
            Ok(None) => {}
            Err(error) if once => return Err(error),
            Err(error) => eprintln!("remote worker: {error:#}"),
        }
        if once {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn run_once(
    reader: &Reader,
    catalog: &SignedProject,
    cache: &Cache,
    key: &SigningKey,
    max_input_bytes: u64,
) -> Result<Option<SignedResult>> {
    let claim = encode(&Request::Claim {
        project: catalog.signer,
        generation: catalog.project.generation,
    })?;
    let response = call(reader, &claim).await.context("claim remote task")?;
    let Some(assignment): Option<Assignment> =
        serde_json::from_slice(&response).context("decode assignment")?
    else {
        return Ok(None);
    };
    ensure!(
        assignment.project == catalog.signer
            && assignment.generation == catalog.project.generation
            && assignment.attempt > 0
            && catalog.project.tasks.contains(&assignment.task),
        "assignment does not match the verified catalog"
    );
    let input = assignment.task.input;
    ensure!(
        input.size <= max_input_bytes,
        "task input exceeds worker's size limit"
    );
    fetch_input(reader, cache, LeaseRef::from(&assignment), input)
        .await
        .with_context(|| format!("fetch input for task {}", assignment.task.id))?;
    let (result, output) = worker::execute(&assignment, cache, key)?;
    let submit = encode(&Request::Submit {
        result: result.clone(),
        output,
    })?;
    // The coordinator verifies and deduplicates an exact signed submission.
    // Repeat it once if the connection failed before delivering the reply.
    let ack = match call(reader, &submit).await {
        Ok(ack) => ack,
        Err(_) => call(reader, &submit)
            .await
            .context("submit remote result again")?,
    };
    ensure!(ack.is_empty(), "invalid result acknowledgement");
    Ok(Some(result))
}

fn encode(request: &Request) -> Result<Vec<u8>> {
    let mut bytes = vec![WORK_OPERATION];
    serde_json::to_writer(&mut bytes, request).context("encode work request")?;
    Ok(bytes)
}

async fn call(reader: &Reader, bytes: &[u8]) -> Result<Vec<u8>> {
    reader.transport.call(reader.publisher.clone(), bytes).await
}

async fn fetch_input(
    reader: &Reader,
    cache: &Cache,
    lease: LeaseRef,
    input: ArtifactRef,
) -> Result<()> {
    let cached = cache.clone();
    match tokio::task::spawn_blocking(move || cached.verify(input)).await? {
        Ok(()) => return Ok(()),
        Err(CacheError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    let mut staged = tempfile::tempfile().context("stage downloaded input")?;
    let mut offset = 0;
    while offset < input.size {
        let request = encode(&Request::ReadInput { lease, offset })?;
        let chunk = call(reader, &request).await?;
        let expected = (input.size - offset).min(CHUNK_BYTES as u64);
        ensure!(chunk.len() as u64 == expected, "invalid input chunk length");
        staged.write_all(&chunk)?;
        offset += expected;
    }
    let cache = cache.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        staged.rewind()?;
        cache
            .import(input, staged)
            .context("verify and publish downloaded input")
    })
    .await
    .context("join input verification")?
}
