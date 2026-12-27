//! Locally observed reference evidence. Unlike coordinator results this is unsigned.
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::{ArtifactRef, PublicKey, SignedProject, Task};
use serde::{Deserialize, Serialize};

use super::{Kind, PairedRow, Verified};
use crate::inference::evaluation::{self, develop::DevEvidence};
use crate::inference::{Outcome, executor::ExecutorOptions};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    version: u16,
    run: ArtifactRef,
    observations: Vec<Entry>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    model: u8,
    row: u32,
    input: ArtifactRef,
    outcome: Outcome,
}
#[derive(Serialize)]
pub(in crate::inference::evaluation) struct ReferenceSummary {
    evidence: &'static str,
    evidence_ref: ArtifactRef,
    profile: ProfilePins,
    rows: usize,
    parent_correct: usize,
    candidate_correct: usize,
    parent_valid: usize,
    candidate_valid: usize,
    parent_elapsed_ms: u64,
    candidate_elapsed_ms: u64,
    comparisons: Vec<Comparison>,
}
#[derive(Serialize)]
struct ProfilePins {
    backend: hydra_protocol::inference::BackendProfile,
    binary_sha256: hydra_protocol::Sha256,
    binary_size: u64,
    threads: u32,
    gpu_layers: u32,
}
#[derive(Serialize)]
struct WorkerComparison {
    worker: PublicKey,
    profile: ProfilePins,
    valid: bool,
    matches_reference: bool,
    status: &'static str,
}
#[derive(Serialize)]
struct Comparison {
    row: u32,
    model: u8,
    reference_valid: bool,
    reference_correct: bool,
    distributed: Vec<WorkerComparison>,
}

fn tasks(stage: &Path, verified: &Verified) -> Result<[Vec<Task>; 2]> {
    let cache = Cache::open(stage.join("artifacts"))?;
    let count = verified.protocol.selection.reference_rows as usize;
    ensure!(
        count == 12 && verified.rows.len() >= count,
        "invalid reference subset size"
    );
    let mut result = [Vec::new(), Vec::new()];
    for (model, model_tasks) in result.iter_mut().enumerate() {
        // The first catalog contains the first 32 rows in signed selection order.
        let index = model * (verified.protocol.selection.test_rows as usize / 32);
        let bytes = super::artifact(&cache, verified.catalogs[index], 1024 * 1024)?;
        let catalog: SignedProject = serde_json::from_slice(&bytes)?;
        for (&row, task) in verified.rows.iter().take(count).zip(&catalog.project.tasks) {
            ensure!(
                task.id == u64::from(row),
                "reference task order differs from signed run"
            );
            model_tasks.push(task.clone());
        }
        ensure!(model_tasks.len() == count, "missing reference tasks");
    }
    Ok(result)
}

pub(in crate::inference::evaluation) fn run(
    stage: PathBuf,
    project: PublicKey,
    manifest: PathBuf,
    private_cache: PathBuf,
    coordinators: Vec<PathBuf>,
    development: &DevEvidence,
    options: ExecutorOptions,
) -> Result<()> {
    let verified = super::verify_run(
        Kind::Test,
        &stage,
        project,
        &manifest,
        &private_cache,
        &coordinators,
        Some(development),
    )?;
    let tasks = tasks(&stage, &verified)?;
    let source_cache = Cache::open(stage.join("artifacts"))?;
    let scratch = tempfile::tempdir()?;
    let cache = Cache::open(scratch.path())?;
    let mut observations = Vec::new();
    for (model, (pin, model_tasks)) in verified.models.iter().zip(&tasks).enumerate() {
        let source = source_cache.open_pinned(pin.artifact, pin.sha256)?;
        ensure!(
            cache.insert(source)? == pin.artifact,
            "reference model copy mismatch"
        );
        let prepared = options
            .clone()
            .prepare_local(scratch.path(), (pin.artifact, pin.sha256))?;
        ensure!(
            verified.profiles.iter().any(|p| prepared.matches_profile(
                p.backend,
                p.runner_sha256,
                p.runner_size,
                p.threads,
                p.gpu_layers
            )),
            "reference runner profile is not approved"
        );
        let executor = prepared.finish(&cache)?;
        for task in model_tasks {
            let bytes = super::artifact(
                &source_cache,
                task.input,
                crate::inference::MAX_SHARD_INPUT_BYTES,
            )?;
            let shard = crate::inference::decode_shard(task, &bytes)?;
            let outcome = executor.execute(&task.recipe, task.input, &shard)?;
            observations.push(Entry {
                model: model as u8,
                row: task.id.try_into()?,
                input: task.input,
                outcome,
            });
        }
    }
    let evidence = Evidence {
        version: 1,
        run: verified.run,
        observations,
    };
    validate(&evidence, &verified, &tasks, &stage)?;
    crate::print_json(&evidence)
}

