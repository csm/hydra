mod replicas;
mod replication;
mod revision;

#[cfg(feature = "network")]
pub(crate) use revision::Head;
#[cfg(not(feature = "network"))]
use revision::Head;

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
#[cfg(feature = "network")]
use std::io::{Read, Seek, SeekFrom, Write};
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
use hydra_protocol::training::CudaCapability;
use hydra_protocol::work::{Assignment, LeaseRef};
use hydra_protocol::{ArtifactRef, Digest, PublicKey, Recipe, SignedProject, SignedResult, Task};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::inference::{
    LEASE_SECONDS, MAX_OUTCOME_BYTES, MAX_SHARD_INPUT_BYTES, Observation, decode_outcome,
    decode_shard,
};
use crate::training::BundlePolicy;
use replicas::{ReplicaSet, ShardStatus, rotating_workers};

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
    inference: bool,
    epoch: Option<u64>,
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
    #[cfg(feature = "network")]
    standby: Option<crate::replication::Link>,
    #[cfg(feature = "network")]
    serving_endpoint: Option<PublicKey>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
struct Lease {
    worker: PublicKey,
    attempt: u64,
    expires_at_ms: u64,
}

#[derive(Clone, Deserialize, Serialize)]
struct State {
    project: SignedProject,
    lease_seconds: NonZeroU32,
    last_attempt: u64,
    leases: BTreeMap<u64, Lease>,
    accepted: BTreeMap<u64, SignedResult>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    replicas: BTreeMap<u64, ReplicaSet>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    training_attempts: BTreeMap<u64, Vec<u64>>,
}

#[derive(Clone, Copy)]
enum Submission {
    Replay,
    Legacy,
    Inference { slot: usize },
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
    #[serde(skip_serializing_if = "Option::is_none")]
    inference: Option<ShardStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    training_attempts: Option<Vec<u64>>,
}

impl Coordinator {
    pub fn initialize(
        root: &Path,
        trusted_project: PublicKey,
        project: SignedProject,
        lease_seconds: NonZeroU32,
    ) -> Result<()> {
        project.verify(trusted_project)?;
        validate_lease_duration(&project, lease_seconds)?;
        let coordinator = Self::at(root, trusted_project)?;
        let _lock = coordinator.lock()?;
        coordinator.require_standalone()?;
        ensure!(
            !coordinator.state_path().try_exists()?,
            "coordinator is already initialized"
        );
        let mut training_binding = None;
        let mut evaluation_run = None;
        for task in &project.project.tasks {
            if task.recipe.is_inference() {
                coordinator.verify_evaluation_run(task, &mut evaluation_run)?;
                ensure!(
                    task.input.size <= MAX_SHARD_INPUT_BYTES,
                    "shard input exceeds size limit"
                );
                let mut bytes = Vec::new();
                coordinator.cache.copy_verified(task.input, &mut bytes)?;
                decode_shard(task, &bytes)?;
            } else if matches!(task.recipe, Recipe::TrainingV1 { .. }) {
                coordinator.verify_training_input(
                    task,
                    &mut training_binding,
                    BundlePolicy::Current,
                )?;
            } else {
                coordinator
                    .cache
                    .verify(task.input)
                    .with_context(|| format!("verify input for task {}", task.id))?;
            }
        }
        coordinator.save(&State::new(project, lease_seconds), true)
    }

