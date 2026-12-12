use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
#[cfg(feature = "network")]
use std::io::{Seek, SeekFrom, Write};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
#[cfg(feature = "network")]
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::work::Assignment;
use hydra_protocol::{ArtifactRef, Digest, PublicKey, Recipe, SignedProject, SignedResult, Task};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

#[cfg(feature = "network")]
pub(crate) const DEFAULT_MAX_OUTPUT_BYTES: u64 = 128 * 1024 * 1024;

#[cfg(feature = "network")]
struct UploadPermit(Arc<AtomicUsize>);

#[cfg(feature = "network")]
impl UploadPermit {
    fn acquire(active: &Arc<AtomicUsize>) -> Result<Self> {
        active
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < 4).then_some(n + 1)
            })
            .map_err(|_| anyhow::anyhow!("too many concurrent uploads"))?;
        Ok(Self(Arc::clone(active)))
    }
}

#[cfg(feature = "network")]
impl Drop for UploadPermit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(feature = "network")]
pub(crate) struct OutputUpload {
    coordinator: Arc<Coordinator>,
    result: SignedResult,
    file: File,
    received: u64,
    _permit: UploadPermit,
}

pub(crate) struct Coordinator {
    root: PathBuf,
    trusted_project: PublicKey,
    cache: Cache,
    #[cfg(feature = "network")]
    max_output_bytes: u64,
    #[cfg(feature = "network")]
    active_uploads: Arc<AtomicUsize>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
struct Lease {
    worker: PublicKey,
    attempt: u64,
    expires_at_ms: u64,
}

#[derive(Deserialize, Serialize)]
struct State {
    project: SignedProject,
    lease_seconds: NonZeroU32,
    last_attempt: u64,
    leases: BTreeMap<u64, Lease>,
    accepted: BTreeMap<u64, SignedResult>,
}

#[derive(Serialize)]
pub(crate) struct Status {
    project: PublicKey,
    generation: u64,
    tasks: Vec<TaskStatus>,
}

#[derive(Serialize)]
struct TaskStatus {
    id: u64,
    lease: Option<Lease>,
    accepted: Option<SignedResult>,
}

impl Coordinator {
    pub fn initialize(
        root: &Path,
        trusted_project: PublicKey,
        project: SignedProject,
        lease_seconds: NonZeroU32,
    ) -> Result<()> {
        project.verify(trusted_project)?;
        let coordinator = Self::at(root, trusted_project)?;
        let _lock = coordinator.lock()?;
        ensure!(
            !coordinator.state_path().try_exists()?,
            "coordinator is already initialized"
        );
        for task in &project.project.tasks {
            coordinator
                .cache
                .verify(task.input)
                .with_context(|| format!("verify input for task {}", task.id))?;
        }
        coordinator.save(&State::new(project, lease_seconds), true)
    }

    pub fn open(root: &Path, trusted_project: PublicKey) -> Result<Self> {
        root.join("state.json")
            .metadata()
            .context("open coordinator state")?;
        let coordinator = Self::at(root, trusted_project)?;
        let _lock = coordinator.lock()?;
        coordinator.load()?;
        Ok(coordinator)
    }

    fn at(root: &Path, trusted_project: PublicKey) -> Result<Self> {
        Ok(Self {
            root: root.to_path_buf(),
            trusted_project,
            cache: Cache::open(root.join("artifacts"))?,
            #[cfg(feature = "network")]
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            #[cfg(feature = "network")]
            active_uploads: Arc::new(AtomicUsize::new(0)),
        })
    }

    #[cfg(feature = "network")]
    pub fn with_max_output_bytes(mut self, max_output_bytes: u64) -> Self {
        self.max_output_bytes = max_output_bytes;
        self
    }

    pub fn claim(&self, worker: PublicKey) -> Result<Option<Assignment>> {
        let _lock = self.lock()?;
        let mut state = self.load()?;
        let now = now_ms()?;
        let expires_at_ms = now
            .checked_add(u64::from(state.lease_seconds.get()) * 1000)
            .context("lease duration exceeds supported range")?;
        let assignment = state.claim(worker, now, expires_at_ms)?;
        if assignment.is_some() {
            self.save(&state, false)?;
        }
        Ok(assignment)
    }

    #[cfg(feature = "network")]
    pub fn project(&self) -> Result<SignedProject> {
        let _lock = self.lock()?;
        Ok(self.load()?.project)
    }

