mod routes;
mod state;

use std::{
    fs::File,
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
    ArtifactRef, PublicKey, SignedProject, SignedResult,
    authority::SignedAuthority,
    work::{Assignment, BulkRequest, EpochRequest, LeaseRef, Request, UploadRequest},
};
use serde::{Serialize, de::DeserializeOwned};

use crate::{
    coordinator::{Coordinator, DEFAULT_MAX_OUTPUT_BYTES},
    discovery::{self, Fetch, NetworkOptions, Reader},
    inference::{MAX_SHARD_INPUT_BYTES, executor::ExecutorOptions},
    print_json, read_key,
    worker::Worker,
};
use routes::{LoopbackPeer, Routes};
use state::WorkerState;

pub(crate) const WORK_OPERATION: u8 = 2;
pub(crate) const AUTHORITY_OPERATION: u8 = 4;
// Standalone messages remain bare JSON. Replicated work and bulk messages
// start with this version byte followed by the JSON epoch envelope.
const EPOCH_VERSION: u8 = 1;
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
    /// Project-signed authority record supplying initial failover candidates.
    #[arg(long)]
    authority: Option<PathBuf>,
    /// Socket of the alternate signed coordinator in loopback mode.
    #[arg(long, requires = "loopback")]
    standby_loopback_peer: Option<SocketAddr>,
    /// Address of a signed coordinator in loopback mode. Repeat for additional endpoints.
    #[arg(long, requires = "loopback", value_name = "ENDPOINT=SOCKET")]
    coordinator_loopback_peer: Vec<LoopbackPeer>,
    /// Process at most one task and exit.
    #[arg(long)]
    once: bool,
    /// Emit validated claim observations to stderr.
    #[arg(long)]
    observe_claims: bool,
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
    #[command(flatten)]
    training: crate::training::ExecutorOptions,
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
    let (epoch, request) = decode_request(request).context("decode work request")?;
    // Iroh authenticated this Ed25519 key during the handshake. The work
    // request has no caller-supplied worker ID.
    let worker = PublicKey(*peer.as_bytes());
    match request {
        Request::Claim {
            project,
            generation,
        } => Ok(serde_json::to_vec(
            &coordinator.claim_remote(worker, project, generation, epoch)?,
        )?),
        Request::ClaimTraining {
            project,
            generation,
            cuda,
        } => Ok(serde_json::to_vec(
            &coordinator.claim_remote_with_capability(
                worker,
                project,
                generation,
                epoch,
                Some(cuda),
            )?,
        )?),
        Request::Submit { result, output } => {
            coordinator.submit_remote(worker, result, &output, epoch)?;
            Ok(Vec::new())
        }
        Request::PendingResultObsolete { result } => Ok(serde_json::to_vec(
            &coordinator.pending_result_obsolete(worker, &result, epoch)?,
        )?),
    }
}

impl Work {
    pub(crate) async fn run(self) -> Result<()> {
        let key = read_key(&self.worker_key_file)?;
        let seed: Option<SignedAuthority> = self
            .authority
            .map(|path| {
                serde_json::from_reader(File::open(path).context("open worker authority")?)
                    .context("read worker authority")
            })
            .transpose()?;
        let reader = self
            .reader
            .connect(Some(SecretKey::from_bytes(&key.to_bytes())))
            .await?;
        let mut routes = Routes::new(
            reader,
            self.standby_loopback_peer,
            self.coordinator_loopback_peer,
        )?;
        let outcome = async {
            let worker_id = PublicKey::from(&key);
            let (catalog, state) =
                start_session(&mut routes, &self.cache, worker_id, seed, self.once).await?;
            let mut session = Session {
                routes: &mut routes,
                state,
            };
            let cache = Cache::open(&self.cache)?;
            if session.state.pending().is_some() {
                loop {
                    match session.retry_pending(&cache).await {
                        Ok(Some(result)) => {
                            print_json(&result)?;
                            if self.once {
                                return Ok(());
                            }
                            break;
                        }
                        Ok(None) => break,
                        Err(error) => retry_worker_error(error, self.once).await?,
                    }
                }
            }
            let model = catalog
                .project
                .tasks
                .iter()
                .find_map(|task| task.recipe.inference_model());
            let cached_catalog = catalog.clone();
            let prepared = tokio::task::spawn_blocking(move || {
                Worker::prepare_local(
                    &self.cache,
                    key,
                    &cached_catalog,
                    self.executor,
                    self.training,
                )
            })
            .await
            .context("join local worker preparation")??;
            let warm_model = if let Some(model) = model {
                let path = prepared.cache.artifact_path(&model.0);
                match std::fs::symlink_metadata(path) {
                    Ok(_) => true,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        loop {
                            let attempt = async {
                                let epoch = session.refresh(catalog.project.generation).await?;
                                fetch_model(
                                    &session.routes.reader,
                                    &prepared.cache,
                                    &catalog,
                                    model,
                                    self.interrupt_model_after,
                                    epoch,
                                )
                                .await
                            }
                            .await;
                            match attempt {
                                Ok(()) => break,
                                Err(error) => retry_worker_error(error, self.once).await?,
                            }
                        }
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
                &mut session,
                &catalog,
                &Arc::new(worker),
                self.once,
                self.observe_claims,
                self.max_input_bytes,
                self.interrupt_input_after,
            )
            .await
        }
        .await;
        let shutdown = routes.reader.transport.shutdown().await;
        outcome.and(shutdown)
    }
}

struct Session<'a> {
    routes: &'a mut Routes,
    state: WorkerState,
}

