use anyhow::{Context, Result};
use hydra_artifacts::Cache;
use hydra_protocol::{SignedResult, SigningKey, TaskResult};

use crate::coordinator::{Coordinator, recipe_output};

pub(crate) fn run_once(
    coordinator: &Coordinator,
    cache: &Cache,
    key: &SigningKey,
) -> Result<Option<SignedResult>> {
    let Some(assignment) = coordinator.claim(key.into())? else {
        return Ok(None);
    };
    let task = assignment.task;
    coordinator
        .fetch_input(task.input, cache)
        .with_context(|| format!("fetch input for task {}", task.id))?;

    // Fetching verified the input's hash before it was used by the recipe.
    let output = cache.insert(recipe_output(&task).as_bytes())?;
    let result = SignedResult::sign(
        TaskResult {
            project: assignment.project,
            generation: assignment.generation,
            task: task.id,
            attempt: assignment.attempt,
            output,
        },
        key,
    );
    coordinator
        .submit(result.clone(), cache)
        .with_context(|| format!("submit result for task {}", task.id))?;
    Ok(Some(result))
}
