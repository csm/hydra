//! The signed candidate manifest.
//!
//! `build` derives every field from the retained evidence. The body holds references and
//! digests only, so it can be published while the report stays private.
use std::{
    collections::BTreeSet,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::{
    PublicKey,
    candidate::{Candidate, CandidateParent, CandidateSeed, License, ModelFile, SignedCandidate},
    evaluation::EvaluationProtocol,
};
use serde::{Deserialize, Serialize};

use super::{ReportEvidence, bounded, develop::DevEvidence, ref_bytes, report, sha};
use crate::training::BundlePolicy;

const MAX_BODY_BYTES: u64 = 1024 * 1024;
const MAX_REPORT_BYTES: u64 = 16 * 1024 * 1024;

#[derive(clap::Subcommand)]
pub(crate) enum Command {
    /// Print the canonical unsigned candidate manifest from the retained evidence.
    Build {
        #[command(flatten)]
        inputs: Box<Inputs>,
    },
    /// Print the project-signed manifest after the owner names every gap in it.
    Sign {
        project_key_file: PathBuf,
        body: PathBuf,
        /// Every gap listed in the body, and no other.
        #[arg(long, num_args = 1..)]
        acknowledge: Vec<String>,
    },
    /// Check a signed manifest. With the evidence options, also rebuild its body.
    Verify {
        project: PublicKey,
        signed: PathBuf,
        #[command(flatten)]
        rebuild: Box<Rebuild>,
    },
}

#[derive(clap::Args)]
pub(crate) struct Inputs {
    stage: PathBuf,
    project: PublicKey,
    manifest: PathBuf,
    private_cache: PathBuf,
    #[arg(long, required = true, num_args = 6)]
    coordinators: Vec<PathBuf>,
    #[command(flatten)]
    development: DevEvidence,
    /// Coordinator containing both committed training results.
    #[arg(long)]
    training_coordinator: PathBuf,
    /// The paired report printed by `evaluation report` from the same evidence.
    #[arg(long)]
    report: PathBuf,
    #[command(flatten)]
    evidence: ReportEvidence,
}

/// The `build` inputs as options. Give all of the required ones or none.
#[derive(clap::Args, Default)]
pub(crate) struct Rebuild {
    #[arg(long)]
    stage: Option<PathBuf>,
    #[arg(long)]
    manifest: Option<PathBuf>,
    #[arg(long)]
    private_cache: Option<PathBuf>,
    #[arg(long, num_args = 6)]
    coordinators: Vec<PathBuf>,
    #[arg(long)]
    development_stage: Option<PathBuf>,
    #[arg(long)]
    development_cache: Option<PathBuf>,
    #[arg(long, num_args = 4)]
    development_coordinators: Vec<PathBuf>,
    #[arg(long)]
    training_coordinator: Option<PathBuf>,
    #[arg(long)]
    report: Option<PathBuf>,
    #[command(flatten)]
    evidence: ReportEvidence,
}

impl Rebuild {
    fn inputs(self, project: PublicKey) -> Result<Option<Inputs>> {
        let given = [
            &self.stage,
            &self.manifest,
            &self.private_cache,
            &self.development_stage,
            &self.development_cache,
            &self.training_coordinator,
            &self.report,
            &self.evidence.transfer_evidence,
            &self.evidence.reference_evidence,
        ]
        .iter()
        .any(|path| path.is_some())
            || !self.coordinators.is_empty()
            || !self.development_coordinators.is_empty();
        if !given {
            return Ok(None);
        }
        let need = |path: Option<PathBuf>, name: &str| {
            path.with_context(|| format!("rebuilding the candidate needs --{name}"))
        };
        ensure!(
            self.coordinators.len() == 6 && self.development_coordinators.len() == 4,
            "rebuilding the candidate needs six --coordinators and four --development-coordinators"
        );
        Ok(Some(Inputs {
            stage: need(self.stage, "stage")?,
            project,
            manifest: need(self.manifest, "manifest")?,
            private_cache: need(self.private_cache, "private-cache")?,
            coordinators: self.coordinators,
            development: DevEvidence {
                development_stage: need(self.development_stage, "development-stage")?,
                development_cache: need(self.development_cache, "development-cache")?,
                development_coordinators: self.development_coordinators,
            },
            training_coordinator: need(self.training_coordinator, "training-coordinator")?,
            report: need(self.report, "report")?,
            evidence: self.evidence,
        }))
    }
}

/// Canonical bytes: pretty JSON with a final LF.
fn canonical(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// The signed file: the body and the envelope that covers its canonical bytes.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    candidate: Candidate,
    signed: SignedCandidate,
}

#[derive(Deserialize)]
struct ParentManifest {
    model: String,
    revision: String,
    license: String,
    files: std::collections::BTreeMap<String, ParentFile>,
}

#[derive(Deserialize)]
struct ParentFile {
    sha256: hydra_protocol::Sha256,
}

fn licenses(parent: &ParentManifest) -> Vec<License> {
    let entry = |subject: String, license: &str, basis: &str, source: &str| License {
        subject,
        license: license.into(),
        basis: basis.into(),
        source: source.into(),
    };
    vec![
        entry(
            format!("{} at {}", parent.model, parent.revision),
            &parent.license,
            "license recorded in the pinned parent manifest",
            &format!("https://huggingface.co/{}", parent.model),
        ),
        entry(
            "GSM8K at b0bb162abedc65e1fdd8e93ed090fd7598ee68bc".into(),
            "MIT",
            "upstream license",
            "https://github.com/openai/grade-school-math/blob/b0bb162abedc65e1fdd8e93ed090fd7598ee68bc/LICENSE",
        ),
        entry(
            "GSM1k at bc09569d09a614b9b530edc7f076fb214ac10493".into(),
            "MIT",
            "Scale AI's paper identifies MIT as the intended license for the full release",
            "https://papers.nips.cc/paper_files/paper/2024/file/53384f2090c6a5cac952c598fd67992f-Paper-Datasets_and_Benchmarks_Track.pdf#page=4",
        ),
    ]
}

/// Every shortfall of the report, sorted.
fn gaps(report: &report::PairedReport, protocol: &EvaluationProtocol) -> Vec<String> {
    let mut gaps = BTreeSet::new();
    if !report.statistical_improvement_criterion_met {
        gaps.insert("improvement_criterion_unmet".to_owned());
    }
    if report.paired_consensus < protocol.reporting.min_paired_consensus_rows as usize {
        gaps.insert("paired_consensus_below_minimum".to_owned());
    }
    for metric in &report.unavailable_metrics {
        gaps.insert(format!("unavailable_metric:{metric}"));
    }
    if report.transfer_accounting.status != "recorded" {
        gaps.insert("missing_transfer_evidence".to_owned());
    }
    if report.single_host_reference.is_none() {
        gaps.insert("missing_reference_evidence".to_owned());
    }
    gaps.into_iter().collect()
}

fn build(inputs: &Inputs) -> Result<Candidate> {
    let project = inputs.project;
    let (selection, binding, lineage) = inputs
        .development
        .signed_lineage(project, &inputs.manifest)?;
    let parent: ParentManifest = serde_json::from_slice(crate::training::PARENT)?;
    let (dataset, tokenizer) = crate::dataset::tokenizer_pin(&inputs.manifest, project)?;
    ensure!(
        dataset == lineage.dataset,
        "dataset manifest differs from the signed lineage"
    );
    ensure!(
        parent
            .files
            .get("tokenizer.json")
            .is_some_and(|file| file.sha256 == tokenizer),
        "dataset tokenizer differs from the pinned parent tokenizer"
    );

    ensure!(
        inputs.training_coordinator.join("artifacts").is_dir(),
        "training coordinator artifact cache is missing"
    );
    let cache = Cache::open(inputs.training_coordinator.join("artifacts"))?;
    let mut seeds = Vec::new();
    for (signed, model) in lineage.seeds.iter().zip([binding.seed_42, binding.seed_43]) {
        let (task, result, attempts) = crate::Coordinator::training_history(
            &inputs.training_coordinator,
            project,
            signed.seed,
        )?;
        ensure!(
            task.input == signed.training_input && result.result.output == signed.training_output,
            "training result for seed {} differs from the signed development lineage",
            signed.seed
        );
        let (training, _) =
            crate::training::read_input(&cache, &task, BundlePolicy::IncludeFrozenPilot)?;
        ensure!(
            training.dataset == dataset && training.seed == signed.seed,
            "training dataset or seed differs from the signed development lineage"
        );
        let package = crate::training::read_artifact(
            &cache,
            result.result.output,
            crate::training::MAX_OUTPUT_BYTES,
        )?;
        let (descriptor, _, _) = crate::training::validate_output(
            &cache,
            &task,
            &result,
            &package,
            BundlePolicy::IncludeFrozenPilot,
        )?;
        seeds.push(CandidateSeed {
            seed: signed.seed,
            task: task.id,
            input: task.input,
            recipe: training.recipe,
            runner_bundle_sha256: training.runner_bundle_sha256,
            worker: result.signer,
            accepted_attempt: result.result.attempt,
            attempts_used: attempts.len() as u64,
            result: ref_bytes(&serde_json::to_vec(&result)?),
            output: result.result.output,
            adapter_config: descriptor.adapter_config,
            adapter: descriptor.adapter,
            merge_record_sha256: signed.merge_record_sha256,
            conversion_record_sha256: signed.conversion_record_sha256,
            gguf: ModelFile {
                sha256: signed.model_sha256,
                size: model.artifact.size,
            },
        });
    }

    let report = report::build_with_evidence(
        inputs.stage.clone(),
        project,
        inputs.manifest.clone(),
        inputs.private_cache.clone(),
        inputs.coordinators.clone(),
        &inputs.development,
        &inputs.evidence,
    )?;
    let supplied = bounded(&inputs.report, MAX_REPORT_BYTES)?;
    ensure!(
        canonical(&report)? == supplied,
        "supplied report differs from the report rebuilt from the evidence"
    );
    // The report builder accepted this protocol, and v1 has one set of values.
    let protocol = EvaluationProtocol::v1(dataset);
    let (parent_sha256, parent_size) = lineage.parent();
    Ok(Candidate {
        version: 1,
        dataset,
        tokenizer_sha256: tokenizer,
        licenses: licenses(&parent),
        parent: CandidateParent {
            model: parent.model,
            revision: parent.revision,
            manifest_sha256: sha(crate::training::PARENT),
            gguf: ModelFile {
                sha256: parent_sha256,
                size: parent_size,
            },
        },
        seeds,
        selected_seed: selection.selected_seed.into(),
        development_run: selection.run,
        selection: report.selection,
        protocol: report.protocol,
        test_run: report.run,
        report: ref_bytes(&supplied),
        gaps: gaps(&report, &protocol),
    })
}

/// Parse an unsigned body and require its canonical form.
fn load_body(bytes: &[u8]) -> Result<Candidate> {
    let candidate: Candidate =
        serde_json::from_slice(bytes).context("invalid candidate manifest")?;
    ensure!(
        canonical(&candidate)? == bytes,
        "candidate manifest is not canonical"
    );
    validate(&candidate)?;
    Ok(candidate)
}

fn validate(candidate: &Candidate) -> Result<()> {
    ensure!(
        candidate.version == 1,
        "unsupported candidate manifest version"
    );
    ensure!(
        candidate.gaps.windows(2).all(|pair| pair[0] < pair[1]),
        "candidate gaps are not sorted and distinct"
    );
    Ok(())
}

fn sign(key: &hydra_protocol::SigningKey, body: &[u8], acknowledged: &[String]) -> Result<Vec<u8>> {
    let candidate = load_body(body)?;
    let acknowledged: BTreeSet<&str> = acknowledged.iter().map(String::as_str).collect();
    let listed: BTreeSet<&str> = candidate.gaps.iter().map(String::as_str).collect();
    ensure!(
        acknowledged == listed,
        "acknowledged gaps differ from the manifest; missing: {:?}; not in the manifest: {:?}",
        listed.difference(&acknowledged).collect::<Vec<_>>(),
        acknowledged.difference(&listed).collect::<Vec<_>>()
    );
    let signed = SignedCandidate::sign(ref_bytes(body), key);
    canonical(&Document { candidate, signed })
}

/// Check the key, version, signature, and canonical form of a signed manifest.
fn load_signed(bytes: &[u8], project: PublicKey) -> Result<Document> {
    let document: Document =
        serde_json::from_slice(bytes).context("invalid signed candidate manifest")?;
    ensure!(
        canonical(&document)? == bytes,
        "signed candidate manifest is not canonical"
    );
    document.signed.verify(project)?;
    ensure!(
        document.signed.body == ref_bytes(&canonical(&document.candidate)?),
        "candidate manifest differs from its signature"
    );
    validate(&document.candidate)?;
    Ok(document)
}

fn verify(signed: &Path, project: PublicKey, rebuild: Option<&Inputs>) -> Result<Document> {
    let document = load_signed(&bounded(signed, MAX_BODY_BYTES)?, project)?;
    if let Some(inputs) = rebuild {
        ensure!(
            build(inputs)? == document.candidate,
            "signed manifest differs from the manifest rebuilt from the evidence"
        );
    }
    Ok(document)
}

impl Command {
    pub(crate) fn run(self) -> Result<()> {
        match self {
            Self::Build { inputs } => {
                std::io::stdout().write_all(&canonical(&build(&inputs)?)?)?;
                Ok(())
            }
            Self::Sign {
                project_key_file,
                body,
                acknowledge,
            } => {
                let key = crate::read_key(&project_key_file)?;
                let document = sign(&key, &bounded(&body, MAX_BODY_BYTES)?, &acknowledge)?;
                std::io::stdout().write_all(&document)?;
                Ok(())
            }
            Self::Verify {
                project,
                signed,
                rebuild,
            } => {
                let inputs = rebuild.inputs(project)?;
                let document = verify(&signed, project, inputs.as_ref())?;
                crate::print_json(&serde_json::json!({
                    "candidate": document.signed.body,
                    "gaps": document.candidate.gaps,
                    "rebuilt": inputs.is_some(),
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests;
