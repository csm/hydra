use anyhow::{Context, Result};
use hydra_artifacts::Cache;
use hydra_protocol::{Recipe, SignedResult, SigningKey, TaskResult, work::Assignment};

use crate::coordinator::{Coordinator, blake3_recipe_output};

pub(crate) fn run_once(
    coordinator: &Coordinator,
    cache: &Cache,
    key: &SigningKey,
) -> Result<Option<SignedResult>> {
    let Some(assignment) = coordinator.claim(key.into())? else {
        return Ok(None);
    };
    coordinator
        .fetch_input(assignment.task.input, cache)
        .with_context(|| format!("fetch input for task {}", assignment.task.id))?;

    let result = execute(&assignment, cache, key)?;
    coordinator
        .submit(result.clone(), cache)
        .with_context(|| format!("submit result for task {}", assignment.task.id))?;
    Ok(Some(result))
}

/// Execute after the caller has verified the input in the worker cache.
pub(crate) fn execute(
    assignment: &Assignment,
    cache: &Cache,
    key: &SigningKey,
) -> Result<SignedResult> {
    let output = match assignment.task.recipe {
        Recipe::Blake3 => cache.insert(blake3_recipe_output(&assignment.task).as_bytes())?,
        Recipe::Copy => assignment.task.input,
    };
    Ok(SignedResult::sign(
        TaskResult {
            project: assignment.project,
            generation: assignment.generation,
            task: assignment.task.id,
            attempt: assignment.attempt,
            output,
        },
        key,
    ))
}
