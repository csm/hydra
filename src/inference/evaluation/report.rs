//! Deterministic paired evaluation report. Evidence is verified before scoring.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use hydra_protocol::{ArtifactRef, PublicKey, SignedResult};
use serde::Serialize;

use crate::inference::{Decision, Observation, Outcome, decide};

const BOOTSTRAPS: usize = 10_000;
const BOOTSTRAP_SEED: u64 = 42;

#[derive(Serialize)]
pub(super) struct PairedReport {
    pub version: u16,
    pub run: ArtifactRef,
    pub catalogs: Vec<ArtifactRef>,
    pub assigned_rows: usize,
    pub parent_correct: usize,
    pub candidate_correct: usize,
    pub parent_consensus: usize,
    pub candidate_consensus: usize,
    pub paired_consensus: usize,
    pub parent_terminal_failures: usize,
    pub candidate_terminal_failures: usize,
    pub parent_unresolved: usize,
    pub candidate_unresolved: usize,
    pub profile_metrics: BTreeMap<String, ProfileMetrics>,
    pub unavailable_metrics: Vec<&'static str>,
    pub report_complete: bool,
    pub statistical_improvement_criterion_met: bool,
    pub bootstrap: Bootstrap,
    pub measured_improvement: bool,
    pub rows: Vec<PairedRow>,
}

#[derive(Serialize)]
pub(super) struct ProfileMetrics {
    pub backend: hydra_protocol::inference::BackendProfile,
    pub binary_sha256: hydra_protocol::Sha256,
    pub binary_size: u64,
    pub threads: u32,
    pub gpu_layers: u32,
    pub observations: u64,
    pub valid_votes: u64,
    pub execution_failures: u64,
    pub elapsed_ms: u64,
}

#[derive(Serialize)]
pub(super) struct Bootstrap {
    pub seed: u64,
    pub samples: usize,
    pub lower_numerator: i64,
    pub upper_numerator: i64,
    pub denominator: usize,
    pub method: &'static str,
}

#[derive(Serialize)]
pub(super) struct PairedRow {
    pub row: u32,
    pub reference: String,
    pub parent: ModelRow,
    pub candidate: ModelRow,
    pub same_initial_workers: bool,
    pub same_initial_profiles: bool,
}

#[derive(Serialize)]
pub(super) struct ModelRow {
    pub answer: Option<String>,
    pub correct: bool,
    pub consensus: bool,
    pub status: &'static str,
    pub observations: Vec<Evidence>,
}

#[derive(Serialize)]
pub(super) struct Evidence {
    pub signed: SignedResult,
    pub observation: Observation,
}

fn finish_row(reference: &str, evidence: Vec<Evidence>, prompt_limit: u32) -> Result<ModelRow> {
    let mut workers = BTreeSet::new();
    for entry in &evidence {
        ensure!(
            entry.signed.signer == entry.observation.worker,
            "result signer differs from observation worker"
        );
        ensure!(
            workers.insert(entry.observation.worker),
            "duplicate worker on a row"
        );
    }
    let values: Vec<_> = evidence
        .iter()
        .map(|entry| entry.observation.value_for(prompt_limit))
        .collect();
    let refs: Vec<_> = values.iter().map(Option::as_deref).collect();
    let answer = match decide(&refs)? {
        Decision::Consensus(value) => Some(value),
        Decision::Unresolved => None,
        Decision::AwaitingInitialReplicas | Decision::NeedsTiebreak => {
            anyhow::bail!("row has incomplete replica decision")
        }
    };
    let status = if answer.is_some() {
        "consensus"
    } else if evidence.iter().all(|entry| {
        matches!(
            entry
                .observation
                .model_bound()
                .map(|(_, outcome)| outcome)
                .unwrap_or(&entry.observation.outcome),
            Outcome::ExecutionFailed | Outcome::PromptTooLong { .. }
        )
    }) {
        "terminal_failure"
    } else {
        "unresolved"
    };
    Ok(ModelRow {
        status,
        correct: answer.as_deref() == Some(reference),
        consensus: answer.is_some(),
        answer,
        observations: evidence,
    })
}

