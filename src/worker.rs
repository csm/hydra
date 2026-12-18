use std::path::Path;

use anyhow::{Context, Result, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::{
    PublicKey, Recipe, SignedProject, SignedResult, SigningKey, TaskResult,
    training::CudaCapability, work::Assignment,
};

use crate::coordinator::{Coordinator, blake3_recipe_output};
use crate::inference::{
    MAX_SHARD_INPUT_BYTES, decode_shard,
    executor::{Executor, ExecutorOptions, PreparedExecutor},
};

pub(crate) struct Worker {
    pub cache: Cache,
    pub key: SigningKey,
    executor: Option<Executor>,
    training: Option<crate::training::Executor>,
}

pub(crate) struct PreparedWorker {
    pub cache: Cache,
    key: SigningKey,
    executor: Option<PreparedExecutor>,
    training: Option<crate::training::Executor>,
}

impl Worker {
    pub(crate) fn prepare(
        cache_root: &Path,
        key: SigningKey,
        catalog: &SignedProject,
        options: ExecutorOptions,
        training: crate::training::ExecutorOptions,
    ) -> Result<Self> {
        Self::prepare_local(cache_root, key, catalog, options, training)?.finish()
    }

    pub(crate) fn prepare_local(
        cache_root: &Path,
        key: SigningKey,
        catalog: &SignedProject,
        options: ExecutorOptions,
        training: crate::training::ExecutorOptions,
    ) -> Result<PreparedWorker> {
        let cache = Cache::open(cache_root)?;
        let model = catalog
            .project
            .tasks
            .iter()
            .find_map(|task| task.recipe.inference_model());
        let executor = model
            .map(|model| options.prepare_local(cache_root, model))
            .transpose()?;
        let id = PublicKey::from(&key);
        let training = if catalog.project.tasks.iter().any(|task| {
            task.recipe
                .training_assignment()
                .is_some_and(|(worker, _)| worker == id)
        }) {
            Some(training.prepare(cache_root)?)
        } else {
            None
        };
        Ok(PreparedWorker {
            cache,
            key,
            executor,
            training,
        })
    }

    pub(crate) fn verify_before_claim(&self) -> Result<()> {
        if let Some(executor) = &self.executor {
            executor.verify_assets()?;
        }
        Ok(())
    }

    pub(crate) fn cuda_capability(&self) -> Option<CudaCapability> {
        self.training
            .as_ref()
            .map(crate::training::Executor::capability)
    }

    /// Execute after the caller has verified the input in the worker cache.
    pub(crate) fn execute(&self, assignment: &Assignment) -> Result<SignedResult> {
        let task = &assignment.task;
        let output = match &task.recipe {
            Recipe::Blake3 => self.cache.insert(blake3_recipe_output(task).as_bytes())?,
            Recipe::Copy => task.input,
            Recipe::TrainingV1 { worker, .. } => {
                ensure!(
                    *worker == PublicKey::from(&self.key),
                    "task is assigned to another worker"
                );
                self.training
                    .as_ref()
                    .context("training runner was not prepared")?
                    .execute(&self.cache, assignment)?
            }
            Recipe::DatasetPreprocessV1 => {
                ensure!(
                    task.input.size <= crate::dataset::recipe::MAX_SHARD_BYTES,
                    "dataset input exceeds size limit"
                );
                let mut bytes = Vec::new();
                self.cache.copy_verified(task.input, &mut bytes)?;
                let output = crate::dataset::recipe::preprocess(&bytes)?;
                self.cache.insert(output.as_slice())?
            }
            Recipe::Gsm8k(_) | Recipe::ModelBoundEvalV1(_) => {
                ensure!(
                    task.input.size <= MAX_SHARD_INPUT_BYTES,
                    "inference input exceeds size limit"
                );
                let executor = self
                    .executor
                    .as_ref()
                    .context("inference executor was not prepared")?;
                let mut bytes = Vec::with_capacity(usize::try_from(task.input.size)?);
                self.cache.copy_verified(task.input, &mut bytes)?;
                let shard = decode_shard(task, &bytes)?;
                let outcome = executor.execute(&task.recipe, task.input, &shard)?;
                self.cache
                    .insert(serde_json::to_vec(&outcome)?.as_slice())?
            }
        };
        Ok(SignedResult::sign(
            TaskResult {
                project: assignment.project,
                generation: assignment.generation,
                task: task.id,
                attempt: assignment.attempt,
                output,
            },
            &self.key,
        ))
    }
}

impl PreparedWorker {
    pub(crate) fn finish(self) -> Result<Worker> {
        let executor = self
            .executor
            .map(|executor| executor.finish(&self.cache))
            .transpose()?;
        Ok(Worker {
            cache: self.cache,
            key: self.key,
            executor,
            training: self.training,
        })
    }
}

pub(crate) fn run_once(coordinator: &Coordinator, worker: &Worker) -> Result<Option<SignedResult>> {
    worker.verify_before_claim()?;
    let Some(assignment) =
        coordinator.claim_with_capability((&worker.key).into(), worker.cuda_capability())?
    else {
        return Ok(None);
    };
    coordinator
        .fetch_input(assignment.task.input, &worker.cache)
        .with_context(|| format!("fetch input for task {}", assignment.task.id))?;

    let result = worker.execute(&assignment)?;
    coordinator
        .submit(result.clone(), &worker.cache)
        .with_context(|| format!("submit result for task {}", assignment.task.id))?;
    Ok(Some(result))
}
