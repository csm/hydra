use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::work::Assignment;
use hydra_protocol::{ArtifactRef, Digest, PublicKey, Recipe, SignedProject, SignedResult, Task};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

pub(crate) struct Coordinator {
    root: PathBuf,
    trusted_project: PublicKey,
    cache: Cache,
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
        })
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
    pub fn read_remote_input(
        &self,
        worker: PublicKey,
        lease: hydra_protocol::work::LeaseRef,
        offset: u64,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        let artifact = {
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
            task.input
        };
        // Authorization is a snapshot at request time. Artifacts are immutable, so
        // the bounded disk read can finish after the lease expires or is replaced.
        Ok(self.cache.read_chunk(artifact, offset, max_bytes)?)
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
        let expected = recipe_output(task);
        ensure!(
            result.output
                == ArtifactRef {
                    digest: Digest(*blake3::hash(expected.as_bytes()).as_bytes()),
                    size: expected.len().try_into()?,
                },
            "result does not match the recipe"
        );
        Ok(true)
    }
}

pub(crate) fn recipe_output(task: &Task) -> String {
    match task.recipe {
        Recipe::Blake3 => format!("{}\n", task.input.digest),
    }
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
        let output = output_cache.insert(recipe_output(&retry.task).as_bytes())?;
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
        assert_eq!(
            coordinator.read_remote_input(worker_id, lease, 2, 4)?,
            b"nthe"
        );
        assert!(
            coordinator
                .read_remote_input(other_id, lease, 0, 4)
                .is_err()
        );
        let mut stale = lease;
        stale.attempt += 1;
        assert!(
            coordinator
                .read_remote_input(worker_id, stale, 0, 4)
                .is_err()
        );
        {
            let _lock = coordinator.lock()?;
            let mut state = coordinator.load()?;
            state.leases.get_mut(&lease.task).unwrap().expires_at_ms = 0;
            coordinator.save(&state, false)?;
        }
        let coordinator = Coordinator::open(root.path(), project)?;
        let retry = coordinator.claim_remote(other_id, project, 7)?.unwrap();
        assert!(retry.attempt > assignment.attempt);
        assert!(
            coordinator
                .read_remote_input(worker_id, lease, 0, 4)
                .is_err()
        );
        let retry_lease = hydra_protocol::work::LeaseRef::from(&retry);
        assert_eq!(
            coordinator.read_remote_input(other_id, retry_lease, 0, 4)?,
            b"synt"
        );
        let stale_bytes = recipe_output(&assignment.task).into_bytes();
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
        let bytes = recipe_output(&assignment.task).into_bytes();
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
        assert!(
            coordinator
                .read_remote_input(worker_id, lease, 0, 4)
                .is_err()
        );
        assert!(
            coordinator
                .submit_remote(worker_id, result.clone(), b"wrong")
                .is_err()
        );
        Coordinator::open(root.path(), project)?.submit_remote(worker_id, result, &bytes)?;
        Ok(())
    }
}