    #[cfg(feature = "network")]
    pub fn claim_remote(
        &self,
        worker: PublicKey,
        project: PublicKey,
        generation: u64,
    ) -> Result<Option<hydra_protocol::work::Assignment>> {
        let _lock = self.lock()?;
        let mut state = self.load()?;
        state.authorize(worker)?;
        ensure!(project == state.project.signer, "project key mismatch");
        ensure!(
            generation == state.project.project.generation,
            "project generation mismatch"
        );
        let now = now_ms()?;
        if let Some((task, lease)) = state.project.project.tasks.iter().find_map(|task| {
            state
                .leases
                .get(&task.id)
                .filter(|lease| lease.worker == worker && now < lease.expires_at_ms)
                .map(|lease| (task, lease))
        }) {
            // A previous claim may have renamed state before its directory sync failed.
            self.sync_state()?;
            return Ok(Some(hydra_protocol::work::Assignment {
                project,
                generation,
                task: task.clone(),
                attempt: lease.attempt,
            }));
        }
        let expires_at_ms = now
            .checked_add(u64::from(state.lease_seconds.get()) * 1000)
            .context("lease duration exceeds supported range")?;
        let assignment = state.claim(worker, now, expires_at_ms)?;
        if assignment.is_some() {
            self.save(&state, false)?;
        }
        Ok(assignment)
    }

    #[cfg(feature = "network")]
    /// Check that `lease` is live for `worker` and return its task input.
    pub fn authorize_input(
        &self,
        worker: PublicKey,
        lease: hydra_protocol::work::LeaseRef,
    ) -> Result<ArtifactRef> {
        let _lock = self.lock()?;
        let state = self.load()?;
        state.authorize(worker)?;
        ensure!(
            lease.project == state.project.signer,
            "project key mismatch"
        );
        ensure!(
            lease.generation == state.project.project.generation,
            "project generation mismatch"
        );
        let task = state
            .project
            .project
            .tasks
            .iter()
            .find(|task| task.id == lease.task)
            .context("unknown task")?;
        let current = state.leases.get(&task.id).context("task has no lease")?;
        ensure!(
            current.worker == worker
                && current.attempt == lease.attempt
                && now_ms()? < current.expires_at_ms,
            "request does not match a live lease"
        );
        Ok(task.input)
    }

    #[cfg(feature = "network")]
    /// Open the coordinator's cached copy of `artifact` for reading.
    pub fn open_input(&self, artifact: ArtifactRef) -> Result<std::fs::File> {
        Ok(self.cache.open_reader(artifact)?)
    }

    #[cfg(feature = "network")]
    pub fn begin_output_upload(
        self: &Arc<Self>,
        worker: PublicKey,
        result: SignedResult,
        size: u64,
    ) -> Result<OutputUpload> {
        ensure!(
            worker == result.signer,
            "connection identity does not match result signer"
        );
        ensure!(
            size == result.result.output.size,
            "upload size does not match signed result"
        );
        ensure!(
            size <= self.max_output_bytes,
            "declared output size {size} exceeds coordinator limit of {} bytes",
            self.max_output_bytes
        );
        let permit = UploadPermit::acquire(&self.active_uploads)?;
        {
            let _lock = self.lock()?;
            self.load()?.needs_commit(&result, now_ms()?)?;
        }
        Ok(OutputUpload {
            coordinator: Arc::clone(self),
            result,
            file: tempfile::tempfile_in(self.root.join("artifacts"))?,
            received: 0,
            _permit: permit,
        })
    }

    #[cfg(feature = "network")]
    pub fn submit_remote(
        &self,
        worker: PublicKey,
        result: SignedResult,
        output: &[u8],
    ) -> Result<()> {
        ensure!(
            worker == result.signer,
            "connection identity does not match result signer"
        );
        let _lock = self.lock()?;
        let mut state = self.load()?;
        let commit = state.needs_commit(&result, now_ms()?)?;
        // Import also verifies the supplied bytes on an idempotent replay.
        self.cache.import(result.result.output, output)?;
        if commit {
            state.leases.remove(&result.result.task);
            state.accepted.insert(result.result.task, result);
            self.save(&state, false)?;
        } else {
            self.sync_state()?;
        }
        Ok(())
    }

    pub fn authorize(&self, worker: PublicKey) -> Result<()> {
        let _lock = self.lock()?;
        self.load()?.authorize(worker)
    }

    pub fn fetch_input(&self, artifact: ArtifactRef, destination: &Cache) -> Result<()> {
        Ok(self.cache.transfer_to(destination, artifact)?)
    }