    pub fn open(root: &Path, trusted_project: PublicKey) -> Result<Self> {
        ensure!(
            revision::exists(root)? || root.join("state.json").try_exists()?,
            "coordinator state is missing"
        );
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
            #[cfg(feature = "network")]
            standby: None,
            #[cfg(feature = "network")]
            serving_endpoint: None,
        })
    }

    #[cfg(feature = "network")]
    pub fn with_max_output_bytes(mut self, max_output_bytes: u64) -> Self {
        self.max_output_bytes = max_output_bytes;
        self
    }

    #[cfg(test)]
    pub fn claim(&self, worker: PublicKey) -> Result<Option<Assignment>> {
        self.claim_with_capability(worker, None)
    }

    pub fn claim_with_capability(
        &self,
        worker: PublicKey,
        cuda: Option<CudaCapability>,
    ) -> Result<Option<Assignment>> {
        let _lock = self.lock()?;
        let mut state = self.load()?;
        let recover_live_lease = !state.replicas.is_empty() || cuda.is_some();
        self.claim_locked(&mut state, worker, recover_live_lease, cuda)
    }

    pub fn project(&self) -> Result<SignedProject> {
        let _lock = self.lock()?;
        Ok(self.load()?.project)
    }

    #[cfg(feature = "network")]
    pub fn current_authority(&self) -> Result<Option<hydra_protocol::authority::SignedAuthority>> {
        let _lock = self.lock()?;
        if !revision::exists(&self.root)? {
            self.load_standalone()?;
            return Ok(None);
        }
        Ok(Some(self.serving_head()?.authority))
    }

    #[cfg(feature = "network")]
    fn load_for_epoch(&self, epoch: Option<u64>) -> Result<State> {
        if revision::exists(&self.root)? {
            let head = self.serving_head()?;
            ensure!(
                epoch == Some(head.authority.authority.epoch),
                "coordinator epoch mismatch"
            );
            Ok(head.state)
        } else {
            ensure!(epoch.is_none(), "standalone coordinator requires no epoch");
            self.load_standalone()
        }
    }

    #[cfg(feature = "network")]
    pub fn pending_result_obsolete(
        &self,
        worker: PublicKey,
        result: &SignedResult,
        epoch: Option<u64>,
    ) -> Result<bool> {
        let _lock = self.lock()?;
        let state = self.load_for_epoch(epoch)?;
        ensure!(
            worker == result.signer,
            "connection identity does not match result signer"
        );
        result.verify()?;
        state.authorize(worker)?;
        state.lookup_task(result_ref(result))?;
        let now = now_ms()?;
        Ok(state.submission(result, now).is_err())
    }

    #[cfg(feature = "network")]
    pub fn claim_remote(
        &self,
        worker: PublicKey,
        project: PublicKey,
        generation: u64,
        epoch: Option<u64>,
    ) -> Result<Option<Assignment>> {
        self.claim_remote_with_capability(worker, project, generation, epoch, None)
    }

    #[cfg(feature = "network")]
    pub fn claim_remote_with_capability(
        &self,
        worker: PublicKey,
        project: PublicKey,
        generation: u64,
        epoch: Option<u64>,
        cuda: Option<CudaCapability>,
    ) -> Result<Option<hydra_protocol::work::Assignment>> {
        let _lock = self.lock()?;
        let mut state = self.load_for_epoch(epoch)?;
        state.authorize(worker)?;
        ensure!(project == state.project.signer, "project key mismatch");
        ensure!(
            generation == state.project.project.generation,
            "project generation mismatch"
        );
        self.claim_locked(&mut state, worker, true, cuda)
    }

    fn claim_locked(
        &self,
        state: &mut State,
        worker: PublicKey,
        recover_live_lease: bool,
        cuda: Option<CudaCapability>,
    ) -> Result<Option<Assignment>> {
        let now = now_ms()?;
        let training = state.project.project.tasks.iter().find(|task| {
            matches!(task.recipe, Recipe::TrainingV1 { worker: assigned, .. } if assigned == worker)
        });
        let training_ready = match (training, cuda) {
            (Some(task), Some(cuda)) => {
                let (binding, _) =
                    crate::training::read_input(&self.cache, task, BundlePolicy::Current)?;
                crate::training::check_capability(&binding, &cuda)?;
                true
            }
            _ => false,
        };
        if recover_live_lease && let Some(assignment) = state.live_assignment(worker, now) {
            if matches!(assignment.task.recipe, Recipe::TrainingV1 { .. }) && !training_ready {
                return Ok(None);
            }
            // A previous claim may have renamed state before its directory sync failed.
            self.sync_state()?;
            return Ok(Some(assignment));
        }
        let expires_at_ms = now
            .checked_add(u64::from(state.lease_seconds.get()) * 1000)
            .context("lease duration exceeds supported range")?;
        let assignment = state.claim_with_training(worker, now, expires_at_ms, training_ready)?;
        if assignment.is_some() {
            self.save(state, false)?;
        }
        Ok(assignment)
    }

    #[cfg(feature = "network")]
    /// Check that `lease` is live for `worker` and return its task input.
    pub fn authorize_input(
        &self,
        worker: PublicKey,
        lease: LeaseRef,
        epoch: Option<u64>,
    ) -> Result<ArtifactRef> {
        let _lock = self.lock()?;
        let state = self.load_for_epoch(epoch)?;
        state.authorize(worker)?;
        let (index, task) = state.lookup_task(lease)?;
        state.check_lease(index, task.id, worker, lease.attempt, now_ms()?)?;
        Ok(task.input)
    }

    #[cfg(feature = "network")]
    /// Authorize the pinned model for an enrolled worker before it claims work.
    pub fn authorize_model(
        &self,
        worker: PublicKey,
        project: PublicKey,
        generation: u64,
        epoch: Option<u64>,
    ) -> Result<ArtifactRef> {
        let _lock = self.lock()?;
        let state = self.load_for_epoch(epoch)?;
        state.authorize(worker)?;
        ensure!(project == state.project.signer, "project key mismatch");
        ensure!(
            generation == state.project.project.generation,
            "project generation mismatch"
        );
        let recipe = state
            .project
            .project
            .tasks
            .iter()
            .find_map(|task| task.recipe.inference_model())
            .context("catalog has no inference tasks")?;
        Ok(recipe.0)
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
        epoch: Option<u64>,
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
        let inference = {
            let _lock = self.lock()?;
            let state = self.load_for_epoch(epoch)?;
            state.submission(&result, now_ms()?)?;
            state.replicas.contains_key(&result.result.task)
        };
        Ok(OutputUpload {
            coordinator: Arc::clone(self),
            result,
            file: tempfile::tempfile_in(self.root.join("artifacts"))?,
            received: 0,
            inference,
            epoch,
            _permit: permit,
        })
    }

    #[cfg(feature = "network")]
    pub fn submit_remote(
        &self,
        worker: PublicKey,
        result: SignedResult,
        output: &[u8],
        epoch: Option<u64>,
    ) -> Result<()> {
        ensure!(
            worker == result.signer,
            "connection identity does not match result signer"
        );
        self.submit_bytes(result, output, epoch)
    }

    pub(crate) fn accepted_results(&self) -> Result<Vec<SignedResult>> {
        let _lock = self.lock()?;
        Ok(self.load()?.accepted.values().cloned().collect())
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
        match state.submission(&result, now_ms()?)? {
            Submission::Replay => {
                self.cache.verify(output)?;
                self.sync_state()
            }
            Submission::Legacy => {
                source.transfer_to(&self.cache, output)?;
                self.commit_legacy(&mut state, result)
            }
            Submission::Inference { slot } => {
                let mut bytes = Vec::new();
                source.copy_verified(output, &mut bytes)?;
                self.commit_inference(&mut state, result, slot, &bytes)
            }
        }
    }

    #[cfg(feature = "network")]
    fn submit_bytes(&self, result: SignedResult, bytes: &[u8], epoch: Option<u64>) -> Result<()> {
        let _lock = self.lock()?;
        let mut state = self.load_for_epoch(epoch)?;
        match state.submission(&result, now_ms()?)? {
            Submission::Replay => {
                // Verify the supplied bytes on an idempotent replay, too.
                self.cache.import(result.result.output, bytes)?;
                self.sync_state()
            }
            Submission::Legacy => {
                self.cache.import(result.result.output, bytes)?;
                self.commit_legacy(&mut state, result)
            }
            Submission::Inference { slot } => {
                self.commit_inference(&mut state, result, slot, bytes)
            }
        }
    }

    fn commit_legacy(&self, state: &mut State, result: SignedResult) -> Result<()> {
        let (_, task) = state.lookup_task(result_ref(&result))?;
        self.verify_recipe_output(task, &result, BundlePolicy::Current)?;
        state.leases.remove(&result.result.task);
        state.accepted.insert(result.result.task, result);
        self.save(state, false)
    }

    fn commit_inference(
        &self,
        state: &mut State,
        result: SignedResult,
        slot: usize,
        bytes: &[u8],
    ) -> Result<()> {
        let (_, task) = state.lookup_task(result_ref(&result))?;
        let observation = decode_outcome(task, result.signer, bytes)?;
        let answer = observation.value_for(crate::inference::prompt_limit(&task.recipe));
        let id = result.result.task;

        self.cache.import(result.result.output, bytes)?;
        state
            .replicas
            .get_mut(&id)
            .context("inference task has no replica state")?
            .finalize(slot, result, answer)?;
        self.save(state, false)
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
                .enumerate()
                .map(|(index, task)| TaskStatus {
                    id: task.id,
                    lease: state
                        .leases
                        .get(&task.id)
                        .copied()
                        .filter(|lease| now < lease.expires_at_ms),
                    accepted: state.accepted.get(&task.id).cloned(),
                    inference: state.replicas.get(&task.id).map(|replicas| {
                        replicas.status(
                            state.workers(index),
                            now,
                            state.project.uses_elastic_replicas(),
                        )
                    }),
                    training_attempts: matches!(task.recipe, Recipe::TrainingV1 { .. }).then(
                        || {
                            state
                                .training_attempts
                                .get(&task.id)
                                .cloned()
                                .unwrap_or_default()
                        },
                    ),
                })
                .collect(),
        })
    }

    pub fn observations(&self) -> Result<Vec<Observation>> {
        let _lock = self.lock()?;
        let state = self.load()?;
        ensure!(
            !state.replicas.is_empty(),
            "project has no inference shards"
        );
        Ok(self
            .observations_locked(&state)?
            .into_iter()
            .map(|(_, row)| row)
            .collect())
    }

    pub(crate) fn model_bound_results(
        root: &Path,
        project: PublicKey,
        expected: &SignedProject,
    ) -> Result<(Vec<(SignedResult, Observation)>, u64)> {
        ensure!(
            root.join("artifacts").is_dir(),
            "coordinator artifact cache is missing"
        );
        let coordinator = Self::at(root, project)?;
        let _lock = coordinator.lock()?;
        let state = coordinator.recovery_state()?;
        ensure!(
            &state.project == expected,
            "coordinator catalog differs from inventory"
        );
        ensure!(
            state
                .project
                .project
                .tasks
                .iter()
                .all(|task| matches!(task.recipe, Recipe::ModelBoundEvalV1(_)))
                && !state.replicas.is_empty()
                && state
                    .replicas
                    .values()
                    .all(|shard| shard.decision().is_some()),
            "model-bound evaluation catalog is incomplete"
        );
        coordinator.verify_snapshot(&state)?;
        // The attempt counter comes from the same snapshot as the results.
        Ok((coordinator.observations_locked(&state)?, state.last_attempt))
    }

    pub(crate) fn training_result(
        root: &Path,
        project: PublicKey,
        id: u64,
    ) -> Result<(Task, SignedResult)> {
        let (task, result, _) = Self::training_history(root, project, id)?;
        Ok((task, result))
    }

    /// The committed training result with every attempt ID leased for its task.
    pub(crate) fn training_history(
        root: &Path,
        project: PublicKey,
        id: u64,
    ) -> Result<(Task, SignedResult, Vec<u64>)> {
        ensure!(
            root.join("artifacts").is_dir(),
            "coordinator artifact cache is missing"
        );
        let coordinator = Self::at(root, project)?;
        let _lock = coordinator.lock()?;
        let mut state = coordinator.recovery_state()?;
        coordinator.verify_snapshot_with_bundle(&state, true, BundlePolicy::IncludeFrozenPilot)?;
        let result = state
            .accepted
            .remove(&id)
            .context("task has no committed result")?;
        let (_, task) = state.lookup_task(result_ref(&result))?;
        ensure!(
            task.recipe.training_assignment().is_some(),
            "task has no training recipe"
        );
        let task = task.clone();
        let attempts = state.training_attempts.remove(&id).unwrap_or_default();
        Ok((task, result, attempts))
    }

    fn observations_locked(&self, state: &State) -> Result<Vec<(SignedResult, Observation)>> {
        let mut observations = Vec::new();
        for (index, task) in state.project.project.tasks.iter().enumerate() {
            let Some(replicas) = state.replicas.get(&task.id) else {
                continue;
            };
            let workers = state.workers(index);
            for (slot, replica) in replicas.finalized() {
                let signed = &replica.evidence;
                signed.verify()?;
                state.authorize(signed.signer)?;
                ensure!(
                    signed.result.attempt > 0 && signed.result.attempt <= state.last_attempt,
                    "invalid replica attempt"
                );
                ensure!(
                    replicas.slot(slot).lease.is_none(),
                    "accepted replica has a lease"
                );
                let (stored_index, _) = state.lookup_task(result_ref(signed))?;
                ensure!(
                    stored_index == index
                        && (state.project.uses_elastic_replicas()
                            || signed.signer == workers[slot]),
                    "replica evidence does not match signed work"
                );
                let output = signed.result.output;
                ensure!(
                    output.size <= MAX_OUTCOME_BYTES,
                    "outcome exceeds size limit"
                );
                let mut bytes = Vec::new();
                self.cache.copy_verified(output, &mut bytes)?;
                let observation = decode_outcome(task, signed.signer, &bytes)?;
                ensure!(
                    observation.value_for(crate::inference::prompt_limit(&task.recipe))
                        == replica.answer,
                    "stored replica vote disagrees with outcome"
                );
                observations.push((signed.clone(), observation));
            }
            replicas.verify_decision()?;
        }
        Ok(observations)
    }

    /// Verify a single locked snapshot without writing its state or artifacts.
    pub fn verify_recovery(root: &Path, trusted_project: PublicKey) -> Result<()> {
        ensure!(
            root.join("artifacts").is_dir(),
            "coordinator artifact cache is missing"
        );
        let coordinator = Self::at(root, trusted_project)?;
        let _lock = coordinator.lock()?;
        coordinator.verify_snapshot_with_bundle(
            &coordinator.recovery_state()?,
            true,
            BundlePolicy::IncludeFrozenPilot,
        )
    }

    fn recovery_state(&self) -> Result<State> {
        if revision::exists(&self.root)? {
            Ok(Head::load(&self.root, self.trusted_project)?.state)
        } else {
            self.load_standalone()
        }
    }

    fn verify_snapshot(&self, state: &State) -> Result<()> {
        self.verify_snapshot_with_inputs(state, true)
    }

    fn verify_snapshot_with_inputs(&self, state: &State, verify_inputs: bool) -> Result<()> {
        self.verify_snapshot_with_bundle(state, verify_inputs, BundlePolicy::Current)
    }

    fn verify_snapshot_with_bundle(
        &self,
        state: &State,
        verify_inputs: bool,
        policy: BundlePolicy,
    ) -> Result<()> {
        state.verify_shape()?;
        let mut models = Vec::new();
        let mut training_binding = None;
        let mut evaluation_run = None;
        for (index, task) in state.project.project.tasks.iter().enumerate() {
            if let Some(model) = task.recipe.inference_model() {
                if verify_inputs {
                    self.verify_evaluation_run(task, &mut evaluation_run)?;
                    ensure!(
                        task.input.size <= MAX_SHARD_INPUT_BYTES,
                        "shard input exceeds size limit"
                    );
                    let mut bytes = Vec::new();
                    self.cache
                        .copy_verified(task.input, &mut bytes)
                        .with_context(|| format!("verify input for task {}", task.id))?;
                    decode_shard(task, &bytes)
                        .with_context(|| format!("decode input for task {}", task.id))?;
                    if !models.contains(&model) {
                        self.cache
                            .open_pinned(model.0, model.1)
                            .with_context(|| format!("verify model for task {}", task.id))?;
                        models.push(model);
                    }
                }
                if !state.project.uses_elastic_replicas() {
                    state.verify_replica_leases(index, task, false)?;
                }
            } else if verify_inputs && matches!(task.recipe, Recipe::TrainingV1 { .. }) {
                self.verify_training_input(task, &mut training_binding, policy)?;
            } else if verify_inputs {
                self.cache
                    .verify(task.input)
                    .with_context(|| format!("verify input for task {}", task.id))?;
            }
        }
        for (&task_id, lease) in &state.leases {
            let task = state
                .project
                .project
                .tasks
                .iter()
                .find(|task| task.id == task_id)
                .context("lease references unknown task")?;
            ensure!(
                !task.recipe.is_inference(),
                "legacy lease references inference task {task_id}"
            );
            state
                .authorize(lease.worker)
                .context("lease worker is not enrolled")?;
            ensure!(
                lease.attempt > 0 && lease.attempt <= state.last_attempt,
                "invalid lease attempt for task {task_id}"
            );
            ensure!(
                !state.accepted.contains_key(&task_id),
                "accepted task {task_id} has a lease"
            );
        }
        for (&task_id, signed) in &state.accepted {
            signed
                .verify()
                .with_context(|| format!("verify result signature for task {task_id}"))?;
            state.authorize(signed.signer)?;
            let (_, task) = state.lookup_task(result_ref(signed))?;
            ensure!(
                task.id == task_id && !task.recipe.is_inference(),
                "accepted result does not match legacy task {task_id}"
            );
            ensure!(
                signed.result.attempt > 0 && signed.result.attempt <= state.last_attempt,
                "invalid accepted attempt for task {task_id}"
            );
            self.verify_recipe_output(task, signed, policy)
                .with_context(|| format!("verify recipe output for task {task_id}"))?;
            self.cache
                .verify(signed.result.output)
                .with_context(|| format!("verify accepted output for task {task_id}"))?;
        }
        self.observations_locked(state)
            .context("verify inference evidence")?;
        Ok(())
    }

    fn verify_training_input(
        &self,
        task: &Task,
        previous: &mut Option<hydra_protocol::training::TrainingBinding>,
        policy: BundlePolicy,
    ) -> Result<()> {
        let (mut binding, _) = crate::training::read_input(&self.cache, task, policy)?;
        binding.seed = hydra_protocol::training::SEEDS[0];
        if let Some(previous) = previous {
            ensure!(
                *previous == binding,
                "training seeds have different input bindings"
            );
        } else {
            *previous = Some(binding);
        }
        Ok(())
    }

    fn verify_evaluation_run(&self, task: &Task, verified: &mut Option<ArtifactRef>) -> Result<()> {
        if let Recipe::ModelBoundEvalV1(recipe) = &task.recipe
            && *verified != Some(recipe.run)
        {
            self.cache
                .verify(recipe.run)
                .context("verify bound evaluation run")?;
            *verified = Some(recipe.run);
        }
        Ok(())
    }

    fn verify_recipe_output(
        &self,
        task: &Task,
        signed: &SignedResult,
        policy: BundlePolicy,
    ) -> Result<()> {
        let output = signed.result.output;
        if matches!(task.recipe, Recipe::TrainingV1 { .. }) {
            return crate::training::verify_output(&self.cache, task, signed, policy);
        }
        if matches!(task.recipe, Recipe::DatasetPreprocessV1) {
            ensure!(
                task.input.size <= crate::dataset::recipe::MAX_SHARD_BYTES,
                "dataset input exceeds size limit"
            );
            let mut input = Vec::new();
            self.cache.copy_verified(task.input, &mut input)?;
            let expected = crate::dataset::recipe::preprocess(&input)?;
            ensure!(
                output.size == expected.len() as u64
                    && output.digest == Digest(*blake3::hash(&expected).as_bytes()),
                "result does not match the recipe"
            );
            Ok(())
        } else {
            verify_legacy_output(task, output)
        }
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
        #[cfg(feature = "network")]
        if revision::exists(&self.root)? && self.serving_endpoint.is_some() {
            return Ok(self.serving_head()?.state);
        }
        self.require_standalone()?;
        self.load_standalone()
    }

    #[cfg(feature = "network")]
    fn serving_head(&self) -> Result<Head> {
        if let Some(standby) = &self.standby {
            return self.reconcile(standby);
        }
        let head = Head::load(&self.root, self.trusted_project)?;
        ensure!(
            self.serving_endpoint == Some(head.authority.authority.active)
                && head.authority.authority.standby.is_none(),
            "coordinator is not the promoted active"
        );
        Head::sync(&self.root)?;
        Ok(head)
    }

    fn require_standalone(&self) -> Result<()> {
        ensure!(
            !revision::exists(&self.root)?,
            "replicated state requires an active coordinator with its authorized standby"
        );
        Ok(())
    }

    fn load_standalone(&self) -> Result<State> {
        let file = File::open(self.state_path()).context("open coordinator state")?;
        let state: State = serde_json::from_reader(file).context("read coordinator state")?;
        state.project.verify(self.trusted_project)?;
        state.verify_shape()?;
        Ok(state)
    }

    fn sync_state(&self) -> Result<()> {
        #[cfg(feature = "network")]
        if self.serving_endpoint.is_some() && revision::exists(&self.root)? {
            return Head::sync(&self.root);
        }
        File::open(self.state_path())?.sync_all()?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    fn save(&self, state: &State, initial: bool) -> Result<()> {
        #[cfg(feature = "network")]
        if let Some(standby) = &self.standby {
            return self.replicate(standby, state);
        }
        #[cfg(feature = "network")]
        if revision::exists(&self.root)? {
            let head = self.serving_head()?;
            let now = now_ms()?;
            for result in state.new_evidence(&head.state) {
                head.state.submission(result, now)?;
            }
            let revision = head.revision.checked_add(1).context("revision overflow")?;
            let candidate = Head::new(head.authority, revision, state.clone())?;
            return candidate.publish(&self.root, false);
        }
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
        if self.inference {
            let mut bytes = Vec::new();
            self.file.take(output.size + 1).read_to_end(&mut bytes)?;
            return self
                .coordinator
                .submit_bytes(self.result, &bytes, self.epoch);
        }
        // Import and its durability checks can hash large files; do so without the state lock.
        self.coordinator.cache.import(output, &mut self.file)?;
        let _lock = self.coordinator.lock()?;
        let mut state = self.coordinator.load_for_epoch(self.epoch)?;
        match state.submission(&self.result, now_ms()?)? {
            Submission::Replay => self.coordinator.sync_state(),
            Submission::Legacy => self.coordinator.commit_legacy(&mut state, self.result),
            Submission::Inference { .. } => bail!("submission recipe changed during upload"),
        }
    }
}