fn validate_task(entry: &Entry, model: usize, row: u64, input: ArtifactRef) -> Result<()> {
    ensure!(
        entry.model as usize == model && u64::from(entry.row) == row && entry.input == input,
        "reference evidence task order mismatch"
    );
    Ok(())
}

fn validate(
    evidence: &Evidence,
    verified: &Verified,
    tasks: &[Vec<Task>; 2],
    stage: &Path,
) -> Result<()> {
    let cache = Cache::open(stage.join("artifacts"))?;
    let binding: evaluation::Binding =
        serde_json::from_slice(&super::artifact(&cache, verified.run, 1024 * 1024)?)?;
    let preflight: evaluation::Preflight =
        serde_json::from_slice(&super::artifact(&cache, binding.preflight, 1024 * 1024)?)?;
    let count = verified.protocol.selection.reference_rows as usize;
    ensure!(
        evidence.version == 1
            && evidence.run == verified.run
            && evidence.observations.len() == count * 2,
        "reference evidence run or count mismatch"
    );
    let mut selected_profile = None;
    for (index, entry) in evidence.observations.iter().enumerate() {
        let model = index / count;
        let task = &tasks[model][index % count];
        validate_task(entry, model, task.id, task.input)?;
        entry.outcome.verify_task(task)?;
        let (execution, outcome) = match &entry.outcome {
            Outcome::Evaluated { execution, outcome } => (execution, outcome.as_ref()),
            _ => anyhow::bail!("reference execution binding missing"),
        };
        verified
            .profiles
            .iter()
            .find(|p| {
                p.backend == execution.backend
                    && p.runner_sha256 == execution.binary_sha256
                    && p.runner_size == execution.binary_size
                    && p.threads == execution.threads
                    && p.gpu_layers == execution.gpu_layers
            })
            .context("reference profile is not approved by signed run")?;
        let signature = (
            execution.backend,
            execution.binary_sha256,
            execution.binary_size,
            execution.threads,
            execution.gpu_layers,
        );
        if let Some(previous) = selected_profile {
            ensure!(previous == signature, "reference profiles differ");
        } else {
            selected_profile = Some(signature);
        }
        match outcome {
            Outcome::Completed { output } => {
                output.validate_with_prompt_limit(verified.protocol.limits.prompt_tokens)?;
                let row = preflight
                    .rows
                    .iter()
                    .find(|r| r.row == u64::from(entry.row))
                    .context("reference preflight row missing")?;
                let expected = if model == 0 {
                    row.parent.token_count
                } else {
                    row.candidate.token_count
                };
                ensure!(
                    output.prompt_tokens == expected,
                    "reference prompt count differs from preflight"
                );
            }
            Outcome::ExecutionFailed => (),
            _ => anyhow::bail!("invalid reference outcome"),
        }
    }
    Ok(())
}

