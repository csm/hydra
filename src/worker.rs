use std::path::Path;

use anyhow::{Context, Result, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::{
    Recipe, SignedProject, SignedResult, SigningKey, TaskResult, work::Assignment,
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
}

pub(crate) struct PreparedWorker {
    pub cache: Cache,
    key: SigningKey,
    executor: Option<PreparedExecutor>,
}

impl Worker {
    pub(crate) fn prepare(
        cache_root: &Path,
        key: SigningKey,
        catalog: &SignedProject,
        options: ExecutorOptions,
    ) -> Result<Self> {
        Self::prepare_local(cache_root, key, catalog, options)?.finish()
    }

    pub(crate) fn prepare_local(
        cache_root: &Path,
        key: SigningKey,
        catalog: &SignedProject,
        options: ExecutorOptions,
    ) -> Result<PreparedWorker> {
        let cache = Cache::open(cache_root)?;
        let executor = if catalog
            .project
            .tasks
            .iter()
            .any(|task| task.recipe.is_inference())
        {
            Some(options.prepare_local(cache_root)?)
        } else {
            None
        };
        Ok(PreparedWorker {
            cache,
            key,
            executor,
        })
    }

    pub(crate) fn verify_before_claim(&self) -> Result<()> {
        if let Some(executor) = &self.executor {
            executor.verify_assets()?;
        }
        Ok(())
    }

    /// Execute after the caller has verified the input in the worker cache.
    pub(crate) fn execute(&self, assignment: &Assignment) -> Result<SignedResult> {
        let task = &assignment.task;
        let output = match &task.recipe {
            Recipe::Blake3 => self.cache.insert(blake3_recipe_output(task).as_bytes())?,
            Recipe::Copy => task.input,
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
            Recipe::Gsm8k(recipe) => {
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
                let outcome = executor.execute(recipe, task.input, &shard)?;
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
        })
    }
}

pub(crate) fn run_once(coordinator: &Coordinator, worker: &Worker) -> Result<Option<SignedResult>> {
    worker.verify_before_claim()?;
    let Some(assignment) = coordinator.claim((&worker.key).into())? else {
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
