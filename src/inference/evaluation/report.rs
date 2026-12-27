//! Deterministic paired evaluation report. Evidence is verified before scoring.
mod accounting;
pub(super) mod reference;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use hydra_protocol::{ArtifactRef, PublicKey, SignedResult, evaluation::Reporting};
use serde::Serialize;

use crate::inference::{Decision, Observation, Outcome, decide};

#[derive(Serialize)]
pub(super) struct PairedReport {
    pub version: u16,
    pub run: ArtifactRef,
    pub protocol: ArtifactRef,
    /// The locked development selection record.
    pub selection: ArtifactRef,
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
    pub attempt_accounting: accounting::AttemptAccounting,
    pub transfer_accounting: accounting::TransferAccounting,
    pub single_host_reference: Option<reference::ReferenceSummary>,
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
fn bootstrap(rows: &[PairedRow], reporting: &Reporting) -> Bootstrap {
    let n = rows.len();
    assert!(n > 0);
    let samples_count = reporting.bootstrap_resamples as usize;
    let seed = reporting.bootstrap_seed;
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"hydra/phase4/paired-bootstrap/v1\0");
    hasher.update(&seed.to_be_bytes());
    let mut stream = hasher.finalize_xof();
    let threshold = (n as u64).wrapping_neg() % n as u64;
    let mut samples = Vec::with_capacity(samples_count);
    for _ in 0..samples_count {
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
    // Percentile ranks for the central interval, for example 250 draws per tail at 95%.
    let tail = samples_count * (100 - reporting.interval_percent as usize) / 200;
    Bootstrap {
        seed,
        samples: samples_count,
        lower_numerator: samples[tail - 1],
        upper_numerator: samples[samples_count - tail - 1],
        denominator: n,
        method: "paired percentile, BLAKE3 XOF rejection sampling",
    }
}

use super::{Binding, Inventory, Kind, Model, Profile};

/// The run binding fields that scoring needs, for either kind of run.
struct Common {
    dataset: ArtifactRef,
    protocol: ArtifactRef,
    models: [Model; 2],
    preflight: ArtifactRef,
    grant: Option<ArtifactRef>,
    profiles: ArtifactRef,
    first_generation: u64,
    workers: Vec<PublicKey>,
    rows: Vec<u64>,
}
impl From<Binding> for Common {
    fn from(b: Binding) -> Self {
        Self {
            dataset: b.dataset,
            protocol: b.protocol,
            models: [b.parent, b.candidate],
            preflight: b.preflight,
            grant: b.grant,
            profiles: b.profiles,
            first_generation: b.first_generation,
            workers: b.workers,
            rows: b.rows,
        }
    }
}
impl From<super::develop::Binding> for Common {
    fn from(b: super::develop::Binding) -> Self {
        Self {
            dataset: b.dataset,
            protocol: b.protocol,
            models: [b.seed_42, b.seed_43],
            preflight: b.preflight,
            grant: None,
            profiles: b.profiles,
            first_generation: b.first_generation,
            workers: b.workers,
            rows: b.rows,
        }
    }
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

pub(super) fn run_with_evidence(
    stage: PathBuf,
    project: PublicKey,
    manifest: PathBuf,
    private_cache: PathBuf,
    coordinators: Vec<PathBuf>,
    development: &super::develop::DevEvidence,
    evidence: &super::ReportEvidence,
) -> Result<()> {
    crate::print_json(&build_with_evidence(
        stage,
        project,
        manifest,
        private_cache,
        coordinators,
        development,
        evidence,
    )?)
}

/// Run evidence that passed every binding, catalog, snapshot and signature check.
/// Scoring starts from here, whatever the run kind.
pub(super) struct Verified {
    pub run: ArtifactRef,
    pub protocol_ref: ArtifactRef,
    pub protocol: hydra_protocol::evaluation::EvaluationProtocol,
    pub models: [Model; 2],
    pub rows: Vec<u32>,
    pub labels: BTreeMap<u64, String>,
    pub catalogs: Vec<ArtifactRef>,
    pub first_generation: u64,
    pub selection: Option<ArtifactRef>,
    profiles: Vec<Profile>,
    profile_metrics: BTreeMap<String, ProfileMetrics>,
    attempt_evidence: Vec<accounting::CatalogEvidence>,
    by_model: [BTreeMap<u32, Vec<Evidence>>; 2],
}

impl Verified {
    /// Decide one row of one model. Missing or incomplete evidence is an error.
    pub fn finish(&mut self, model: usize, row: u32) -> Result<ModelRow> {
        let reference = self
            .labels
            .get(&u64::from(row))
            .context("missing label for assigned row")?;
        finish_row(
            reference,
            self.by_model[model].remove(&row).unwrap_or_default(),
            self.protocol.limits.prompt_tokens,
        )
    }