impl State {
    fn verify_shape(&self) -> Result<()> {
        validate_lease_duration(&self.project, self.lease_seconds)?;
        let mut training_ids = std::collections::BTreeSet::new();
        for (&id, attempts) in &self.training_attempts {
            let task = self
                .project
                .project
                .tasks
                .iter()
                .find(|task| task.id == id)
                .context("training history references unknown task")?;
            let (worker, _) = task
                .recipe
                .training_assignment()
                .context("training history references another recipe")?;
            ensure!(
                (1..=crate::training::MAX_ATTEMPTS).contains(&attempts.len())
                    && attempts.windows(2).all(|p| p[0] < p[1])
                    && attempts.iter().all(|&attempt| {
                        (1..=self.last_attempt).contains(&attempt) && training_ids.insert(attempt)
                    }),
                "invalid training attempt history"
            );
            let latest = *attempts.last().unwrap();
            let lease = self.leases.get(&id);
            let result = self.accepted.get(&id);
            ensure!(
                lease.is_none_or(|lease| lease.worker == worker && lease.attempt == latest)
                    && result.is_none_or(
                        |result| result.signer == worker && result.result.attempt == latest
                    ),
                "training history does not match the latest lease or result"
            );
        }
        for task in &self.project.project.tasks {
            if task.recipe.training_assignment().is_some()
                && (self.leases.contains_key(&task.id) || self.accepted.contains_key(&task.id))
            {
                ensure!(
                    self.training_attempts.contains_key(&task.id),
                    "missing training history"
                );
            }
        }
        ensure!(
            self.replicas.len()
                == self
                    .project
                    .project
                    .tasks
                    .iter()
                    .filter(|task| task.recipe.is_inference())
                    .count()
                && self.project.project.tasks.iter().all(|task| {
                    self.replicas.contains_key(&task.id) == task.recipe.is_inference()
                }),
            "coordinator replica state does not match the catalog"
        );
        if self.project.uses_elastic_replicas() {
            ensure!(
                self.leases.is_empty() && self.accepted.is_empty(),
                "elastic catalog has standalone task state"
            );
            let mut lease_workers = std::collections::BTreeSet::new();
            for (task_index, task) in self.project.project.tasks.iter().enumerate() {
                let Some(replicas) = self.replicas.get(&task.id) else {
                    continue;
                };
                let mut voters = std::collections::BTreeSet::new();
                for (_, result) in replicas.finalized() {
                    self.authorize(result.evidence.signer)?;
                    ensure!(
                        voters.insert(result.evidence.signer),
                        "duplicate worker vote"
                    );
                }
                replicas.verify_decision()?;
                self.verify_replica_leases(task_index, task, true)?;
                for index in 0..3 {
                    if let Some(lease) = replicas.slot(index).lease {
                        ensure!(
                            !voters.contains(&lease.worker) && lease_workers.insert(lease.worker),
                            "duplicate lease assignment or worker vote"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    fn verify_replica_leases(&self, task_index: usize, task: &Task, elastic: bool) -> Result<()> {
        let replicas = &self.replicas[&task.id];
        for (index, worker) in self.workers(task_index).iter().enumerate() {
            if let Some(lease) = replicas.slot(index).lease {
                self.authorize(lease.worker)?;
                ensure!(
                    replicas.slot(index).accepted.is_none()
                        && replicas.eligible(index)
                        && (elastic || lease.worker == *worker)
                        && lease.attempt > 0
                        && lease.attempt <= self.last_attempt,
                    "invalid replica lease"
                );
            }
        }
        Ok(())
    }

    fn new(project: SignedProject, lease_seconds: NonZeroU32) -> Self {
        let replicas = project
            .project
            .tasks
            .iter()
            .filter(|task| task.recipe.is_inference())
            .map(|task| (task.id, ReplicaSet::default()))
            .collect();
        Self {
            project,
            lease_seconds,
            last_attempt: 0,
            leases: BTreeMap::new(),
            accepted: BTreeMap::new(),
            replicas,
            training_attempts: BTreeMap::new(),
        }
    }

    fn workers(&self, task_index: usize) -> [PublicKey; 3] {
        rotating_workers(&self.project.project.workers, task_index)
    }

    fn assignment(&self, task: &Task, lease: Lease) -> Assignment {
        Assignment {
            project: self.project.signer,
            generation: self.project.project.generation,
            task: task.clone(),
            attempt: lease.attempt,
        }
    }

    fn lease_for(&self, index: usize, task: u64, worker: PublicKey) -> Option<Lease> {
        if let Some(replicas) = self.replicas.get(&task) {
            if self.project.uses_elastic_replicas() {
                replicas.lease_for_worker(worker).map(|(_, lease)| lease)
            } else {
                let slot = ReplicaSet::worker_slot(self.workers(index), worker).ok()?;
                if !replicas.eligible(slot) {
                    return None;
                }
                replicas.slot(slot).lease
            }
        } else {
            self.leases.get(&task).copied()
        }
    }

    fn live_assignment(&self, worker: PublicKey, now: u64) -> Option<Assignment> {
        self.project
            .project
            .tasks
            .iter()
            .enumerate()
            .find_map(|(index, task)| {
                self.lease_for(index, task.id, worker)
                    .filter(|lease| lease.worker == worker && now < lease.expires_at_ms)
                    .map(|lease| self.assignment(task, lease))
            })
    }

    fn authorize(&self, worker: PublicKey) -> Result<()> {
        ensure!(
            self.project.project.workers.contains(&worker),
            "worker {worker} is outside the project allowlist"
        );
        Ok(())
    }

    #[cfg(test)]
    fn claim(
        &mut self,
        worker: PublicKey,
        now: u64,
        expires_at_ms: u64,
    ) -> Result<Option<Assignment>> {
        self.claim_with_training(worker, now, expires_at_ms, false)
    }

    fn claim_with_training(
        &mut self,
        worker: PublicKey,
        now: u64,
        expires_at_ms: u64,
        training_ready: bool,
    ) -> Result<Option<Assignment>> {
        self.authorize(worker)?;
        let elastic = self.project.uses_elastic_replicas();
        if elastic && self.live_assignment(worker, now).is_some() {
            return Ok(None);
        }
        let available = self
            .project
            .project
            .tasks
            .iter()
            .enumerate()
            .find_map(|(index, task)| {
                if let Some(replicas) = self.replicas.get(&task.id) {
                    let slot = if elastic {
                        replicas.available_for(worker, self.workers(index), now)?
                    } else {
                        let slot = ReplicaSet::worker_slot(self.workers(index), worker).ok()?;
                        if !replicas.available(slot, now) {
                            return None;
                        }
                        slot
                    };
                    Some((task, Some(slot)))
                } else {
                    if let Recipe::TrainingV1 {
                        worker: assigned, ..
                    } = task.recipe
                        && (worker != assigned
                            || !training_ready
                            || self
                                .training_attempts
                                .get(&task.id)
                                .is_some_and(|attempts| {
                                    attempts.len() >= crate::training::MAX_ATTEMPTS
                                }))
                    {
                        return None;
                    }
                    let available = !self.accepted.contains_key(&task.id)
                        && self
                            .leases
                            .get(&task.id)
                            .is_none_or(|lease| now >= lease.expires_at_ms);
                    available.then_some((task, None))
                }
            });
        let Some((task, slot)) = available else {
            return Ok(None);
        };
        if elastic {
            for replicas in self.replicas.values_mut() {
                replicas.clear_expired_for_worker(worker, now);
            }
        }
        self.last_attempt = self
            .last_attempt
            .checked_add(1)
            .context("lease ID exhausted")?;
        let lease = Lease {
            worker,
            attempt: self.last_attempt,
            expires_at_ms,
        };
        if let Some(slot) = slot {
            self.replicas.get_mut(&task.id).unwrap().lease(slot, lease);
        } else {
            self.leases.insert(task.id, lease);
            if matches!(task.recipe, Recipe::TrainingV1 { .. }) {
                self.training_attempts
                    .entry(task.id)
                    .or_default()
                    .push(lease.attempt);
            }
        }
        Ok(Some(self.assignment(task, lease)))
    }

    fn lookup_task(&self, lease: LeaseRef) -> Result<(usize, &Task)> {
        ensure!(lease.project == self.project.signer, "project key mismatch");
        ensure!(
            lease.generation == self.project.project.generation,
            "project generation mismatch"
        );
        self.project
            .project
            .tasks
            .iter()
            .enumerate()
            .find(|(_, task)| task.id == lease.task)
            .context("unknown task")
    }

    fn check_lease(
        &self,
        index: usize,
        task: u64,
        worker: PublicKey,
        attempt: u64,
        now: u64,
    ) -> Result<()> {
        let lease = self
            .lease_for(index, task, worker)
            .context("task has no lease")?;
        ensure!(
            lease.worker == worker && lease.attempt == attempt && now < lease.expires_at_ms,
            "operation does not match a live lease"
        );
        Ok(())
    }

    fn submission(&self, signed: &SignedResult, now: u64) -> Result<Submission> {
        signed.verify()?;
        self.authorize(signed.signer)?;
        let result = &signed.result;
        let (index, task) = self.lookup_task(result_ref(signed))?;
        if let Some(replicas) = self.replicas.get(&task.id) {
            ensure!(
                result.output.size <= MAX_OUTCOME_BYTES,
                "outcome exceeds size limit"
            );
            let slot = if self.project.uses_elastic_replicas() {
                if let Some(slot) = replicas.finalized_slot(signed.signer) {
                    ensure!(
                        replicas.slot(slot).accepted.as_ref().unwrap().evidence == *signed,
                        "replica already has a finalized result"
                    );
                    return Ok(Submission::Replay);
                }
                replicas
                    .lease_for_worker(signed.signer)
                    .map(|(slot, _)| slot)
                    .context("task has no lease")?
            } else {
                ReplicaSet::worker_slot(self.workers(index), signed.signer)?
            };
            if let Some(accepted) = &replicas.slot(slot).accepted {
                ensure!(
                    accepted.evidence == *signed,
                    "replica already has a finalized result"
                );
                return Ok(Submission::Replay);
            }
            ensure!(
                replicas.eligible(slot),
                "replica is not eligible for submission"
            );
            self.check_lease(index, task.id, signed.signer, result.attempt, now)?;
            return Ok(Submission::Inference { slot });
        }

        if let Some(accepted) = self.accepted.get(&task.id) {
            ensure!(accepted == signed, "task already has an accepted result");
            return Ok(Submission::Replay);
        }
        self.check_lease(index, task.id, signed.signer, result.attempt, now)?;
        match task.recipe {
            Recipe::TrainingV1 { worker, .. } => {
                ensure!(
                    signed.signer == worker,
                    "result signer differs from training assignment"
                );
                ensure!(
                    result.output.size <= crate::training::MAX_OUTPUT_BYTES,
                    "training output exceeds size limit"
                );
            }
            Recipe::DatasetPreprocessV1 => ensure!(
                result.output.size <= crate::dataset::recipe::MAX_SHARD_BYTES,
                "dataset output exceeds size limit"
            ),
            _ => verify_legacy_output(task, result.output)?,
        }
        Ok(Submission::Legacy)
    }
}

fn verify_legacy_output(task: &Task, output: ArtifactRef) -> Result<()> {
    let expected = match task.recipe {
        Recipe::Blake3 => {
            let bytes = blake3_recipe_output(task);
            ArtifactRef {
                digest: Digest(*blake3::hash(bytes.as_bytes()).as_bytes()),
                size: bytes.len().try_into()?,
            }
        }
        Recipe::Copy => task.input,
        Recipe::Gsm8k(_) | Recipe::ModelBoundEvalV1(_) => {
            bail!("inference task has no replica state")
        }
        Recipe::DatasetPreprocessV1 => bail!("dataset recipe requires verified input"),
        Recipe::TrainingV1 { .. } => bail!("training recipe requires verified input and output"),
    };
    ensure!(output == expected, "result does not match the recipe");
    Ok(())
}

fn validate_lease_duration(project: &SignedProject, lease_seconds: NonZeroU32) -> Result<()> {
    let inference = project
        .project
        .tasks
        .first()
        .is_some_and(|task| task.recipe.is_inference());
    ensure!(
        !inference || lease_seconds == LEASE_SECONDS,
        "inference requires a {LEASE_SECONDS}-second lease"
    );
    if project
        .project
        .tasks
        .iter()
        .any(|task| matches!(task.recipe, Recipe::TrainingV1 { .. }))
    {
        ensure!(
            lease_seconds == crate::training::LEASE_SECONDS,
            "training requires a {}-second lease",
            crate::training::LEASE_SECONDS
        );
    }
    Ok(())
}

fn result_ref(signed: &SignedResult) -> LeaseRef {
    let result = &signed.result;
    LeaseRef {
        project: result.project,
        generation: result.generation,
        task: result.task,
        attempt: result.attempt,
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
    use crate::inference::{Decision, Outcome};
    use hydra_protocol::{
        Project, Sha256, SigningKey, TaskResult,
        inference::{BackendProfile, InferenceRecipe, ShardInput, ShardOutput, StopReason},
    };

    #[cfg(feature = "network")]
    #[test]
    fn promotion_fences_old_leases_and_persists_single_copy_work() -> Result<()> {
        use hydra_protocol::authority::{Authority, SignedAuthority};
        let root = tempfile::tempdir()?;
        let active_path = root.path().join("active");
        let standby_path = root.path().join("standby");
        let cache = Cache::open(active_path.join("artifacts"))?;
        let input = cache.insert(&b"input"[..])?;
        let key = SigningKey::from_bytes(&[11; 32]);
        let worker = SigningKey::from_bytes(&[12; 32]);
        let project = PublicKey::from(&key);
        let active = PublicKey::from(&SigningKey::from_bytes(&[13; 32]));
        let standby = PublicKey::from(&SigningKey::from_bytes(&[14; 32]));
        let catalog = SignedProject::sign(
            Project {
                generation: 1,
                workers: vec![(&worker).into()],
                tasks: vec![Task {
                    id: 1,
                    input,
                    recipe: Recipe::Copy,
                }],
            },
            &key,
        )?;
        Coordinator::initialize(&active_path, project, catalog, NonZeroU32::new(60).unwrap())?;
        let original = Coordinator::open(&active_path, project)?;
        let old = original.claim((&worker).into())?.unwrap();
        let pair = Authority {
            project,
            generation: 1,
            epoch: 1,
            active,
            standby: Some(standby),
        };
        Coordinator::bootstrap_standby(
            &active_path,
            &standby_path,
            project,
            SignedAuthority::sign(pair.clone(), &key)?,
        )?;
        let old_head = Head::load(&standby_path, project)?;
        let late_candidate = Head::new(
            old_head.authority.clone(),
            old_head.revision + 1,
            old_head.state.clone(),
        )?;
        let promotion = SignedAuthority::sign(
            Authority {
                epoch: 2,
                active: standby,
                standby: None,
                ..pair
            },
            &key,
        )?;
        Coordinator::promote_standby(&standby_path, project, promotion.clone())?;
        let former_standby = Coordinator::at(&standby_path, project)?;
        assert!(
            former_standby
                .standby_commit(
                    standby,
                    active,
                    crate::replication::Scope {
                        project,
                        generation: 1,
                        epoch: 1,
                    },
                    old_head.revision,
                    old_head.digest,
                    late_candidate,
                )
                .is_err()
        );
        Coordinator::promote_standby(&standby_path, project, promotion.clone())?;
        let (survivor, _, _) =
            Coordinator::open_for_serving(&standby_path, project, standby, false)?;
        assert_eq!(survivor.current_authority()?, Some(promotion));
        assert!(
            survivor
                .claim_remote((&worker).into(), project, 1, None)
                .is_err()
        );
        assert!(
            survivor
                .claim_remote((&worker).into(), project, 1, Some(1))
                .is_err()
        );
        let next = survivor
            .claim_remote((&worker).into(), project, 1, Some(2))?
            .unwrap();
        assert!(next.attempt > old.attempt);
        let result = SignedResult::sign(
            TaskResult {
                project,
                generation: 1,
                task: 1,
                attempt: next.attempt,
                output: input,
            },
            &worker,
        );
        survivor.submit_remote((&worker).into(), result.clone(), b"input", Some(2))?;
        drop(survivor);
        let (reopened, _, _) =
            Coordinator::open_for_serving(&standby_path, project, standby, false)?;
        reopened.submit_remote((&worker).into(), result, b"input", Some(2))?;
        assert!(
            reopened
                .claim_remote((&worker).into(), project, 1, Some(2))?
                .is_none()
        );
        assert!(
            original
                .claim_remote((&worker).into(), project, 1, None)
                .is_err()
        );
        Ok(())
    }

    fn inference_coordinator(
        path: &Path,
        rows: u32,
    ) -> Result<(Coordinator, [SigningKey; 3], Cache)> {
        let project_key = SigningKey::from_bytes(&[1; 32]);
        let workers = [2, 3, 4].map(|id| SigningKey::from_bytes(&[id; 32]));
        let cache = Cache::open(path.join("artifacts"))?;
        let tasks = (0..rows)
            .map(|row| {
                let bytes = serde_json::to_vec(&ShardInput {
                    row,
                    question: "What is 1 plus 1?".into(),
                })?;
                Ok(Task {
                    id: u64::from(row),
                    input: cache.insert(bytes.as_slice())?,
                    recipe: Recipe::Gsm8k(Box::new(InferenceRecipe::v1())),
                })
            })
            .collect::<Result<_>>()?;
        let project = SignedProject::sign(
            Project {
                generation: 1,
                workers: workers.iter().map(PublicKey::from).collect(),
                tasks,
            },
            &project_key,
        )?;
        let pin = PublicKey::from(&project_key);
        Coordinator::initialize(path, pin, project, LEASE_SECONDS)?;
        Ok((
            Coordinator::open(path, pin)?,
            workers,
            Cache::open(path.join("worker-cache"))?,
        ))
    }

    fn completion(task: &Task, text: &str) -> Outcome {
        Outcome::Completed {
            output: ShardOutput {
                input: task.input,
                backend: BackendProfile::Metal,
                binary_sha256: Sha256([44; 32]),
                stop: StopReason::Eos,
                truncated: false,
                prompt_tokens: 108,
                generated_tokens: 6,
                text: text.into(),
            },
        }
    }

    fn signed_outcome(
        assignment: &Assignment,
        worker: &SigningKey,
        cache: &Cache,
        outcome: Outcome,
    ) -> Result<SignedResult> {
        let bytes = serde_json::to_vec(&outcome)?;
        Ok(SignedResult::sign(
            TaskResult {
                project: assignment.project,
                generation: assignment.generation,
                task: assignment.task.id,
                attempt: assignment.attempt,
                output: cache.insert(bytes.as_slice())?,
            },
            worker,
        ))
    }

    #[test]
    fn elastic_replaces_expired_initial_and_tiebreak_and_replays() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path();
        let project_key = SigningKey::from_bytes(&[1; 32]);
        let workers = [2, 3, 4, 5].map(|id| SigningKey::from_bytes(&[id; 32]));
        let input_cache = Cache::open(path.join("artifacts"))?;
        let input = serde_json::to_vec(&ShardInput {
            row: 0,
            question: "1 + 1?".into(),
        })?;
        let task = Task {
            id: 0,
            input: input_cache.insert(input.as_slice())?,
            recipe: Recipe::Gsm8k(Box::new(InferenceRecipe::v1())),
        };
        let project = SignedProject::sign_elastic(
            Project {
                generation: 1,
                workers: workers.iter().map(PublicKey::from).collect(),
                tasks: vec![task],
            },
            &project_key,
        )?;
        let pin = PublicKey::from(&project_key);
        Coordinator::initialize(path, pin, project, LEASE_SECONDS)?;
        let coordinator = Coordinator::open(path, pin)?;
        let cache = Cache::open(path.join("worker-cache"))?;
        let expired = {
            let _lock = coordinator.lock()?;
            let mut state = coordinator.load()?;
            let assignment = state.claim((&workers[0]).into(), 0, 1)?.unwrap();
            coordinator.save(&state, false)?;
            assignment
        };
        let second = coordinator.claim((&workers[1]).into())?.unwrap();
        let replacement = coordinator.claim((&workers[3]).into())?.unwrap();
        {
            let mut invalid = coordinator.load()?;
            let replicas = invalid.replicas.get_mut(&0).unwrap();
            let lease = replicas.slot(0).lease.unwrap();
            replicas.lease(1, lease);
            assert!(invalid.verify_shape().is_err());
        }
        let stale = signed_outcome(&expired, &workers[0], &cache, Outcome::ExecutionFailed)?;
        assert!(coordinator.submit(stale, &cache).is_err());
        let vote0 = signed_outcome(
            &replacement,
            &workers[3],
            &cache,
            completion(&replacement.task, "FINAL: 2"),
        )?;
        let vote1 = signed_outcome(
            &second,
            &workers[1],
            &cache,
            completion(&second.task, "FINAL: 3"),
        )?;
        coordinator.submit(vote0.clone(), &cache)?;
        assert!(coordinator.claim((&workers[3]).into())?.is_none());
        coordinator.submit(vote1.clone(), &cache)?;
        {
            let state = coordinator.load()?;
            let mut duplicate_vote = state.clone();
            let replicas = duplicate_vote.replicas.get_mut(&0).unwrap();
            let accepted = replicas.slot(0).accepted.clone();
            replicas.slot_mut_for_test(1).accepted = accepted;
            assert!(duplicate_vote.verify_shape().is_err());
            let mut duplicate_live = state.clone();
            duplicate_live.replicas.get_mut(&0).unwrap().lease(
                2,
                Lease {
                    worker: (&workers[3]).into(),
                    attempt: duplicate_live.last_attempt,
                    expires_at_ms: now_ms()? + 60_000,
                },
            );
            assert!(duplicate_live.verify_shape().is_err());
            let mut expired_history = state;
            expired_history.replicas.get_mut(&0).unwrap().lease(
                2,
                Lease {
                    worker: (&workers[3]).into(),
                    attempt: expired_history.last_attempt,
                    expires_at_ms: 0,
                },
            );
            assert!(expired_history.verify_shape().is_err());
        }
        let old_tie = {
            let _lock = coordinator.lock()?;
            let mut state = coordinator.load()?;
            let assignment = state.claim((&workers[2]).into(), 0, 1)?.unwrap();
            coordinator.save(&state, false)?;
            assignment
        };
        let tie = coordinator.claim((&workers[0]).into())?.unwrap();
        let stale_tie = signed_outcome(&old_tie, &workers[2], &cache, Outcome::ExecutionFailed)?;
        assert!(coordinator.submit(stale_tie, &cache).is_err());
        let vote2 = signed_outcome(&tie, &workers[0], &cache, completion(&tie.task, "FINAL: 2"))?;
        coordinator.submit(vote2.clone(), &cache)?;
        let reopened = Coordinator::open(path, pin)?;
        for vote in [vote2, vote0, vote1] {
            reopened.submit(vote, &cache)?;
        }
        assert_eq!(
            reopened
                .observations()?
                .iter()
                .map(|observation| observation
                    .value_for(hydra_protocol::inference::MAX_PROMPT_TOKENS))
                .collect::<Vec<_>>(),
            vec![Some("2".into()), Some("3".into()), Some("2".into())]
        );
        assert_eq!(
            reopened.load()?.replicas[&0].decision(),
            Some(&Decision::Consensus("2".into()))
        );
        Ok(())
    }

    #[test]
    fn elastic_reassignment_clears_expired_lease_across_rows() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (coordinator, workers, _) = inference_coordinator(root.path(), 2)?;
        let mut state = coordinator.load()?;
        state.project = SignedProject::sign_elastic(
            state.project.project.clone(),
            &SigningKey::from_bytes(&[1; 32]),
        )?;
        let first = PublicKey::from(&workers[0]);
        let second = PublicKey::from(&workers[1]);
        let third = PublicKey::from(&workers[2]);
        state.claim(second, 0, 1)?.unwrap();
        let live = state.claim(third, 0, 100)?.unwrap();
        let old = state.claim(first, 0, 1)?.unwrap();
        assert_eq!(old.task.id, 1);
        let retry = state.claim(first, 2, 100)?.unwrap();
        assert_eq!(retry.task.id, 0);
        assert!(state.replicas[&1].lease_for_worker(first).is_none());
        assert!(state.check_lease(1, 1, first, old.attempt, 2).is_err());
        assert!(state.check_lease(0, 0, third, live.attempt, 2).is_ok());
        state.verify_shape()?;
        let mut duplicate = state.clone();
        duplicate.replicas.get_mut(&1).unwrap().lease(
            0,
            Lease {
                worker: first,
                attempt: old.attempt,
                expires_at_ms: 0,
            },
        );
        assert!(duplicate.verify_shape().is_err());
        Ok(())
    }

    #[test]
    fn replica_retry_is_fenced_and_tiebreak_consensus_survives_restart() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (coordinator, [first, second, third], cache) = inference_coordinator(root.path(), 1)?;
        let (first_id, second_id, third_id) = ((&first).into(), (&second).into(), (&third).into());
        let expired = {
            let _lock = coordinator.lock()?;
            let mut state = coordinator.load()?;
            let assignment = state.claim(first_id, 0, 1)?.unwrap();
            coordinator.save(&state, false)?;
            assignment
        };
        assert!(coordinator.claim(third_id)?.is_none());
        let retry = coordinator.claim(first_id)?.unwrap();
        let parallel = coordinator.claim(second_id)?.unwrap();
        assert_ne!(retry.attempt, expired.attempt);
        assert_eq!(retry.task, parallel.task);
        assert_eq!(coordinator.claim(first_id)?, Some(retry.clone()));

        let invalid = signed_outcome(
            &retry,
            &first,
            &cache,
            Outcome::PromptTooLong { prompt_tokens: 1 },
        )?;
        assert!(coordinator.submit(invalid.clone(), &cache).is_err());
        assert!(coordinator.cache.verify(invalid.result.output).is_err());
        let wrong_input = signed_outcome(
            &retry,
            &first,
            &cache,
            completion(
                &Task {
                    input: invalid.result.output,
                    ..retry.task.clone()
                },
                "FINAL: 2",
            ),
        )?;
        assert!(coordinator.submit(wrong_input.clone(), &cache).is_err());
        assert!(coordinator.cache.verify(wrong_input.result.output).is_err());
        let stale = signed_outcome(&expired, &first, &cache, Outcome::ExecutionFailed)?;
        let wrong_worker = signed_outcome(&retry, &third, &cache, Outcome::ExecutionFailed)?;
        assert!(coordinator.submit(stale, &cache).is_err());
        assert!(coordinator.submit(wrong_worker, &cache).is_err());

        let initial_vote = signed_outcome(
            &parallel,
            &second,
            &cache,
            completion(&parallel.task, "FINAL: 2"),
        )?;
        coordinator.submit(initial_vote.clone(), &cache)?;
        assert!(coordinator.claim(third_id)?.is_none());
        let failed = signed_outcome(&retry, &first, &cache, Outcome::ExecutionFailed)?;
        coordinator.submit(failed, &cache)?;
        let tie = coordinator.claim(third_id)?.unwrap();
        let tiebreak = signed_outcome(
            &tie,
            &third,
            &cache,
            completion(&tie.task, "Different reasoning\nFINAL: +02.0"),
        )?;
        coordinator.submit(tiebreak.clone(), &cache)?;
        let reopened = Coordinator::open(root.path(), retry.project)?;
        reopened.submit(tiebreak, &cache)?;
        reopened.submit(initial_vote, &cache)?;
        assert!(reopened.claim(first_id)?.is_none());
        let conflict = signed_outcome(&tie, &third, &cache, Outcome::ExecutionFailed)?;
        assert!(reopened.submit(conflict, &cache).is_err());
        assert_eq!(
            reopened
                .observations()?
                .iter()
                .map(|observation| observation
                    .value_for(hydra_protocol::inference::MAX_PROMPT_TOKENS))
                .collect::<Vec<_>>(),
            vec![None, Some("2".into()), Some("2".into())]
        );
        assert_eq!(
            reopened.load()?.replicas[&retry.task.id].decision(),
            Some(&Decision::Consensus("2".into()))
        );
        Ok(())
    }

    #[test]
    fn rotation_gives_each_worker_two_initial_slots_and_limits_live_claims() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (coordinator, [first, second, third], cache) = inference_coordinator(root.path(), 3)?;
        let keys = [&first, &second, &third];
        let expected_rows = [[0, 2], [0, 1], [1, 2]];
        for (key, rows) in keys.into_iter().zip(expected_rows) {
            let worker = PublicKey::from(key);
            for row in rows {
                let assignment = coordinator.claim(worker)?.unwrap();
                assert_eq!(assignment.task.id, row);
                assert_eq!(coordinator.claim(worker)?, Some(assignment.clone()));
                coordinator.submit(
                    signed_outcome(
                        &assignment,
                        key,
                        &cache,
                        completion(&assignment.task, "FINAL: 2"),
                    )?,
                    &cache,
                )?;
            }
            assert!(coordinator.claim(worker)?.is_none());
        }
        assert_eq!(coordinator.observations()?.len(), 6);
        assert!(
            coordinator
                .load()?
                .replicas
                .values()
                .all(|replicas| { replicas.decision() == Some(&Decision::Consensus("2".into())) })
        );
        Ok(())
    }

    #[test]
    fn identical_invalid_artifacts_are_three_distinct_outcomes_without_consensus() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (coordinator, workers, cache) = inference_coordinator(root.path(), 1)?;
        for worker in &workers {
            let assignment = coordinator.claim(worker.into())?.unwrap();
            let result = signed_outcome(&assignment, worker, &cache, Outcome::ExecutionFailed)?;
            coordinator.submit(result, &cache)?;
        }
        for worker in &workers {
            assert!(coordinator.claim(worker.into())?.is_none());
        }
        assert_eq!(
            coordinator.load()?.replicas[&0].decision(),
            Some(&Decision::Unresolved)
        );
        let observations = coordinator.observations()?;
        assert_eq!(observations.len(), 3);
        assert!(observations.iter().all(|observation| {
            observation
                .value_for(hydra_protocol::inference::MAX_PROMPT_TOKENS)
                .is_none()
        }));
        Ok(())
    }

    #[cfg(feature = "network")]
    #[test]
    fn enrolled_tiebreak_worker_cannot_upload_before_both_initial_outcomes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (coordinator, [first, second, tiebreak], cache) =
            inference_coordinator(root.path(), 1)?;
        let coordinator = Arc::new(coordinator);
        let first_attempt = coordinator.claim((&first).into())?.unwrap();
        let second_attempt = coordinator.claim((&second).into())?.unwrap();
        coordinator.submit(
            signed_outcome(&first_attempt, &first, &cache, Outcome::ExecutionFailed)?,
            &cache,
        )?;

        let worker = PublicKey::from(&tiebreak);
        let bytes = serde_json::to_vec(&completion(&second_attempt.task, "FINAL: 2"))?;
        let signed = signed_outcome(
            &second_attempt,
            &tiebreak,
            &cache,
            completion(&second_attempt.task, "FINAL: 2"),
        )?;
        // Even a prematurely installed lease cannot enable an early tiebreak.
        {
            let _lock = coordinator.lock()?;
            let mut state = coordinator.load()?;
            state
                .replicas
                .get_mut(&second_attempt.task.id)
                .unwrap()
                .lease(
                    2,
                    Lease {
                        worker,
                        attempt: signed.result.attempt,
                        expires_at_ms: now_ms()? + 60_000,
                    },
                );
            coordinator.save(&state, false)?;
        }
        assert!(coordinator.claim(worker)?.is_none());
        assert!(
            coordinator
                .authorize_input(worker, LeaseRef::from(&second_attempt), None)
                .is_err()
        );
        assert!(
            coordinator
                .submit_remote(worker, signed.clone(), &bytes, None)
                .is_err()
        );
        assert!(
            coordinator
                .begin_output_upload(worker, signed.clone(), signed.result.output.size, None)
                .is_err()
        );
        assert_eq!(coordinator.observations()?.len(), 1);
        assert!(coordinator.cache.verify(signed.result.output).is_err());
        Ok(())
    }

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
    #[test]
    fn dataset_rejects_forgery_and_rechecks_on_recovery() -> Result<()> {
        let root = tempfile::tempdir()?;
        let cache = Cache::open(root.path().join("artifacts"))?;
        let input_bytes = format!(
            "{{\"source\":\"{}\",\"split\":\"gsm8k-train\",\"row\":0,\"question\":\"Q\",\"answer\":\"R\\n#### 4\"}}\n",
            "a".repeat(64)
        );
        let input = cache.insert(input_bytes.as_bytes())?;
        let project_key = SigningKey::from_bytes(&[1; 32]);
        let worker = SigningKey::from_bytes(&[2; 32]);
        let pin = (&project_key).into();
        let catalog = SignedProject::sign(
            Project {
                generation: 1,
                workers: vec![(&worker).into()],
                tasks: vec![Task {
                    id: 1,
                    input,
                    recipe: Recipe::DatasetPreprocessV1,
                }],
            },
            &project_key,
        )?;
        Coordinator::initialize(root.path(), pin, catalog, NonZeroU32::new(60).unwrap())?;
        let coordinator = Coordinator::open(root.path(), pin)?;
        let assignment = coordinator.claim((&worker).into())?.unwrap();
        let output_cache = Cache::open(root.path().join("worker-cache"))?;
        let forged = output_cache.insert(&b"forged"[..])?;
        let mut result = TaskResult {
            project: pin,
            generation: 1,
            task: 1,
            attempt: assignment.attempt,
            output: forged,
        };
        assert!(
            coordinator
                .submit(SignedResult::sign(result.clone(), &worker), &output_cache)
                .is_err()
        );
        let expected = crate::dataset::recipe::preprocess(input_bytes.as_bytes())?;
        result.output = output_cache.insert(expected.as_slice())?;
        let signed = SignedResult::sign(result, &worker);
        coordinator.submit(signed.clone(), &output_cache)?;
        drop(coordinator);
        let reopened = Coordinator::open(root.path(), pin)?;
        assert_eq!(reopened.accepted_results()?, vec![signed]);
        let mut state = reopened.load()?;
        state.accepted.get_mut(&1).unwrap().result.output = forged;
        state.accepted.insert(
            1,
            SignedResult::sign(state.accepted[&1].result.clone(), &worker),
        );
        assert!(reopened.verify_snapshot(&state).is_err());
        Ok(())
    }
    #[cfg(feature = "network")]
    #[test]
    fn model_authorization_requires_enrollment_and_current_inference_catalog() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (coordinator, workers, _) = inference_coordinator(root.path(), 1)?;
        let worker = PublicKey::from(&workers[0]);
        let project = coordinator.project()?.signer;
        assert_eq!(
            coordinator.authorize_model(worker, project, 1, None)?,
            InferenceRecipe::v1().model
        );
        assert!(
            coordinator
                .authorize_model(
                    PublicKey::from(&SigningKey::from_bytes(&[42; 32])),
                    project,
                    1,
                    None
                )
                .is_err()
        );
        assert!(
            coordinator
                .authorize_model(worker, project, 2, None)
                .is_err()
        );
        assert!(
            coordinator
                .authorize_model(worker, PublicKey::from(&workers[1]), 1, None)
                .is_err()
        );

        let legacy_root = tempfile::tempdir()?;
        let cache = Cache::open(legacy_root.path().join("artifacts"))?;
        let input = cache.insert(&b"input"[..])?;
        let key = SigningKey::from_bytes(&[11; 32]);
        let project = PublicKey::from(&key);
        let signed = SignedProject::sign(
            Project {
                generation: 1,
                workers: vec![worker],
                tasks: vec![Task {
                    id: 1,
                    input,
                    recipe: Recipe::Copy,
                }],
            },
            &key,
        )?;
        Coordinator::initialize(
            legacy_root.path(),
            project,
            signed,
            NonZeroU32::new(60).unwrap(),
        )?;
        assert!(
            Coordinator::open(legacy_root.path(), project)?
                .authorize_model(worker, project, 1, None)
                .is_err()
        );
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
        assert!(
            coordinator
                .claim_remote(worker_id, project, 8, None)
                .is_err()
        );
        assert!(
            coordinator
                .claim_remote(
                    PublicKey::from(&SigningKey::from_bytes(&[14; 32])),
                    project,
                    7,
                    None
                )
                .is_err()
        );
        let assignment = coordinator
            .claim_remote(worker_id, project, 7, None)?
            .unwrap();
        assert_eq!(
            coordinator.claim_remote(worker_id, project, 7, None)?,
            Some(assignment.clone())
        );
        let lease = hydra_protocol::work::LeaseRef::from(&assignment);
        assert_eq!(coordinator.authorize_input(worker_id, lease, None)?, input);
        let mut opened = Vec::new();
        std::io::Read::read_to_end(&mut coordinator.open_input(input)?, &mut opened)?;
        assert_eq!(&opened[2..6], b"nthe");
        assert!(coordinator.authorize_input(other_id, lease, None).is_err());
        let mut stale = lease;
        stale.attempt += 1;
        assert!(coordinator.authorize_input(worker_id, stale, None).is_err());
        {
            let _lock = coordinator.lock()?;
            let mut state = coordinator.load()?;
            state.leases.get_mut(&lease.task).unwrap().expires_at_ms = 0;
            coordinator.save(&state, false)?;
        }
        let coordinator = Coordinator::open(root.path(), project)?;
        let retry = coordinator
            .claim_remote(other_id, project, 7, None)?
            .unwrap();
        assert!(retry.attempt > assignment.attempt);
        assert!(coordinator.authorize_input(worker_id, lease, None).is_err());
        let retry_lease = hydra_protocol::work::LeaseRef::from(&retry);
        assert_eq!(
            coordinator.authorize_input(other_id, retry_lease, None)?,
            input
        );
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
                .submit_remote(worker_id, stale_result, &stale_bytes, None)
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
                    &bytes,
                    None
                )
                .is_err()
        );
        assert!(
            coordinator
                .submit_remote(worker_id, result.clone(), b"wrong", None)
                .is_err()
        );
        coordinator.submit_remote(worker_id, result.clone(), &bytes, None)?;
        assert!(coordinator.authorize_input(worker_id, lease, None).is_err());
        assert!(
            coordinator
                .submit_remote(worker_id, result.clone(), b"wrong", None)
                .is_err()
        );
        Coordinator::open(root.path(), project)?.submit_remote(worker_id, result, &bytes, None)?;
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
        let assignment = coordinator
            .claim_remote(worker_id, project, 1, None)?
            .unwrap();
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
        let error =
            match coordinator.begin_output_upload(worker_id, too_large, input.size + 1, None) {
                Ok(_) => panic!("over-limit upload was accepted"),
                Err(error) => error,
            };
        assert!(error.to_string().contains("exceeds coordinator limit"));
        let uploads = (0..4)
            .map(|_| coordinator.begin_output_upload(worker_id, result.clone(), input.size, None))
            .collect::<Result<Vec<_>>>()?;
        assert!(
            coordinator
                .begin_output_upload(worker_id, result.clone(), input.size, None)
                .is_err()
        );
        drop(uploads);
        drop(coordinator.begin_output_upload(worker_id, result.clone(), input.size, None)?);
        let mut short =
            coordinator.begin_output_upload(worker_id, result.clone(), input.size, None)?;
        short.write_chunk(b"short")?;
        assert!(Box::new(short).finish().is_err());
        assert!(
            coordinator
                .begin_output_upload(project, result.clone(), input.size, None)
                .is_err()
        );
        assert!(
            coordinator
                .begin_output_upload(worker_id, result.clone(), input.size + 1, None)
                .is_err()
        );
        let mut corrupt =
            coordinator.begin_output_upload(worker_id, result.clone(), input.size, None)?;
        corrupt.write_chunk(&vec![0; input.size as usize])?;
        assert!(Box::new(corrupt).finish().is_err());
        let mut stale =
            coordinator.begin_output_upload(worker_id, result.clone(), input.size, None)?;
        stale.write_chunk(b"bulk synthetic input")?;
        {
            let _lock = coordinator.lock()?;
            let mut state = coordinator.load()?;
            state.leases.get_mut(&1).unwrap().expires_at_ms = 0;
            coordinator.save(&state, false)?;
        }
        assert!(Box::new(stale).finish().is_err());
        let assignment = coordinator
            .claim_remote(worker_id, project, 1, None)?
            .unwrap();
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
        let mut upload =
            coordinator.begin_output_upload(worker_id, result.clone(), input.size, None)?;
        upload.write_chunk(b"bulk synthetic input")?;
        Box::new(upload).finish()?;
        let mut replay =
            coordinator.begin_output_upload(worker_id, result.clone(), input.size, None)?;
        replay.write_chunk(&vec![0; input.size as usize])?;
        assert!(Box::new(replay).finish().is_err());
        let mut replay = coordinator.begin_output_upload(worker_id, result, input.size, None)?;
        replay.write_chunk(b"bulk synthetic input")?;
        Box::new(replay).finish()?;
        Ok(())
    }
}

#[cfg(test)]
mod training_tests;