// Each draw is a uniformly distributed index generated from a domain-separated
// BLAKE3 stream. Rejection sampling avoids modulo bias and makes the interval
// independent of a platform RNG implementation.
fn bootstrap(rows: &[PairedRow]) -> Bootstrap {
    let n = rows.len();
    assert!(n > 0);
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"hydra/phase4/paired-bootstrap/v1\0");
    hasher.update(&BOOTSTRAP_SEED.to_be_bytes());
    let mut stream = hasher.finalize_xof();
    let threshold = (n as u64).wrapping_neg() % n as u64;
    let mut samples = Vec::with_capacity(BOOTSTRAPS);
    for _ in 0..BOOTSTRAPS {
        let mut difference = 0i64;
        for _ in 0..n {
            let index = loop {
                let mut bytes = [0u8; 8];
                stream.fill(&mut bytes);
                let draw = u64::from_be_bytes(bytes);
                if draw >= threshold {
                    break (draw % n as u64) as usize;
                }
            };
            difference +=
                i64::from(rows[index].candidate.correct) - i64::from(rows[index].parent.correct);
        }
        samples.push(difference);
    }
    samples.sort_unstable();
    Bootstrap {
        seed: BOOTSTRAP_SEED,
        samples: BOOTSTRAPS,
        lower_numerator: samples[249],
        upper_numerator: samples[9749],
        denominator: n,
        method: "paired percentile, BLAKE3 XOF rejection sampling",
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    run: ArtifactRef,
    catalogs: Vec<InventoryEntry>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct InventoryEntry {
    model: String,
    generation: u64,
    rows: Vec<u64>,
    catalog: ArtifactRef,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    artifact: ArtifactRef,
    sha256: hydra_protocol::Sha256,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    version: u32,
    dataset: ArtifactRef,
    parent: Model,
    candidate: Model,
    preflight: ArtifactRef,
    grant: ArtifactRef,
    profiles: ArtifactRef,
    first_generation: u64,
    workers: Vec<PublicKey>,
    rows: Vec<u64>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    worker: PublicKey,
    backend: hydra_protocol::inference::BackendProfile,
    runner_sha256: hydra_protocol::Sha256,
    runner_size: u64,
    threads: u32,
    gpu_layers: u32,
}

fn artifact(cache: &hydra_artifacts::Cache, reference: ArtifactRef, limit: u64) -> Result<Vec<u8>> {
    ensure!(
        reference.size > 0 && reference.size <= limit,
        "artifact outside report bounds"
    );
    let mut data = Vec::new();
    cache.copy_verified(reference, &mut data)?;
    Ok(data)
}

pub(super) fn run(
    stage: PathBuf,
    project: PublicKey,
    manifest: PathBuf,
    private_cache: PathBuf,
    coordinators: Vec<PathBuf>,
) -> Result<()> {
    crate::print_json(&build(
        stage,
        project,
        manifest,
        private_cache,
        coordinators,
    )?)
}

fn build(
    stage: PathBuf,
    project: PublicKey,
    manifest: PathBuf,
    private_cache: PathBuf,
    coordinators: Vec<PathBuf>,
) -> Result<PairedReport> {
    use crate::Coordinator;
    use hydra_protocol::inference::{EVALUATION_MAX_PROMPT_TOKENS, EvaluationSource};
    use hydra_protocol::{Recipe, SignedProject};
    ensure!(
        coordinators.len() == 6,
        "exactly six coordinator directories required"
    );
    let inventory_bytes = super::bounded(&stage.join("inventory.json"), 1024 * 1024)?;
    let inventory: Inventory = serde_json::from_slice(&inventory_bytes)?;
    ensure!(
        inventory.catalogs.len() == 6,
        "inventory must contain six catalogs"
    );
    let cache = hydra_artifacts::Cache::open(stage.join("artifacts"))?;
    let binding: Binding = serde_json::from_slice(&artifact(&cache, inventory.run, 1024 * 1024)?)?;
    ensure!(
        binding.version == 1
            && binding.rows.len() == 96
            && binding.rows.iter().copied().collect::<BTreeSet<_>>().len() == 96,
        "invalid run binding rows"
    );
    ensure!(
        binding.workers.len() >= 3
            && binding
                .workers
                .iter()
                .copied()
                .collect::<BTreeSet<_>>()
                .len()
                == binding.workers.len(),
        "invalid run workers"
    );
    // These references are part of the signed run; retain their verified artifacts.
    let preflight: super::Preflight =
        serde_json::from_slice(&artifact(&cache, binding.preflight, 1024 * 1024)?)?;
    artifact(&cache, binding.grant, 1024 * 1024)?;
    let profiles: Vec<Profile> =
        serde_json::from_slice(&artifact(&cache, binding.profiles, 1024 * 1024)?)?;
    ensure!(
        profiles.len() == binding.workers.len()
            && profiles.iter().map(|p| p.worker).collect::<BTreeSet<_>>()
                == binding.workers.iter().copied().collect(),
        "worker profiles do not cover run workers"
    );
    ensure!(
        profiles
            .iter()
            .all(|p| p.runner_size > 0 && (1..=64).contains(&p.threads) && p.gpu_layers <= 256),
        "invalid worker profile"
    );
    let private = hydra_artifacts::Cache::open(private_cache)?;
    let labels = crate::dataset::evaluation_labels(&manifest, project, &private)?;
    let exported = crate::dataset::export_evaluation(&manifest, project, &private)?;
    ensure!(
        exported.dataset == binding.dataset,
        "labels refer to a different dataset"
    );
    super::validate_preflight(&exported, &preflight)?;
    ensure!(
        preflight.artifacts.parent.sha256 == binding.parent.sha256
            && preflight.artifacts.parent.size == binding.parent.artifact.size
            && preflight.artifacts.candidate.sha256 == binding.candidate.sha256
            && preflight.artifacts.candidate.size == binding.candidate.artifact.size,
        "preflight model pins differ from run"
    );
    ensure!(
        profiles
            .iter()
            .any(|p| p.runner_sha256 == preflight.artifacts.runner.sha256
                && p.runner_size == preflight.artifacts.runner.size
                && p.threads == preflight.settings.threads
                && p.gpu_layers == preflight.settings.gpu_layers),
        "preflight runner missing from profiles"
    );
    ensure!(
        exported.rows.iter().map(|r| r.row).collect::<Vec<_>>() == binding.rows,
        "run rows differ from sealed dataset"
    );
    let mut by_model: [BTreeMap<u32, Vec<Evidence>>; 2] = [BTreeMap::new(), BTreeMap::new()];
    let mut catalogs = Vec::new();
    let mut profile_metrics: BTreeMap<String, ProfileMetrics> = BTreeMap::new();
    for (i, (entry, directory)) in inventory.catalogs.iter().zip(&coordinators).enumerate() {
        let model_index = i / 3;
        let name = if model_index == 0 {
            "parent"
        } else {
            "candidate"
        };
        let model = if model_index == 0 {
            &binding.parent
        } else {
            &binding.candidate
        };
        let expected_generation = binding
            .first_generation
            .checked_add(i as u64)
            .context("generation overflow")?;
        let expected_rows = &binding.rows[(i % 3) * 32..(i % 3 + 1) * 32];
        ensure!(
            entry.model == name
                && entry.generation == expected_generation
                && entry.rows == expected_rows,
            "inventory catalog binding mismatch"
        );
        let bytes = artifact(&cache, entry.catalog, 1024 * 1024)?;
        let catalog: SignedProject = serde_json::from_slice(&bytes)?;
        catalog.verify(project)?;
        ensure!(
            catalog.uses_elastic_replicas()
                && catalog.project.generation == expected_generation
                && catalog.project.workers == binding.workers
                && catalog.project.tasks.len() == 32,
            "catalog generation or workers mismatch"
        );
        for (task, &row) in catalog.project.tasks.iter().zip(expected_rows) {
            ensure!(task.id == row, "catalog row mismatch");
            let bytes = artifact(&cache, task.input, crate::inference::MAX_SHARD_INPUT_BYTES)?;
            let input = crate::inference::decode_shard(task, &bytes)?;
            let dataset_row = exported
                .rows
                .iter()
                .find(|r| r.row == row)
                .context("dataset row missing")?;
            ensure!(
                hydra_protocol::inference::render_prompt(&input.question) == dataset_row.prompt,
                "catalog prompt differs from sealed dataset"
            );
            match &task.recipe {
                Recipe::ModelBoundEvalV1(recipe) => ensure!(
                    recipe.run == inventory.run
                        && recipe.model == model.artifact
                        && recipe.model_sha256 == model.sha256
                        && recipe.source == EvaluationSource::Gsm1kTest,
                    "catalog recipe binding mismatch"
                ),
                _ => anyhow::bail!("unexpected catalog recipe"),
            }
        }
        for (signed, observation) in Coordinator::model_bound_results(directory, project, &catalog)?
        {
            ensure!(
                signed.result.generation == expected_generation
                    && signed.result.task == u64::from(observation.row)
                    && expected_rows.contains(&signed.result.task),
                "result outside catalog"
            );
            let profile = profiles
                .iter()
                .find(|p| p.worker == observation.worker)
                .context("worker profile missing")?;
            let (execution, outcome) = observation
                .model_bound()
                .context("missing execution profile")?;
            ensure!(
                execution.model == model.artifact
                    && execution.run == inventory.run
                    && execution.backend == profile.backend
                    && execution.binary_sha256 == profile.runner_sha256
                    && execution.binary_size == profile.runner_size
                    && execution.threads == profile.threads
                    && execution.gpu_layers == profile.gpu_layers,
                "worker execution differs from declared profile"
            );
            let preflight_row = preflight
                .rows
                .iter()
                .find(|r| r.row == u64::from(observation.row))
                .context("preflight row missing")?;
            let expected_tokens = if model_index == 0 {
                preflight_row.parent.token_count
            } else {
                preflight_row.candidate.token_count
            };
            match outcome {
                Outcome::Completed { output } => ensure!(
                    output.prompt_tokens == expected_tokens,
                    "prompt token count differs from preflight"
                ),
                Outcome::PromptTooLong { .. } => {
                    anyhow::bail!("prompt rejection differs from accepted preflight")
                }
                Outcome::ExecutionFailed => {}
                Outcome::Evaluated { .. } => anyhow::bail!("nested execution outcome"),
            }
            let key = format!("{}:{}", name, observation.worker);
            let metric = profile_metrics
                .entry(key)
                .or_insert_with(|| ProfileMetrics {
                    backend: profile.backend,
                    binary_sha256: profile.runner_sha256,
                    binary_size: profile.runner_size,
                    threads: profile.threads,
                    gpu_layers: profile.gpu_layers,
                    observations: 0,
                    valid_votes: 0,
                    execution_failures: 0,
                    elapsed_ms: 0,
                });
            metric.observations += 1;
            metric.valid_votes += u64::from(
                observation
                    .value_for(EVALUATION_MAX_PROMPT_TOKENS)
                    .is_some(),
            );
            metric.execution_failures += u64::from(matches!(outcome, Outcome::ExecutionFailed));
            metric.elapsed_ms = metric
                .elapsed_ms
                .checked_add(execution.elapsed_ms)
                .context("execution time overflow")?;
            by_model[model_index]
                .entry(observation.row)
                .or_default()
                .push(Evidence {
                    signed,
                    observation,
                });
        }
        catalogs.push(entry.catalog);
    }
    let mut rows = Vec::with_capacity(96);
    for &row in &binding.rows {
        let row: u32 = row.try_into()?;
        let reference = labels
            .get(&u64::from(row))
            .context("missing label for assigned row")?
            .clone();
        let parent = finish_row(
            &reference,
            by_model[0].remove(&row).unwrap_or_default(),
            EVALUATION_MAX_PROMPT_TOKENS,
        )?;
        let candidate = finish_row(
            &reference,
            by_model[1].remove(&row).unwrap_or_default(),
            EVALUATION_MAX_PROMPT_TOKENS,
        )?;
        let parent_workers: BTreeSet<_> = parent
            .observations
            .iter()
            .take(2)
            .map(|e| e.observation.worker)
            .collect();
        let candidate_workers: BTreeSet<_> = candidate
            .observations
            .iter()
            .take(2)
            .map(|e| e.observation.worker)
            .collect();
        let profile_key = |worker: PublicKey| -> Result<String> {
            let profile = profiles
                .iter()
                .find(|p| p.worker == worker)
                .context("worker profile missing")?;
            Ok(serde_json::to_string(&(
                profile.backend,
                profile.runner_sha256,
                profile.runner_size,
                profile.threads,
                profile.gpu_layers,
            ))?)
        };
        let parent_profiles = parent_workers
            .iter()
            .map(|w| profile_key(*w))
            .collect::<Result<Vec<_>>>()?;
        let candidate_profiles = candidate_workers
            .iter()
            .map(|w| profile_key(*w))
            .collect::<Result<Vec<_>>>()?;
        let mut parent_profiles = parent_profiles;
        parent_profiles.sort();
        let mut candidate_profiles = candidate_profiles;
        candidate_profiles.sort();
        rows.push(PairedRow {
            row,
            reference,
            same_initial_workers: parent_workers == candidate_workers,
            same_initial_profiles: parent_profiles == candidate_profiles,
            parent,
            candidate,
        });
    }
    ensure!(
        labels.len() == 96 && by_model.iter().all(BTreeMap::is_empty),
        "unexpected labels or results"
    );
    let interval = bootstrap(&rows);
    let paired_consensus = rows
        .iter()
        .filter(|row| row.parent.consensus && row.candidate.consensus)
        .count();
    let report = PairedReport {
        version: 1,
        run: inventory.run,
        catalogs,
        assigned_rows: rows.len(),
        parent_correct: rows.iter().filter(|r| r.parent.correct).count(),
        candidate_correct: rows.iter().filter(|r| r.candidate.correct).count(),
        parent_consensus: rows.iter().filter(|r| r.parent.consensus).count(),
        candidate_consensus: rows.iter().filter(|r| r.candidate.consensus).count(),
        paired_consensus,
        parent_terminal_failures: rows
            .iter()
            .filter(|r| r.parent.status == "terminal_failure")
            .count(),
        candidate_terminal_failures: rows
            .iter()
            .filter(|r| r.candidate.status == "terminal_failure")
            .count(),
        parent_unresolved: rows
            .iter()
            .filter(|r| r.parent.status == "unresolved")
            .count(),
        candidate_unresolved: rows
            .iter()
            .filter(|r| r.candidate.status == "unresolved")
            .count(),
        profile_metrics,
        unavailable_metrics: vec!["transfer_bytes", "retry_history", "single_host_reference"],
        report_complete: false,
        statistical_improvement_criterion_met: paired_consensus >= 90
            && interval.lower_numerator > 0,
        measured_improvement: false,
        bootstrap: interval,
        rows,
    };
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hydra_protocol::{Digest, TaskResult};

    fn empty_row(candidate: bool, parent: bool) -> PairedRow {
        fn model(correct: bool) -> ModelRow {
            ModelRow {
                answer: Some("1".into()),
                correct,
                consensus: true,
                status: "consensus",
                observations: vec![],
            }
        }
        PairedRow {
            row: 1,
            reference: "1".into(),
            parent: model(parent),
            candidate: model(candidate),
            same_initial_workers: true,
            same_initial_profiles: true,
        }
    }

    fn failure(worker: u8) -> Evidence {
        let signer = PublicKey([worker; 32]);
        let output = ArtifactRef {
            digest: Digest([worker; 32]),
            size: 1,
        };
        Evidence {
            signed: SignedResult {
                version: 1,
                result: TaskResult {
                    project: signer,
                    generation: 1,
                    task: 1,
                    attempt: 1,
                    output,
                },
                signer,
                signature: String::new(),
            },
            observation: Observation {
                row: 1,
                worker: signer,
                outcome: Outcome::ExecutionFailed,
            },
        }
    }

    #[test]
    fn paired_bootstrap_is_deterministic_and_uses_all_assigned_rows() {
        let rows: Vec<_> = (0..96).map(|_| empty_row(true, false)).collect();
        let a = bootstrap(&rows);
        let b = bootstrap(&rows);
        assert_eq!(
            (a.lower_numerator, a.upper_numerator, a.denominator),
            (96, 96, 96)
        );
        assert_eq!(
            (a.lower_numerator, a.upper_numerator),
            (b.lower_numerator, b.upper_numerator)
        );
    }

    #[test]
    fn requires_complete_distinct_replica_evidence() {
        assert!(finish_row("1", vec![], 320).is_err());
        assert!(finish_row("1", vec![failure(1), failure(2)], 320).is_err());
        assert!(finish_row("1", vec![failure(1), failure(1), failure(2)], 320).is_err());
        let row = finish_row("1", vec![failure(1), failure(2), failure(3)], 320).unwrap();
        assert_eq!(row.status, "terminal_failure");
        assert!(!row.correct && !row.consensus);
    }
    #[test]
    fn reconstructs_signed_paired_report_and_rejects_mixed_or_tampered_evidence() -> Result<()> {
        use crate::inference::{EvaluationExecution, Outcome};
        use hydra_protocol::{
            Recipe, SigningKey, TaskResult,
            inference::{BackendProfile, ShardOutput, StopReason},
        };
        use serde_json::json;
        use std::fs;

        let dir = tempfile::tempdir()?;
        let key = SigningKey::from_bytes(&[40; 32]);
        let project = PublicKey::from(&key);
        let workers = [1u8, 2, 3].map(|n| SigningKey::from_bytes(&[n; 32]));
        let worker_keys: Vec<_> = workers.iter().map(PublicKey::from).collect();
        let private_path = dir.path().join("private");
        let private = hydra_artifacts::Cache::open(&private_path)?;
        let manifest = dir.path().join("dataset.json");
        let exported = crate::dataset::synthetic_evaluation_fixture(&manifest, &key, &private)?;
        let mut export_bytes = serde_json::to_vec_pretty(&exported)?;
        export_bytes.push(b'\n');
        let parent = dir.path().join("parent");
        let candidate = dir.path().join("candidate");
        let preflight_path = dir.path().join("preflight");
        let grant = dir.path().join("grant");
        let profiles_path = dir.path().join("profiles");
        fs::write(&parent, b"parent bytes")?;
        fs::write(&candidate, b"candidate bytes")?;
        fs::write(&grant, b"synthetic test grant attestation")?;
        let runner = hydra_protocol::Sha256([8; 32]);
        let profiles: Vec<_> = worker_keys.iter().enumerate().map(|(i,worker)| json!({"worker":worker,"backend":if i==0 {"arm64_cpu"} else {"x86_64_cpu"},"runner_sha256":runner,"runner_size":20,"threads":2,"gpu_layers":0})).collect();
        fs::write(&profiles_path, serde_json::to_vec(&profiles)?)?;
        let pf_rows: Vec<_> = exported.rows.iter().map(|r| json!({"source_sha256":r.source,"split":r.split,"row":r.row,"parent":{"token_count":100,"rejection":null},"candidate":{"token_count":100,"rejection":null}})).collect();
        let pf = json!({"version":1,"dataset":exported.dataset,"verified_export_sha256":{"sha256":super::super::sha(&export_bytes),"size":export_bytes.len()},"artifacts":{"runner":{"sha256":runner,"size":20},"parent":{"sha256":super::super::sha(b"parent bytes"),"size":12},"candidate":{"sha256":super::super::sha(b"candidate bytes"),"size":15}},"runner_version":"version: (build 13171, commit 88405c1)","settings":{"context_tokens":512,"prompt_tokens":320,"generation_tokens":192,"threads":2,"gpu_layers":0,"temperature":0,"top_k":1,"seed":42,"stop_word":"<|im_end|>","stream":false,"add_special":false,"parse_special":true,"parallel":1},"render":"hydra-phase2-chatml-v1","rows":pf_rows});
        fs::write(&preflight_path, serde_json::to_vec(&pf)?)?;
        let stage = dir.path().join("stage");
        super::super::stage_export(
            &exported,
            &key,
            stage.clone(),
            parent,
            candidate,
            preflight_path,
            grant,
            profiles_path,
            worker_keys,
            1,
        )?;
        let names = [
            "parent-0",
            "parent-1",
            "parent-2",
            "candidate-0",
            "candidate-1",
            "candidate-2",
        ];
        let mut paths = Vec::new();
        for name in names {
            let path = dir.path().join(format!("coord-{name}"));
            crate::inference::initialize_evaluation(&stage, project, &path, name)?;
            let coordinator = crate::Coordinator::open(&path, project)?;
            let output_cache = hydra_artifacts::Cache::open(path.join("worker-cache"))?;
            for (i, worker) in workers.iter().enumerate() {
                while let Some(assignment) = coordinator.claim(worker.into())? {
                    let Recipe::ModelBoundEvalV1(recipe) = &assignment.task.recipe else {
                        panic!("unexpected recipe")
                    };
                    let backend = if i == 0 {
                        BackendProfile::Arm64Cpu
                    } else {
                        BackendProfile::X86_64Cpu
                    };
                    let outcome = Outcome::Evaluated {
                        execution: EvaluationExecution {
                            model: recipe.model,
                            run: recipe.run,
                            backend,
                            binary_sha256: runner,
                            binary_size: 20,
                            threads: 2,
                            gpu_layers: 0,
                            elapsed_ms: 10,
                        },
                        outcome: Box::new(Outcome::Completed {
                            output: ShardOutput {
                                input: assignment.task.input,
                                backend,
                                binary_sha256: runner,
                                stop: StopReason::Eos,
                                truncated: false,
                                prompt_tokens: 100,
                                generated_tokens: 3,
                                text: "FINAL: 1".into(),
                            },
                        }),
                    };
                    let output = output_cache.insert(serde_json::to_vec(&outcome)?.as_slice())?;
                    let result = SignedResult::sign(
                        TaskResult {
                            project,
                            generation: assignment.generation,
                            task: assignment.task.id,
                            attempt: assignment.attempt,
                            output,
                        },
                        worker,
                    );
                    coordinator.submit(result, &output_cache)?;
                }
            }
            paths.push(path);
        }
        let report = build(
            stage.clone(),
            project,
            manifest.clone(),
            private_path.clone(),
            paths.clone(),
        )?;
        assert_eq!(
            (
                report.assigned_rows,
                report.parent_correct,
                report.candidate_correct,
                report.paired_consensus
            ),
            (96, 96, 96, 96)
        );
        assert!(!report.report_complete);
        let first = serde_json::to_vec(&report)?;
        let second = serde_json::to_vec(&build(
            stage.clone(),
            project,
            manifest.clone(),
            private_path.clone(),
            paths.clone(),
        )?)?;
        assert_eq!(first, second);
        let mut mixed = paths.clone();
        mixed.swap(0, 3);
        assert!(
            build(
                stage.clone(),
                project,
                manifest.clone(),
                private_path.clone(),
                mixed
            )
            .is_err()
        );
        let inventory: Inventory =
            serde_json::from_slice(&fs::read(stage.join("inventory.json"))?)?;
        let stage_cache = hydra_artifacts::Cache::open(stage.join("artifacts"))?;
        let binding: Binding =
            serde_json::from_slice(&artifact(&stage_cache, inventory.run, 1024 * 1024)?)?;
        fs::write(
            stage
                .join("artifacts")
                .join(binding.preflight.digest.to_string()),
            b"tampered",
        )?;
        assert!(build(stage, project, manifest, private_path, paths).is_err());
        Ok(())
    }
}