    pub fn ensure_complete(&self) -> Result<()> {
        ensure!(
            self.labels.len() == self.rows.len() && self.by_model.iter().all(BTreeMap::is_empty),
            "unexpected labels or results"
        );
        Ok(())
    }
}

/// Verify the stage inventory, run binding, catalogs and the signed votes in each coordinator.
pub(super) fn verify_run(
    kind: Kind,
    stage: &std::path::Path,
    project: PublicKey,
    manifest: &std::path::Path,
    private_cache: &std::path::Path,
    coordinators: &[PathBuf],
    development: Option<&super::develop::DevEvidence>,
) -> Result<Verified> {
    use crate::Coordinator;
    use hydra_protocol::{Recipe, SignedProject};
    let models_names = kind.models();
    let inventory_bytes = super::bounded(&stage.join("inventory.json"), 1024 * 1024)?;
    let inventory: Inventory = serde_json::from_slice(&inventory_bytes)?;
    let cache = hydra_artifacts::Cache::open(stage.join("artifacts"))?;
    let binding_bytes = artifact(&cache, inventory.run, 1024 * 1024)?;
    let (binding, selection) = match kind {
        Kind::Test => {
            let binding: Binding = serde_json::from_slice(&binding_bytes)?;
            ensure!(binding.version == 3, "unsupported test run binding version");
            let selection = binding.selection;
            (Common::from(binding), Some(selection))
        }
        Kind::Development => {
            let binding: super::develop::Binding = serde_json::from_slice(&binding_bytes)?;
            binding.verified_lineage(&cache)?;
            (Common::from(binding), None)
        }
    };
    let private = hydra_artifacts::Cache::open(private_cache)?;
    let (exported, labels) = match kind {
        Kind::Test => (
            crate::dataset::export_evaluation(manifest, project, &private)?,
            crate::dataset::evaluation_labels(manifest, project, &private)?,
        ),
        Kind::Development => (
            crate::dataset::export_development(manifest, project, &private)?,
            crate::dataset::development_labels(manifest, project, &private)?,
        ),
    };
    ensure!(
        exported.dataset == binding.dataset,
        "labels refer to a different dataset"
    );
    let protocol_bytes = artifact(&cache, binding.protocol, 1024 * 1024)?;
    let protocol = super::load_protocol(&protocol_bytes, project, exported.dataset)?;
    let count = kind.rows(&protocol);
    ensure!(
        exported.rows.len() == count
            && labels.len() == count
            && count
                == match kind {
                    Kind::Test => protocol.reporting.denominator_rows,
                    Kind::Development => protocol.selection.development_rows,
                } as usize,
        "assigned rows differ from the protocol denominator"
    );
    ensure!(
        coordinators.len() == models_names.len() * kind.shards(&protocol),
        "wrong number of coordinator directories"
    );
    ensure!(
        inventory.catalogs.len() == coordinators.len(),
        "inventory has the wrong number of catalogs"
    );
    ensure!(
        binding.rows.len() == count
            && binding.rows.iter().copied().collect::<BTreeSet<_>>().len() == count,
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
    if let Some(grant) = binding.grant {
        artifact(&cache, grant, 1024 * 1024)?;
    }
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
    super::validate_preflight(&exported, &preflight, &protocol, kind)?;
    let [first, second] = binding.models;
    ensure!(
        preflight.artifacts.parent.sha256 == first.sha256
            && preflight.artifacts.parent.size == first.artifact.size
            && preflight.artifacts.candidate.sha256 == second.sha256
            && preflight.artifacts.candidate.size == second.artifact.size,
        "preflight model pins differ from run"
    );
    if let Some(selection) = selection {
        // The test comparison must follow a development selection that chose this candidate.
        let record = artifact(&cache, selection, 1024 * 1024)?;
        let matched_parent = development
            .context("test runs need the development evidence")?
            .ensure_derives(project, manifest, &record)?;
        if let Some(matched_parent) = matched_parent {
            ensure!(
                matched_parent == (first.sha256, first.artifact.size),
                "test parent differs from the matched development conversion"
            );
        }
        super::develop::verify_locked(
            &record,
            &protocol,
            binding.protocol,
            binding.dataset,
            second.sha256,
            binding.first_generation,
        )?;
    }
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
    let prompt_limit = protocol.limits.prompt_tokens;
    let shards = kind.shards(&protocol);
    let models = [first, second];
    let mut by_model: [BTreeMap<u32, Vec<Evidence>>; 2] = [BTreeMap::new(), BTreeMap::new()];
    let mut catalogs = Vec::new();
    let mut attempt_evidence = Vec::new();
    let mut profile_metrics: BTreeMap<String, ProfileMetrics> = BTreeMap::new();
    for (i, (entry, directory)) in inventory.catalogs.iter().zip(coordinators).enumerate() {
        let model_index = i / shards;
        let name = models_names[model_index];
        let model = &models[model_index];
        let expected_generation = binding
            .first_generation
            .checked_add(i as u64)
            .context("generation overflow")?;
        let expected_rows = &binding.rows[(i % shards) * 32..(i % shards + 1) * 32];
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
                        && recipe.source == kind.source(),
                    "catalog recipe binding mismatch"
                ),
                _ => anyhow::bail!("unexpected catalog recipe"),
            }
        }
        let (results, last_attempt) =
            Coordinator::model_bound_results(directory, project, &catalog)?;
        let mut votes = Vec::with_capacity(results.len());
        for (signed, observation) in results {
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
            votes.push(accounting::Vote {
                row: observation.row,
                worker: observation.worker,
                attempt: signed.result.attempt,
                execution_failed: matches!(outcome, Outcome::ExecutionFailed),
            });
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
            metric.valid_votes += u64::from(observation.value_for(prompt_limit).is_some());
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
        attempt_evidence.push(accounting::CatalogEvidence {
            model: name,
            generation: expected_generation,
            catalog: entry.catalog,
            last_attempt,
            votes,
        });
    }
    Ok(Verified {
        run: inventory.run,
        protocol_ref: binding.protocol,
        protocol,
        models,
        rows: binding.rows.iter().map(|&r| r as u32).collect(),
        labels,
        catalogs,
        first_generation: binding.first_generation,
        selection,
        profiles,
        profile_metrics,
        attempt_evidence,
        by_model,
    })
}

/// A report from the signed evidence alone.
#[cfg(test)]
pub(super) fn build(
    stage: PathBuf,
    project: PublicKey,
    manifest: PathBuf,
    private_cache: PathBuf,
    coordinators: Vec<PathBuf>,
    development: &super::develop::DevEvidence,
) -> Result<PairedReport> {
    build_with_evidence(
        stage,
        project,
        manifest,
        private_cache,
        coordinators,
        development,
        &super::ReportEvidence::default(),
    )
}

pub(super) fn build_with_evidence(
    stage: PathBuf,
    project: PublicKey,
    manifest: PathBuf,
    private_cache: PathBuf,
    coordinators: Vec<PathBuf>,
    development: &super::develop::DevEvidence,
    evidence: &super::ReportEvidence,
) -> Result<PairedReport> {
    ensure!(
        coordinators.len() == 6,
        "exactly six coordinator directories required"
    );
    let mut v = verify_run(
        Kind::Test,
        &stage,
        project,
        &manifest,
        &private_cache,
        &coordinators,
        Some(development),
    )?;
    let mut rows = Vec::with_capacity(v.rows.len());
    for row in v.rows.clone() {
        let reference = v.labels[&u64::from(row)].clone();
        let parent = v.finish(0, row)?;
        let candidate = v.finish(1, row)?;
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
            let profile = v
                .profiles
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
        let mut parent_profiles = parent_workers
            .iter()
            .map(|w| profile_key(*w))
            .collect::<Result<Vec<_>>>()?;
        let mut candidate_profiles = candidate_workers
            .iter()
            .map(|w| profile_key(*w))
            .collect::<Result<Vec<_>>>()?;
        parent_profiles.sort();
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
    v.ensure_complete()?;
    let interval = bootstrap(&rows, &v.protocol.reporting);
    let paired_consensus = rows
        .iter()
        .filter(|row| row.parent.consensus && row.candidate.consensus)
        .count();
    let attempt_accounting = accounting::attempts(&v.attempt_evidence)?;
    let transfer_accounting = accounting::transfer(
        evidence.transfer_evidence.as_deref(),
        v.run,
        &v.attempt_evidence,
    )?;
    let single_host_reference = evidence
        .reference_evidence
        .as_deref()
        .map(|path| reference::summarize(path, &stage, &v, &rows))
        .transpose()?;
    // Snapshots keep no replay or reconnect history, and relay counters name no worker.
    let mut unavailable_metrics = vec!["retry_history", "transfer_bytes_by_profile"];
    if transfer_accounting.status != "recorded" {
        unavailable_metrics.push("transfer_bytes");
    }
    if single_host_reference.is_none() {
        unavailable_metrics.push("single_host_reference");
    }
    let report_complete = unavailable_metrics.is_empty();
    let statistical_improvement_criterion_met = paired_consensus
        >= v.protocol.reporting.min_paired_consensus_rows as usize
        && interval.lower_numerator > 0;
    let report = PairedReport {
        version: 4,
        run: v.run,
        protocol: v.protocol_ref,
        selection: v.selection.context("test run has no selection")?,
        catalogs: v.catalogs,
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
        profile_metrics: v.profile_metrics,
        attempt_accounting,
        transfer_accounting,
        single_host_reference,
        unavailable_metrics,
        report_complete,
        statistical_improvement_criterion_met,
        measured_improvement: report_complete && statistical_improvement_criterion_met,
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
        let reporting = hydra_protocol::evaluation::EvaluationProtocol::v1(ArtifactRef {
            digest: hydra_protocol::Digest([0; 32]),
            size: 1,
        })
        .reporting;
        let rows: Vec<_> = (0..96).map(|_| empty_row(true, false)).collect();
        let a = bootstrap(&rows, &reporting);
        let b = bootstrap(&rows, &reporting);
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
        use super::super::develop::tests::Fixture;
        use std::fs;

        let f = Fixture::new();
        let locked = f.locked();
        let (stage, paths) = f.test_run(&locked);
        let run = |paths: Vec<PathBuf>| {
            build(
                stage.clone(),
                f.project,
                f.manifest.clone(),
                f.private.clone(),
                paths,
                &locked.evidence,
            )
        };
        let report = run(paths.clone())?;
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
        let attempts = &report.attempt_accounting.total;
        assert_eq!(
            (
                attempts.allocated_attempts,
                attempts.accepted_results,
                attempts.allocated_without_accepted_result,
                attempts.tiebreak_rows
            ),
            (384, 384, 0, 0)
        );
        assert_eq!(report.transfer_accounting.status, "pending");
        assert_eq!(
            report.protocol,
            super::super::ref_bytes(&fs::read(&f.protocol)?)
        );
        assert_eq!(
            report.selection,
            super::super::ref_bytes(&fs::read(&locked.record)?)
        );
        let first = serde_json::to_vec(&report)?;
        assert_eq!(first, serde_json::to_vec(&run(paths.clone())?)?);
        let mut mixed = paths.clone();
        mixed.swap(0, 3);
        assert!(run(mixed).is_err());
        // Development evidence that does not derive the stored record is refused.
        let mut swapped = locked.evidence.clone();
        swapped.development_coordinators.swap(0, 2);
        assert!(
            build(
                stage.clone(),
                f.project,
                f.manifest.clone(),
                f.private.clone(),
                paths.clone(),
                &swapped,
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
        assert!(run(paths).is_err());
        Ok(())
    }
}