pub(super) fn summarize(
    path: &Path,
    stage: &Path,
    verified: &Verified,
    rows: &[PairedRow],
) -> Result<ReferenceSummary> {
    let bytes = evaluation::bounded(path, 16 * 1024 * 1024)?;
    let evidence: Evidence = serde_json::from_slice(&bytes)?;
    let tasks = tasks(stage, verified)?;
    validate(&evidence, verified, &tasks, stage)?;
    let count = verified.protocol.selection.reference_rows as usize;
    ensure!(
        rows.len() >= count
            && rows
                .iter()
                .take(count)
                .map(|r| r.row)
                .eq(verified.rows.iter().take(count).copied()),
        "report rows differ from reference selection"
    );
    let execution = match &evidence.observations[0].outcome {
        Outcome::Evaluated { execution, .. } => execution,
        _ => unreachable!(),
    };
    let mut summary = ReferenceSummary {
        evidence: "unsigned_local_observations",
        evidence_ref: evaluation::ref_bytes(&bytes),
        profile: ProfilePins {
            backend: execution.backend,
            binary_sha256: execution.binary_sha256,
            binary_size: execution.binary_size,
            threads: execution.threads,
            gpu_layers: execution.gpu_layers,
        },
        rows: count,
        parent_correct: 0,
        candidate_correct: 0,
        parent_valid: 0,
        candidate_valid: 0,
        parent_elapsed_ms: 0,
        candidate_elapsed_ms: 0,
        comparisons: Vec::new(),
    };
    for (index, entry) in evidence.observations.iter().enumerate() {
        let row = &rows[index % count];
        let value = entry.outcome.vote(verified.protocol.limits.prompt_tokens).1;
        let correct = value.as_deref() == Some(row.reference.as_str());
        let elapsed = match &entry.outcome {
            Outcome::Evaluated { execution, .. } => execution.elapsed_ms,
            _ => unreachable!(),
        };
        let distributed = if entry.model == 0 {
            &row.parent
        } else {
            &row.candidate
        };
        let distributed = distributed
            .observations
            .iter()
            .map(|e| -> Result<WorkerComparison> {
                let p = verified
                    .profiles
                    .iter()
                    .find(|p| p.worker == e.observation.worker)
                    .context("distributed profile missing")?;
                let vote = e
                    .observation
                    .value_for(verified.protocol.limits.prompt_tokens);
                let (_, outcome) = e
                    .observation
                    .model_bound()
                    .context("distributed execution missing")?;
                let status = match outcome {
                    Outcome::ExecutionFailed => "execution_failed",
                    Outcome::PromptTooLong { .. } => "prompt_too_long",
                    Outcome::Completed { .. } if vote.is_some() => "valid",
                    Outcome::Completed { .. } => "invalid_completion",
                    Outcome::Evaluated { .. } => anyhow::bail!("nested outcome"),
                };
                Ok(WorkerComparison {
                    worker: p.worker,
                    profile: ProfilePins {
                        backend: p.backend,
                        binary_sha256: p.runner_sha256,
                        binary_size: p.runner_size,
                        threads: p.threads,
                        gpu_layers: p.gpu_layers,
                    },
                    valid: vote.is_some(),
                    matches_reference: value.is_some() && vote == value,
                    status,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        summary.comparisons.push(Comparison {
            row: entry.row,
            model: entry.model,
            reference_valid: value.is_some(),
            reference_correct: correct,
            distributed,
        });
        if entry.model == 0 {
            summary.parent_correct += usize::from(correct);
            summary.parent_valid += usize::from(value.is_some());
            summary.parent_elapsed_ms = summary
                .parent_elapsed_ms
                .checked_add(elapsed)
                .context("reference time overflow")?;
        } else {
            summary.candidate_correct += usize::from(correct);
            summary.candidate_valid += usize::from(value.is_some());
            summary.candidate_elapsed_ms = summary
                .candidate_elapsed_ms
                .checked_add(elapsed)
                .context("reference time overflow")?;
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::EvaluationExecution;
    use hydra_protocol::{
        Digest, Recipe, Sha256,
        inference::{BackendProfile, EvaluationRecipe, EvaluationSource, ShardOutput, StopReason},
    };

    #[test]
    fn rejects_reordered_or_misbound_tasks() {
        let input = ArtifactRef {
            digest: Digest([1; 32]),
            size: 1,
        };
        let other = ArtifactRef {
            digest: Digest([2; 32]),
            size: 1,
        };
        let entry = Entry {
            model: 0,
            row: 7,
            input,
            outcome: Outcome::ExecutionFailed,
        };
        assert!(validate_task(&entry, 0, 7, input).is_ok());
        assert!(validate_task(&entry, 1, 7, input).is_err());
        assert!(validate_task(&entry, 0, 8, input).is_err());
        assert!(validate_task(&entry, 0, 7, other).is_err());

        let runner = Sha256([3; 32]);
        let task = Task {
            id: 7,
            input,
            recipe: Recipe::ModelBoundEvalV1(Box::new(EvaluationRecipe {
                model: other,
                model_sha256: Sha256([4; 32]),
                run: input,
                source: EvaluationSource::Gsm1kTest,
            })),
        };
        let outcome = |run, model, completion_runner| Outcome::Evaluated {
            execution: EvaluationExecution {
                model,
                run,
                backend: BackendProfile::Metal,
                binary_sha256: runner,
                binary_size: 1,
                threads: 2,
                gpu_layers: 99,
                elapsed_ms: 10,
            },
            outcome: Box::new(Outcome::Completed {
                output: ShardOutput {
                    input,
                    backend: BackendProfile::Metal,
                    binary_sha256: completion_runner,
                    stop: StopReason::Eos,
                    truncated: false,
                    prompt_tokens: 100,
                    generated_tokens: 10,
                    text: "FINAL: 1".into(),
                },
            }),
        };
        assert!(outcome(input, other, runner).verify_task(&task).is_ok());
        assert!(outcome(other, other, runner).verify_task(&task).is_err());
        assert!(outcome(input, input, runner).verify_task(&task).is_err());
        assert!(
            outcome(input, other, Sha256([5; 32]))
                .verify_task(&task)
                .is_err()
        );
    }
}
