use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use hydra_artifacts::Cache;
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

pub(crate) struct Assignment {
    pub project: PublicKey,
    pub generation: u64,
    pub task: Task,
    pub attempt: u64,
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
}