impl Session<'_> {
    async fn refresh(&mut self, generation: u64) -> Result<Option<u64>> {
        self.state.sync()?;
        let authority = self
            .routes
            .refresh(self.state.authority(), Some(generation))
            .await?;
        if let Some(authority) = authority {
            let epoch = authority.authority.epoch;
            if self.state.authority() != Some(&authority) {
                self.state.remember_authority(authority)?;
            }
            Ok(Some(epoch))
        } else {
            Ok(None)
        }
    }

    async fn retry_pending(&mut self, cache: &Cache) -> Result<Option<SignedResult>> {
        self.state.sync()?;
        let Some(result) = self.state.pending().cloned() else {
            return Ok(None);
        };
        let epoch = self.refresh(result.result.generation).await?;
        let reader = &self.routes.reader;
        match upload_output(reader, cache, &result, epoch).await {
            Ok(()) => {
                self.state.clear_pending()?;
                Ok(Some(result))
            }
            Err(error) if error.is::<Refused>() => {
                let request = Request::PendingResultObsolete { result };
                let reply = call(reader, &encode_work(&request, epoch)?)
                    .await
                    .context("check pending result after upload refusal")?;
                if serde_json::from_slice::<bool>(&reply).context("decode pending result status")? {
                    self.state.clear_pending()?;
                    eprintln!("coordinator retired the pending result: {error:#}");
                    Ok(None)
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }
}

async fn start_session(
    routes: &mut Routes,
    cache_root: &std::path::Path,
    worker: PublicKey,
    seed: Option<SignedAuthority>,
    once: bool,
) -> Result<(SignedProject, WorkerState)> {
    let project = routes.reader.project_key();
    let recorded = routes.reader.recorded_generation()?;
    if let Some(seed) = &seed {
        routes.verify_seed(seed)?;
    }
    let generation = recorded
        .into_iter()
        .chain(seed.iter().map(|signed| signed.authority.generation))
        .max();
    let mut state = generation
        .map(|generation| WorkerState::open(cache_root, project, generation, worker))
        .transpose()?;
    let saved = state.as_ref().and_then(WorkerState::authority);
    let floor = match (
        saved,
        seed.as_ref()
            .filter(|signed| Some(signed.authority.generation) == generation),
    ) {
        (Some(saved), Some(seed)) => {
            ensure!(
                saved.authority.epoch != seed.authority.epoch || saved == seed,
                "supplied authority conflicts at recorded epoch"
            );
            Some(if saved.authority.epoch >= seed.authority.epoch {
                saved
            } else {
                seed
            })
        }
        (saved, seed) => saved.or(seed),
    };
    let (catalog, authority) = loop {
        let attempt = async {
            let authority = routes
                .refresh(floor, floor.map(|signed| signed.authority.generation))
                .await?;
            let catalog = routes
                .reader
                .fetch(authority.as_ref().map(|signed| signed.authority.generation))
                .await?;
            Ok((catalog, authority))
        }
        .await;
        match attempt {
            Ok(started) => break started,
            Err(error) => retry_worker_error(error, once).await?,
        }
    };
    ensure!(
        catalog.project.workers.contains(&worker),
        "worker is outside the project allowlist"
    );
    if Some(catalog.project.generation) != generation {
        state = Some(WorkerState::open(
            cache_root,
            project,
            catalog.project.generation,
            worker,
        )?);
    }
    let mut state = state.context("worker state is missing for the verified catalog")?;
    if let Some(authority) = authority {
        state.remember_authority(authority)?;
    }
    Ok((catalog, state))
}

async fn retry_worker_error(error: anyhow::Error, once: bool) -> Result<()> {
    if once || error.is::<InterruptedForTesting>() {
        return Err(error);
    }
    eprintln!("remote worker: {error:#}");
    tokio::time::sleep(Duration::from_secs(1)).await;
    Ok(())
}

async fn fetch_model(
    reader: &Reader,
    cache: &Cache,
    catalog: &SignedProject,
    (artifact, sha256): (ArtifactRef, hydra_protocol::Sha256),
    interrupt: Option<u64>,
    epoch: Option<u64>,
) -> Result<()> {
    let mut partial = match cache.partial(artifact) {
        Ok(partial) => partial,
        Err(CacheError::Busy) => {
            bail!("another worker process is already downloading this model into the cache")
        }
        Err(error) => return Err(error).context("open partial model"),
    };
    let starting_offset = partial.offset();
    let started = Instant::now();
    let request = encode_request(
        &BulkRequest::Model {
            project: catalog.signer,
            generation: catalog.project.generation,
        },
        epoch,
    )
    .context("encode model request")?;
    let outcome = download(reader, &mut partial, &request, artifact, interrupt, "model").await;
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
    tokio::task::spawn_blocking(move || partial.finish_pinned(sha256))
        .await
        .context("join model verification")?
        .context("verify and publish downloaded model")
}

async fn run_worker(
    session: &mut Session<'_>,
    catalog: &SignedProject,
    worker: &Arc<Worker>,
    once: bool,
    observe_claims: bool,
    max_input_bytes: u64,
    interrupt: Option<u64>,
) -> Result<()> {
    loop {
        match run_once(
            session,
            catalog,
            worker,
            observe_claims,
            max_input_bytes,
            interrupt,
        )
        .await
        {
            Ok(Some(result)) => print_json(&result)?,
            Ok(None) => {}
            Err(error) => {
                retry_worker_error(error, once).await?;
                continue;
            }
        }
        if once {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn run_once(
    session: &mut Session<'_>,
    catalog: &SignedProject,
    worker: &Arc<Worker>,
    observe_claims: bool,
    max_input_bytes: u64,
    interrupt: Option<u64>,
) -> Result<Option<SignedResult>> {
    if let Some(result) = session.retry_pending(&worker.cache).await? {
        return Ok(Some(result));
    }
    let epoch = session.refresh(catalog.project.generation).await?;
    let reader = &session.routes.reader;
    worker.verify_before_claim()?;
    let request = match worker.cuda_capability() {
        Some(cuda) => Request::ClaimTraining {
            project: catalog.signer,
            generation: catalog.project.generation,
            cuda,
        },
        None => Request::Claim {
            project: catalog.signer,
            generation: catalog.project.generation,
        },
    };
    let claim = encode_work(&request, epoch)?;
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
    } else if assignment.task.recipe.training_assignment().is_some() {
        max_input_bytes.min(hydra_protocol::training::MAX_INPUT_PACKAGE_BYTES)
    } else {
        max_input_bytes
    };
    ensure!(
        input.size <= limit,
        "task input exceeds worker's size limit"
    );
    if observe_claims {
        match epoch {
            Some(epoch) => eprintln!(
                "claim task={} attempt={} authority_epoch={epoch}",
                assignment.task.id, assignment.attempt
            ),
            None => eprintln!(
                "claim task={} attempt={}",
                assignment.task.id, assignment.attempt
            ),
        }
    }
    fetch_input(
        reader,
        &worker.cache,
        LeaseRef::from(&assignment),
        input,
        interrupt,
        epoch,
    )
    .await
    .with_context(|| format!("fetch input for task {}", assignment.task.id))?;
    let task = assignment.task.id;
    let executor = Arc::clone(worker);
    let result = tokio::task::spawn_blocking(move || executor.execute(&assignment))
        .await
        .context("join worker execution")??;
    worker.cache.verify_durable(&result.result.output)?;
    session.state.remember_pending(result)?;
    session
        .retry_pending(&worker.cache)
        .await
        .with_context(|| format!("submit remote result for task {task}"))
}

async fn upload_output(
    reader: &Reader,
    cache: &Cache,
    result: &SignedResult,
    epoch: Option<u64>,
) -> Result<()> {
    let request = encode_request(
        &UploadRequest {
            result: result.clone(),
        },
        epoch,
    )
    .context("encode result upload request")?;
    cache
        .verify(result.result.output)
        .context("verify pending output")?;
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

fn encode_work(request: &Request, epoch: Option<u64>) -> Result<Vec<u8>> {
    let mut bytes = vec![WORK_OPERATION];
    bytes.extend(encode_request(request, epoch).context("encode work request")?);
    Ok(bytes)
}

fn encode_request<T: Serialize>(request: &T, epoch: Option<u64>) -> Result<Vec<u8>> {
    if let Some(epoch) = epoch {
        let mut bytes = vec![EPOCH_VERSION];
        serde_json::to_writer(&mut bytes, &EpochRequest { epoch, request })?;
        Ok(bytes)
    } else {
        Ok(serde_json::to_vec(request)?)
    }
}

pub(crate) fn decode_request<T: DeserializeOwned>(bytes: &[u8]) -> Result<(Option<u64>, T)> {
    if let Some(body) = bytes.strip_prefix(&[EPOCH_VERSION]) {
        let EpochRequest { epoch, request } = serde_json::from_slice(body)?;
        ensure!(epoch > 0, "work authority epoch must be positive");
        Ok((Some(epoch), request))
    } else {
        Ok((None, serde_json::from_slice(bytes)?))
    }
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
    epoch: Option<u64>,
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
        encode_request(&BulkRequest::Input { lease }, epoch).context("encode bulk request")?;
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