    pub fn submit(&self, result: SignedResult, source: &Cache) -> Result<()> {
        let _lock = self.lock()?;
        let mut state = self.load()?;
        let output = result.result.output;
        if state.needs_commit(&result, now_ms()?)? {
            source.transfer_to(&self.cache, output)?;
            state.leases.remove(&result.result.task);
            state.accepted.insert(result.result.task, result);
            self.save(&state, false)?;
        } else {
            self.cache.verify(output)?;
            self.sync_state()?;
        }
        Ok(())
    }

    pub fn status(&self) -> Result<Status> {
        let _lock = self.lock()?;
        let state = self.load()?;
        let now = now_ms()?;
        Ok(Status {
            project: self.trusted_project,
            generation: state.project.project.generation,
            tasks: state
                .project
                .project
                .tasks
                .iter()
                .map(|task| TaskStatus {
                    id: task.id,
                    lease: state
                        .leases
                        .get(&task.id)
                        .copied()
                        .filter(|lease| now < lease.expires_at_ms),
                    accepted: state.accepted.get(&task.id).cloned(),
                })
                .collect(),
        })
    }

    fn lock(&self) -> Result<File> {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join("coordinator.lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    fn state_path(&self) -> PathBuf {
        self.root.join("state.json")
    }

    fn load(&self) -> Result<State> {
        let file = File::open(self.state_path()).context("open coordinator state")?;
        let state: State = serde_json::from_reader(file).context("read coordinator state")?;
        state.project.verify(self.trusted_project)?;
        Ok(state)
    }

    fn sync_state(&self) -> Result<()> {
        File::open(self.state_path())?.sync_all()?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    fn save(&self, state: &State, initial: bool) -> Result<()> {
        let mut temp = NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(temp.as_file_mut(), state)?;
        temp.as_file().sync_all()?;
        if initial {
            temp.persist_noclobber(self.state_path())?;
        } else {
            temp.persist(self.state_path())?;
        }
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }
}

#[cfg(feature = "network")]
impl hydra_network::bulk::UploadSink for OutputUpload {
    fn write_chunk(&mut self, chunk: &[u8]) -> Result<()> {
        let end = self
            .received
            .checked_add(u64::try_from(chunk.len())?)
            .context("upload size overflow")?;
        ensure!(
            end <= self.result.result.output.size,
            "upload exceeds signed size"
        );
        self.file.write_all(chunk)?;
        self.received = end;
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<()> {
        let output = self.result.result.output;
        ensure!(self.received == output.size, "upload size mismatch");
        self.file.seek(SeekFrom::Start(0))?;
        // Import and its durability checks can hash large files; do so without the state lock.
        self.coordinator.cache.import(output, &mut self.file)?;
        let _lock = self.coordinator.lock()?;
        let mut state = self.coordinator.load()?;
        if state.needs_commit(&self.result, now_ms()?)? {
            state.leases.remove(&self.result.result.task);
            state
                .accepted
                .insert(self.result.result.task, self.result.clone());
            self.coordinator.save(&state, false)?;
        } else {
            self.coordinator.sync_state()?;
        }
        Ok(())
    }
}

impl State {
    fn new(project: SignedProject, lease_seconds: NonZeroU32) -> Self {
        Self {
            project,
            lease_seconds,
            last_attempt: 0,
            leases: BTreeMap::new(),
            accepted: BTreeMap::new(),
        }
    }

    fn authorize(&self, worker: PublicKey) -> Result<()> {
        ensure!(
            self.project.project.workers.contains(&worker),
            "worker {worker} is outside the project allowlist"
        );
        Ok(())
    }

    fn claim(
        &mut self,
        worker: PublicKey,
        now: u64,
        expires_at_ms: u64,
    ) -> Result<Option<Assignment>> {
        self.authorize(worker)?;
        let available = self.project.project.tasks.iter().find(|task| {
            !self.accepted.contains_key(&task.id)
                && self
                    .leases
                    .get(&task.id)
                    .is_none_or(|lease| now >= lease.expires_at_ms)
        });
        let Some(task) = available else {
            return Ok(None);
        };
        self.last_attempt = self
            .last_attempt
            .checked_add(1)
            .context("lease ID exhausted")?;
        self.leases.insert(
            task.id,
            Lease {
                worker,
                attempt: self.last_attempt,
                expires_at_ms,
            },
        );
        Ok(Some(Assignment {
            project: self.project.signer,
            generation: self.project.project.generation,
            task: task.clone(),
            attempt: self.last_attempt,
        }))
    }

    fn needs_commit(&self, signed: &SignedResult, now: u64) -> Result<bool> {
        signed.verify()?;
        self.authorize(signed.signer)?;
        let result = &signed.result;
        ensure!(
            result.project == self.project.signer,
            "project key mismatch"
        );
        ensure!(
            result.generation == self.project.project.generation,
            "project generation mismatch"
        );
        let task = self
            .project
            .project
            .tasks
            .iter()
            .find(|task| task.id == result.task)
            .context("unknown task")?;
        if let Some(accepted) = self.accepted.get(&task.id) {
            ensure!(accepted == signed, "task already has an accepted result");
            return Ok(false);
        }
        let lease = self.leases.get(&task.id).context("task has no lease")?;
        if lease.worker != signed.signer
            || lease.attempt != result.attempt
            || now >= lease.expires_at_ms
        {
            bail!("submission does not match a live lease");
        }
        let expected = match task.recipe {
            Recipe::Blake3 => {
                let bytes = blake3_recipe_output(task);
                ArtifactRef {
                    digest: Digest(*blake3::hash(bytes.as_bytes()).as_bytes()),
                    size: bytes.len().try_into()?,
                }
            }
            Recipe::Copy => task.input,
        };
        ensure!(
            result.output == expected,
            "result does not match the recipe"
        );
        Ok(true)
    }
}

pub(crate) fn blake3_recipe_output(task: &Task) -> String {
    format!("{}\n", task.input.digest)
}

fn now_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hydra_protocol::{Project, SigningKey, TaskResult};

    #[test]
    fn restart_reissues_expired_lease_and_commits_one_result() -> Result<()> {
        let root = tempfile::tempdir()?;
        let cache = Cache::open(root.path().join("artifacts"))?;
        let input = cache.insert(&b"synthetic input"[..])?;
        let project_key = SigningKey::from_bytes(&[1; 32]);
        let interrupted_worker = SigningKey::from_bytes(&[2; 32]);
        let retry_worker = SigningKey::from_bytes(&[3; 32]);
        let pin = (&project_key).into();
        let project = Project {
            generation: 1,
            workers: vec![(&interrupted_worker).into(), (&retry_worker).into()],
            tasks: vec![Task {
                id: 4,
                input,
                recipe: Recipe::Blake3,
            }],
        };
        let envelope = SignedProject::sign(project, &project_key)?;
        Coordinator::initialize(root.path(), pin, envelope, NonZeroU32::new(60).unwrap())?;

        let first = {
            let coordinator = Coordinator::open(root.path(), pin)?;
            let _lock = coordinator.lock()?;
            let mut state = coordinator.load()?;
            let assignment = state.claim((&interrupted_worker).into(), 0, 1000)?.unwrap();
            assert!(state.claim((&retry_worker).into(), 999, 1999)?.is_none());
            coordinator.save(&state, false)?;
            assignment
        };

        let coordinator = Coordinator::open(root.path(), pin)?;
        let retry = coordinator.claim((&retry_worker).into())?.unwrap();
        assert_eq!(retry.task, first.task);
        assert!(retry.attempt > first.attempt);
        let output_cache = Cache::open(root.path().join("worker-cache"))?;
        let output = output_cache.insert(blake3_recipe_output(&retry.task).as_bytes())?;
        let stale = TaskResult {
            project: pin,
            generation: retry.generation,
            task: retry.task.id,
            attempt: first.attempt,
            output,
        };
        let stale = SignedResult::sign(stale, &interrupted_worker);
        assert!(coordinator.submit(stale.clone(), &output_cache).is_err());
        assert!(cache.verify(output).is_err());

        let mut result = stale.result.clone();
        result.attempt = retry.attempt;
        let mut wrong = result.clone();
        wrong.output = input;
        assert!(
            coordinator
                .submit(SignedResult::sign(wrong, &retry_worker), &output_cache)
                .is_err()
        );
        assert!(
            coordinator
                .submit(
                    SignedResult::sign(result.clone(), &interrupted_worker),
                    &output_cache
                )
                .is_err()
        );
        let signed = SignedResult::sign(result, &retry_worker);
        coordinator.submit(signed.clone(), &output_cache)?;
        drop(coordinator);

        let reopened = Coordinator::open(root.path(), pin)?;
        reopened.submit(signed.clone(), &output_cache)?;
        assert!(reopened.submit(stale, &output_cache).is_err());
        assert!(reopened.claim((&retry_worker).into())?.is_none());
        assert_eq!(reopened.status()?.tasks[0].accepted, Some(signed));
        assert!(reopened.status()?.tasks[0].lease.is_none());
        cache.verify(output)?;
        Ok(())
    }
    #[cfg(feature = "network")]
    #[test]
    fn remote_identity_lease_and_replay_are_checked() -> Result<()> {
        let root = tempfile::tempdir()?;
        let cache = Cache::open(root.path().join("artifacts"))?;
        let input = cache.insert(&b"synthetic input"[..])?;
        let project_key = SigningKey::from_bytes(&[11; 32]);
        let worker = SigningKey::from_bytes(&[12; 32]);
        let other = SigningKey::from_bytes(&[13; 32]);
        let project = PublicKey::from(&project_key);
        let worker_id = PublicKey::from(&worker);
        let other_id = PublicKey::from(&other);
        let signed_project = SignedProject::sign(
            Project {
                generation: 7,
                workers: vec![worker_id, other_id],
                tasks: vec![Task {
                    id: 1,
                    input,
                    recipe: Recipe::Blake3,
                }],
            },
            &project_key,
        )?;
        Coordinator::initialize(
            root.path(),
            project,
            signed_project.clone(),
            NonZeroU32::new(60).unwrap(),
        )?;
        let coordinator = Coordinator::open(root.path(), project)?;
        assert_eq!(coordinator.project()?, signed_project);
        assert!(coordinator.claim_remote(worker_id, project, 8).is_err());
        assert!(
            coordinator
                .claim_remote(
                    PublicKey::from(&SigningKey::from_bytes(&[14; 32])),
                    project,
                    7
                )
                .is_err()
        );
        let assignment = coordinator.claim_remote(worker_id, project, 7)?.unwrap();
        assert_eq!(
            coordinator.claim_remote(worker_id, project, 7)?,
            Some(assignment.clone())
        );
        let lease = hydra_protocol::work::LeaseRef::from(&assignment);
        assert_eq!(coordinator.authorize_input(worker_id, lease)?, input);
        let mut opened = Vec::new();
        std::io::Read::read_to_end(&mut coordinator.open_input(input)?, &mut opened)?;
        assert_eq!(&opened[2..6], b"nthe");
        assert!(coordinator.authorize_input(other_id, lease).is_err());
        let mut stale = lease;
        stale.attempt += 1;
        assert!(coordinator.authorize_input(worker_id, stale).is_err());
        {
            let _lock = coordinator.lock()?;
            let mut state = coordinator.load()?;
            state.leases.get_mut(&lease.task).unwrap().expires_at_ms = 0;
            coordinator.save(&state, false)?;
        }
        let coordinator = Coordinator::open(root.path(), project)?;
        let retry = coordinator.claim_remote(other_id, project, 7)?.unwrap();
        assert!(retry.attempt > assignment.attempt);
        assert!(coordinator.authorize_input(worker_id, lease).is_err());
        let retry_lease = hydra_protocol::work::LeaseRef::from(&retry);
        assert_eq!(coordinator.authorize_input(other_id, retry_lease)?, input);
        let stale_bytes = blake3_recipe_output(&assignment.task).into_bytes();
        let stale_output = ArtifactRef {
            digest: Digest(*blake3::hash(&stale_bytes).as_bytes()),
            size: stale_bytes.len() as u64,
        };
        let stale_result = SignedResult::sign(
            TaskResult {
                project,
                generation: 7,
                task: 1,
                attempt: assignment.attempt,
                output: stale_output,
            },
            &worker,
        );
        assert!(
            coordinator
                .submit_remote(worker_id, stale_result, &stale_bytes)
                .is_err()
        );
        let assignment = retry;
        let worker_id = other_id;
        let worker = other;
        let lease = retry_lease;
        let bytes = blake3_recipe_output(&assignment.task).into_bytes();
        let output = ArtifactRef {
            digest: Digest(*blake3::hash(&bytes).as_bytes()),
            size: bytes.len() as u64,
        };
        let result = SignedResult::sign(
            TaskResult {
                project,
                generation: 7,
                task: 1,
                attempt: assignment.attempt,
                output,
            },
            &worker,
        );
        assert!(
            coordinator
                .submit_remote(
                    PublicKey::from(&SigningKey::from_bytes(&[12; 32])),
                    result.clone(),
                    &bytes
                )
                .is_err()
        );
        assert!(
            coordinator
                .submit_remote(worker_id, result.clone(), b"wrong")
                .is_err()
        );
        coordinator.submit_remote(worker_id, result.clone(), &bytes)?;
        assert!(coordinator.authorize_input(worker_id, lease).is_err());
        assert!(
            coordinator
                .submit_remote(worker_id, result.clone(), b"wrong")
                .is_err()
        );
        Coordinator::open(root.path(), project)?.submit_remote(worker_id, result, &bytes)?;
        Ok(())
    }
    #[cfg(feature = "network")]
    #[test]
    fn bulk_upload_checks_replay_and_expired_lease() -> Result<()> {
        use hydra_network::bulk::UploadSink;
        let root = tempfile::tempdir()?;
        let cache = Cache::open(root.path().join("artifacts"))?;
        let input = cache.insert(&b"bulk synthetic input"[..])?;
        let project_key = SigningKey::from_bytes(&[21; 32]);
        let worker = SigningKey::from_bytes(&[22; 32]);
        let worker_id = PublicKey::from(&worker);
        let project = PublicKey::from(&project_key);
        Coordinator::initialize(
            root.path(),
            project,
            SignedProject::sign(
                Project {
                    generation: 1,
                    workers: vec![worker_id],
                    tasks: vec![Task {
                        id: 1,
                        input,
                        recipe: Recipe::Copy,
                    }],
                },
                &project_key,
            )?,
            NonZeroU32::new(60).unwrap(),
        )?;
        let coordinator =
            Arc::new(Coordinator::open(root.path(), project)?.with_max_output_bytes(input.size));
        let assignment = coordinator.claim_remote(worker_id, project, 1)?.unwrap();
        let result = SignedResult::sign(
            TaskResult {
                project,
                generation: 1,
                task: 1,
                attempt: assignment.attempt,
                output: input,
            },
            &worker,
        );
        let mut too_large = result.result.clone();
        too_large.output.size += 1;
        let too_large = SignedResult::sign(too_large, &worker);
        let error = match coordinator.begin_output_upload(worker_id, too_large, input.size + 1) {
            Ok(_) => panic!("over-limit upload was accepted"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("exceeds coordinator limit"));
        let uploads = (0..4)
            .map(|_| coordinator.begin_output_upload(worker_id, result.clone(), input.size))
            .collect::<Result<Vec<_>>>()?;
        assert!(
            coordinator
                .begin_output_upload(worker_id, result.clone(), input.size)
                .is_err()
        );
        drop(uploads);
        drop(coordinator.begin_output_upload(worker_id, result.clone(), input.size)?);
        let mut short = coordinator.begin_output_upload(worker_id, result.clone(), input.size)?;
        short.write_chunk(b"short")?;
        assert!(Box::new(short).finish().is_err());
        assert!(
            coordinator
                .begin_output_upload(project, result.clone(), input.size)
                .is_err()
        );
        assert!(
            coordinator
                .begin_output_upload(worker_id, result.clone(), input.size + 1)
                .is_err()
        );
        let mut corrupt = coordinator.begin_output_upload(worker_id, result.clone(), input.size)?;
        corrupt.write_chunk(&vec![0; input.size as usize])?;
        assert!(Box::new(corrupt).finish().is_err());
        let mut stale = coordinator.begin_output_upload(worker_id, result.clone(), input.size)?;
        stale.write_chunk(b"bulk synthetic input")?;
        {
            let _lock = coordinator.lock()?;
            let mut state = coordinator.load()?;
            state.leases.get_mut(&1).unwrap().expires_at_ms = 0;
            coordinator.save(&state, false)?;
        }
        assert!(Box::new(stale).finish().is_err());
        let assignment = coordinator.claim_remote(worker_id, project, 1)?.unwrap();
        let result = SignedResult::sign(
            TaskResult {
                project,
                generation: 1,
                task: 1,
                attempt: assignment.attempt,
                output: input,
            },
            &worker,
        );
        let mut upload = coordinator.begin_output_upload(worker_id, result.clone(), input.size)?;
        upload.write_chunk(b"bulk synthetic input")?;
        Box::new(upload).finish()?;
        let mut replay = coordinator.begin_output_upload(worker_id, result.clone(), input.size)?;
        replay.write_chunk(&vec![0; input.size as usize])?;
        assert!(Box::new(replay).finish().is_err());
        let mut replay = coordinator.begin_output_upload(worker_id, result, input.size)?;
        replay.write_chunk(b"bulk synthetic input")?;
        Box::new(replay).finish()?;
        Ok(())
    }
}
