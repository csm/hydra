use std::{
    io,
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use hydra_artifacts::{Cache, CacheError, Partial};
use hydra_network::{
    bulk::{FileSource, Refused},
    iroh::{EndpointId, SecretKey},
};
use hydra_protocol::{
    ArtifactRef, PublicKey, Recipe, SignedProject, SignedResult,
    work::{Assignment, BulkRequest, LeaseRef, Request, UploadRequest},
};

use crate::{
    coordinator::{Coordinator, DEFAULT_MAX_OUTPUT_BYTES},
    discovery::{self, Fetch, NetworkOptions, Reader},
    inference::{MAX_SHARD_INPUT_BYTES, executor::ExecutorOptions},
    print_json, read_key,
    worker::Worker,
};

// The byte after this marker is the start of a JSON protocol work request.
pub(crate) const WORK_OPERATION: u8 = 2;
const SYNC_INTERVAL_BYTES: u64 = 8 * 1024 * 1024;
const FETCH_RETRIES: u32 = 3;
const RETRY_BACKOFF: Duration = Duration::from_millis(500);
const MAX_WORK_REQUEST_BYTES: usize = 4096;

#[derive(Args)]
pub(crate) struct Serve {
    coordinator: PathBuf,
    project_key: PublicKey,
    /// Stable private coordinator endpoint key file created by `hydra keygen`.
    endpoint_key_file: PathBuf,
    /// Maximum size of a bulk result upload in bytes.
    #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_BYTES)]
    max_output_bytes: u64,
    /// Loopback socket printed by the authorized standby.
    #[arg(long, requires = "loopback")]
    standby_loopback_peer: Option<SocketAddr>,
    #[command(flatten)]
    network: NetworkOptions,
}

#[derive(Args)]
pub(crate) struct ServeStandby {
    coordinator: PathBuf,
    project_key: PublicKey,
    /// Private standby endpoint key named in the signed authority.
    endpoint_key_file: PathBuf,
    /// Maximum size of a replicated result artifact.
    #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_BYTES)]
    max_output_bytes: u64,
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
    /// Maximum input artifact size in bytes. Larger inputs are refused before download.
    #[arg(long, default_value_t = 128 * 1024 * 1024)]
    max_input_bytes: u64,
    /// Test hook: fail the input transfer after this many bytes are retained.
    #[arg(long, hide = true)]
    interrupt_input_after: Option<u64>,
    /// Test hook: interrupt a model transfer after this many bytes are retained.
    #[arg(long, hide = true)]
    interrupt_model_after: Option<u64>,
    #[command(flatten)]
    executor: ExecutorOptions,
}

impl Serve {
    pub(crate) async fn run(self) -> Result<()> {
        discovery::serve_coordinator(
            self.network,
            self.endpoint_key_file,
            self.project_key,
            self.coordinator,
            self.max_output_bytes,
            self.standby_loopback_peer,
        )
        .await
    }
}

impl ServeStandby {
    pub(crate) async fn run(self) -> Result<()> {
        discovery::serve_standby(
            self.network,
            self.endpoint_key_file,
            self.project_key,
            self.coordinator,
            self.max_output_bytes,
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
        Request::Submit { result, output } => {
            coordinator.submit_remote(worker, result, &output)?;
            Ok(Vec::new())
        }
    }
}

impl Work {
    pub(crate) async fn run(self) -> Result<()> {
        let key = read_key(&self.worker_key_file)?;
        let reader = self
            .reader
            .connect(Some(SecretKey::from_bytes(&key.to_bytes())))
            .await?;
        let outcome = async {
            let catalog = reader.fetch().await?;
            ensure!(
                catalog.project.workers.contains(&PublicKey::from(&key)),
                "worker is outside the project allowlist"
            );
            let model = catalog
                .project
                .tasks
                .iter()
                .find_map(|task| match &task.recipe {
                    Recipe::Gsm8k(recipe) => Some(recipe.as_ref()),
                    _ => None,
                });
            let cached_catalog = catalog.clone();
            let prepared = tokio::task::spawn_blocking(move || {
                Worker::prepare_local(&self.cache, key, &cached_catalog, self.executor)
            })
            .await
            .context("join local worker preparation")??;
            let warm_model = if let Some(recipe) = model {
                recipe.validate().context("validate inference recipe")?;
                let path = prepared.cache.artifact_path(&recipe.model);
                match std::fs::symlink_metadata(path) {
                    Ok(_) => true,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        fetch_model(
                            &reader,
                            &prepared.cache,
                            &catalog,
                            recipe,
                            self.interrupt_model_after,
                        )
                        .await?;
                        false
                    }
                    Err(error) => return Err(error).context("inspect cached inference model"),
                }
            } else {
                false
            };
            let worker = tokio::task::spawn_blocking(move || prepared.finish())
                .await
                .context("join worker preparation")??;
            if warm_model {
                eprintln!(concat!(
                    "model_transfer warm_cache=true status=completed ",
                    "starting_offset=0 payload_bytes=0 transfer_sync_seconds=0"
                ));
            }
            run_worker(
                &reader,
                &catalog,
                &Arc::new(worker),
                self.once,
                self.max_input_bytes,
                self.interrupt_input_after,
            )
            .await
        }
        .await;
        let shutdown = reader.transport.shutdown().await;
        outcome.and(shutdown)
    }
}

async fn fetch_model(
    reader: &Reader,
    cache: &Cache,
    catalog: &SignedProject,
    recipe: &hydra_protocol::inference::InferenceRecipe,
    interrupt: Option<u64>,
) -> Result<()> {
    let mut partial = match cache.partial(recipe.model) {
        Ok(partial) => partial,
        Err(CacheError::Busy) => {
            bail!("another worker process is already downloading this model into the cache")
        }
        Err(error) => return Err(error).context("open partial model"),
    };
    let starting_offset = partial.offset();
    let started = Instant::now();
    let request = serde_json::to_vec(&BulkRequest::Model {
        project: catalog.signer,
        generation: catalog.project.generation,
    })
    .context("encode model request")?;
    let outcome = download(
        reader,
        &mut partial,
        &request,
        recipe.model,
        interrupt,
        "model",
    )
    .await;
    let payload_bytes = partial.offset() - starting_offset;
    let synced = partial.sync().context("sync partial model");
    let status = match &outcome {
        Err(error) if error.is::<InterruptedForTesting>() => "interrupted",
        Err(error) if error.is::<Refused>() => "refused",
        Err(_) => "failed",
        Ok(()) if synced.is_err() => "failed",
        Ok(()) => "completed",
    };
    eprintln!(
        "model_transfer warm_cache=false status={status} starting_offset={starting_offset} payload_bytes={payload_bytes} transfer_sync_seconds={:.3}",
        started.elapsed().as_secs_f64()
    );
    outcome.context("download inference model")?;
    synced?;
    let sha256 = recipe.model_sha256;
    tokio::task::spawn_blocking(move || partial.finish_pinned(sha256))
        .await
        .context("join model verification")?
        .context("verify and publish downloaded model")
}

async fn run_worker(
    reader: &Reader,
    catalog: &SignedProject,
    worker: &Arc<Worker>,
    once: bool,
    max_input_bytes: u64,
    interrupt: Option<u64>,
) -> Result<()> {
    loop {
        match run_once(reader, catalog, worker, max_input_bytes, interrupt).await {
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
    worker: &Arc<Worker>,
    max_input_bytes: u64,
    interrupt: Option<u64>,
) -> Result<Option<SignedResult>> {
    worker.verify_before_claim()?;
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
    let limit = if assignment.task.recipe.is_inference() {
        max_input_bytes.min(MAX_SHARD_INPUT_BYTES)
    } else {
        max_input_bytes
    };
    ensure!(
        input.size <= limit,
        "task input exceeds worker's size limit"
    );
    fetch_input(
        reader,
        &worker.cache,
        LeaseRef::from(&assignment),
        input,
        interrupt,
    )
    .await
    .with_context(|| format!("fetch input for task {}", assignment.task.id))?;
    let task = assignment.task.id;
    let executor = Arc::clone(worker);
    let result = tokio::task::spawn_blocking(move || executor.execute(&assignment))
        .await
        .context("join worker execution")??;
    upload_output(reader, &worker.cache, &result)
        .await
        .with_context(|| format!("submit remote result for task {task}"))?;
    Ok(Some(result))
}

async fn upload_output(reader: &Reader, cache: &Cache, result: &SignedResult) -> Result<()> {
    let request = serde_json::to_vec(&UploadRequest {
        result: result.clone(),
    })
    .context("encode result upload request")?;
    let send = async || {
        let source = FileSource::new(cache.open_reader(result.result.output)?)?;
        reader
            .transport
            .upload_bulk(reader.publisher.clone(), &request, source)
            .await
    };
    match send().await {
        // The coordinator deduplicates an exact signed result if the original
        // upload committed before the connection failed to deliver the reply.
        Err(error) if !error.is::<Refused>() => {
            eprintln!("result upload failed, retrying: {error:#}");
            send().await.context("retry result upload")
        }
        outcome => outcome,
    }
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
    interrupt: Option<u64>,
) -> Result<()> {
    let cached = cache.clone();
    match tokio::task::spawn_blocking(move || cached.verify(input)).await? {
        Ok(()) => return Ok(()),
        Err(CacheError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    let mut partial = match cache.partial(input) {
        Ok(partial) => partial,
        Err(CacheError::Busy) => {
            bail!("another worker process is already downloading this input into the cache")
        }
        Err(error) => return Err(error).context("open partial input"),
    };
    if partial.offset() > 0 {
        eprintln!(
            "resuming input {} at offset {}",
            input.digest,
            partial.offset()
        );
    }
    let request =
        serde_json::to_vec(&BulkRequest::Input { lease }).context("encode bulk request")?;
    let outcome = download(reader, &mut partial, &request, input, interrupt, "input").await;
    // Retain every byte received so far, whether or not the transfer finished.
    let synced = partial.sync().context("sync partial input");
    outcome?;
    synced?;
    match tokio::task::spawn_blocking(move || partial.finish())
        .await
        .context("join input verification")?
    {
        Ok(()) => Ok(()),
        // `finish` already discarded the corrupt staged bytes.
        Err(error) => Err(error).context("verify and publish downloaded input"),
    }
}

async fn download(
    reader: &Reader,
    partial: &mut Partial,
    request: &[u8],
    input: ArtifactRef,
    interrupt: Option<u64>,
    label: &str,
) -> Result<()> {
    let mut retries = 0;
    let mut since_sync = 0u64;
    let started = partial.offset();
    loop {
        // Disk work runs inside this callback on the runtime thread. That is
        // acceptable: the runtime is current-thread and each append is at most
        // 256 KiB.
        let result = reader
            .transport
            .fetch_bulk(
                reader.publisher.clone(),
                request,
                partial.offset(),
                input.size,
                |chunk| {
                    partial.append(chunk)?;
                    since_sync += chunk.len() as u64;
                    if since_sync >= SYNC_INTERVAL_BYTES {
                        partial.sync()?;
                        since_sync = 0;
                    }
                    if let Some(limit) = interrupt
                        && partial.offset() - started >= limit
                    {
                        partial.sync()?;
                        return Err(InterruptedForTesting.into());
                    }
                    Ok(())
                },
            )
            .await;
        match result {
            Ok(end) => {
                ensure!(end == input.size, "bulk transfer ended early");
                return Ok(());
            }
            Err(error) => {
                if error.is::<InterruptedForTesting>()
                    || error.is::<Refused>()
                    || retries >= FETCH_RETRIES
                {
                    return Err(error);
                }
                retries += 1;
                partial
                    .sync()
                    .with_context(|| format!("sync partial {label}"))?;
                eprintln!(
                    "{label} transfer failed at offset {}, retrying ({retries}/{FETCH_RETRIES}): {error:#}",
                    partial.offset()
                );
                tokio::time::sleep(RETRY_BACKOFF).await;
            }
        }
    }
}

#[derive(Debug)]
struct InterruptedForTesting;
impl std::fmt::Display for InterruptedForTesting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("transfer interrupted for testing")
    }
}
impl std::error::Error for InterruptedForTesting {}
