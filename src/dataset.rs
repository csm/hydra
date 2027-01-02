pub(crate) mod recipe;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use hydra_artifacts::Cache;
use hydra_protocol::dataset::SignedDataset;
use hydra_protocol::{
    ArtifactRef, Digest, Project, PublicKey, Recipe, Sha256, SignedProject, Task,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest as _, Sha256 as Hasher};

use crate::{Coordinator, print_json, read_key, write_new_file};

const VERSION: u16 = 1;
const SHARD_ROWS: usize = 32;
const MAX_PLAN_BYTES: u64 = 4 * 1024 * 1024;
const RECIPE: Recipe = Recipe::DatasetPreprocessV1;
const INTAKE: &[u8] = include_bytes!("../scripts/phase4-dataset/intake.py");
const REQUIREMENTS: &[u8] = include_bytes!("../scripts/phase4-dataset/requirements.txt");

#[derive(Args)]
pub(crate) struct Sources {
    /// Approved CPython executable in the hash-locked intake environment.
    #[arg(long)]
    python: PathBuf,
    #[arg(long)]
    gsm8k_train: PathBuf,
    #[arg(long)]
    gsm8k_test: PathBuf,
    #[arg(long)]
    gsm1k_test: PathBuf,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Verify the sources, stage training and development inputs, and print a signed catalog.
    Stage {
        #[command(flatten)]
        sources: Sources,
        coordinator: PathBuf,
        key_file: PathBuf,
        #[arg(long, default_value_t = 1)]
        generation: u64,
        #[arg(long, required = true)]
        worker: Vec<PublicKey>,
    },
    /// Rebuild the shards, verify completed work, and sign the dataset manifest.
    Seal {
        #[command(flatten)]
        sources: Sources,
        coordinator: PathBuf,
        key_file: PathBuf,
        /// New manifest path. Evaluation artifacts are written to this private cache.
        #[arg(long)]
        private_cache: PathBuf,
        manifest: PathBuf,
    },
    /// Independently rebuild the artifacts and verify the signed dataset manifest.
    Reproduce {
        #[command(flatten)]
        sources: Sources,
        project_key: PublicKey,
        manifest: PathBuf,
        /// Private cache for the reproduced artifacts, including evaluation labels.
        cache: PathBuf,
    },
    /// Export verified question-only prompts from a private evaluation cache.
    ExportEvaluation {
        project_key: PublicKey,
        manifest: PathBuf,
        private_cache: PathBuf,
    },
    /// Export verified development prompts, without targets, from a cache holding the shards.
    ExportDevelopment {
        project_key: PublicKey,
        manifest: PathBuf,
        /// The dataset coordinator's artifact cache or a reproduced cache.
        cache: PathBuf,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    version: u16,
    evidence: serde_json::Value,
    training: Vec<SelectedRow>,
    development: Vec<SelectedRow>,
    evaluation: Vec<SelectedRow>,
}

#[derive(Deserialize)]
struct SelectionEvidence {
    sources: BTreeMap<String, SourcePin>,
    reference: Vec<u64>,
}

#[derive(Deserialize)]
struct SourcePin {
    sha256: Sha256,
    rows: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectedRow {
    source: Sha256,
    split: String,
    row: u64,
    question: String,
    answer: String,
}

#[derive(Serialize)]
struct Record<'a> {
    source: Sha256,
    split: &'a str,
    row: u64,
    question: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    answer: Option<&'a str>,
}

#[derive(Serialize)]
struct Label<'a> {
    source: Sha256,
    split: &'a str,
    row: u64,
    answer: &'a str,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Split {
    Training,
    Development,
    Evaluation,
}

#[derive(Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
struct Shard {
    split: Split,
    rows: Vec<u64>,
    input: ArtifactRef,
    output: ArtifactRef,
}

#[derive(Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u16,
    evidence: serde_json::Value,
    intake_sha256: Sha256,
    recipe: Recipe,
    tokenizer_sha256: Sha256,
    rows_per_shard: usize,
    max_shard_bytes: u64,
    max_record_bytes: usize,
    max_shard_rows: usize,
    training: Vec<u64>,
    development: Vec<u64>,
    evaluation: Vec<u64>,
    shards: Vec<Shard>,
    evaluation_labels: ArtifactRef,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    manifest: Manifest,
    signed: SignedDataset,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EvaluationRow {
    #[serde(rename(deserialize = "source", serialize = "source_sha256"))]
    pub(crate) source: Sha256,
    pub(crate) split: String,
    pub(crate) row: u64,
    pub(crate) prompt: String,
}

#[derive(Serialize)]
pub(crate) struct EvaluationExport {
    pub(crate) dataset: ArtifactRef,
    pub(crate) rows: Vec<EvaluationRow>,
}

struct Build {
    manifest: Manifest,
    shards: Vec<ShardBytes>,
    labels: Vec<u8>,
}

struct ShardBytes {
    input: Vec<u8>,
    output: Vec<u8>,
}

impl Command {
    pub(crate) fn run(self) -> Result<()> {
        match self {
            Self::Stage {
                sources,
                coordinator,
                key_file,
                generation,
                worker,
            } => {
                ensure!(
                    generation > 0,
                    "dataset catalog generation must be positive"
                );
                let build = sources.build()?;
                let catalog = SignedProject::sign(
                    Project {
                        generation,
                        workers: worker,
                        tasks: build.tasks(),
                    },
                    &read_key(&key_file)?,
                )?;
                ensure!(
                    serde_json::to_vec(&catalog)?.len() <= 1024 * 1024,
                    "catalog exceeds RPC size limit"
                );
                let cache = Cache::open(coordinator.join("artifacts"))?;
                for (shard, bytes) in build.shards() {
                    if shard.split != Split::Evaluation {
                        cache.import(shard.input, bytes.input.as_slice())?;
                    }
                }
                print_json(&catalog)
            }
            Self::Seal {
                sources,
                coordinator,
                key_file,
                private_cache,
                manifest,
            } => {
                let build = sources.build()?;
                let key = read_key(&key_file)?;
                let project = (&key).into();
                build.verify_completed(&coordinator, project)?;
                // Serving the coordinator grants workers access to catalog-bound inputs.
                // Keep evaluation artifacts on a separate, private path even during staging.
                let cache = Cache::open(&private_cache)?;
                ensure!(
                    private_cache.canonicalize()?
                        != coordinator.join("artifacts").canonicalize()?,
                    "evaluation cache must be separate from the coordinator cache"
                );
                build.store(&cache, true)?;
                let signed =
                    SignedDataset::sign(reference(&serde_json::to_vec(&build.manifest)?), &key);
                let envelope = Envelope {
                    manifest: build.manifest,
                    signed,
                };
                write_new_file(&manifest, |output| {
                    serde_json::to_writer_pretty(&mut *output, &envelope)?;
                    Ok(writeln!(output)?)
                })
            }
            Self::Reproduce {
                sources,
                project_key,
                manifest,
                cache,
            } => {
                let (mut envelope, _) = verify_manifest(&manifest, project_key)?;
                let build = sources.build()?;
                ensure!(
                    build.manifest == envelope.manifest,
                    "rebuilt dataset differs from the signed manifest"
                );
                build.store(&Cache::open(cache)?, false)?;
                envelope.manifest = build.manifest;
                print_json(&envelope)
            }
            Self::ExportEvaluation {
                project_key,
                manifest,
                private_cache,
            } => print_json(&export_evaluation(
                &manifest,
                project_key,
                &Cache::open(private_cache)?,
            )?),
            Self::ExportDevelopment {
                project_key,
                manifest,
                cache,
            } => print_json(&export_development(
                &manifest,
                project_key,
                &Cache::open(cache)?,
            )?),
        }
    }
}

fn verify_manifest(path: &Path, project_key: PublicKey) -> Result<(Envelope, ArtifactRef)> {
    let bytes = read_bounded(path)?;
    let mut envelope: Envelope =
        serde_json::from_slice(&bytes).with_context(|| format!("read {}", path.display()))?;
    envelope.manifest.evidence.sort_all_objects();
    envelope.signed.verify(project_key)?;
    ensure!(
        envelope.signed.body == reference(&serde_json::to_vec(&envelope.manifest)?),
        "dataset manifest body does not match its signature"
    );
    ensure!(
        envelope.manifest.version == VERSION && envelope.manifest.recipe == RECIPE,
        "unsupported dataset manifest version or recipe"
    );
    Ok((envelope, reference(&bytes)))
}

/// The file reference and tokenizer pin of a verified sealed dataset.
pub(crate) fn tokenizer_pin(path: &Path, project_key: PublicKey) -> Result<(ArtifactRef, Sha256)> {
    let (envelope, reference) = verify_manifest(path, project_key)?;
    Ok((reference, envelope.manifest.tokenizer_sha256))
}

pub(crate) fn training_shards(
    path: &Path,
    project_key: PublicKey,
) -> Result<(ArtifactRef, Vec<ArtifactRef>)> {
    let (envelope, dataset) = verify_manifest(path, project_key)?;
    let manifest = envelope.manifest;
    let mut selected = manifest.training;
    selected.sort_unstable();
    ensure!(
        selected.len() == 512 && selected.windows(2).all(|pair| pair[0] < pair[1]),
        "invalid training selection"
    );
    let mut covered = Vec::new();
    let mut refs = Vec::new();
    for shard in manifest
        .shards
        .into_iter()
        .filter(|s| s.split == Split::Training)
    {
        ensure!(
            shard.rows.len() == SHARD_ROWS,
            "invalid training shard row count"
        );
        covered.extend(shard.rows);
        refs.push(shard.output);
    }
    ensure!(
        covered == selected,
        "training shards differ from the signed selection"
    );
    Ok((dataset, refs))
}

/// One prepared shard line. Development lines carry a target; evaluation lines never do.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredRow {
    source: Sha256,
    split: String,
    row: u64,
    prompt: String,
    #[serde(default)]
    target: Option<String>,
}

impl Split {
    fn source(self) -> &'static str {
        match self {
            Self::Evaluation => "gsm1k-test",
            Self::Training | Self::Development => "gsm8k-train",
        }
    }
}

/// Read the selected rows of one held-out split in signed selection order.
fn read_split(
    path: &Path,
    project_key: PublicKey,
    cache: &Cache,
    split: Split,
) -> Result<(ArtifactRef, Vec<StoredRow>)> {
    let (envelope, dataset) = verify_manifest(path, project_key)?;
    let manifest = envelope.manifest;
    let evidence: SelectionEvidence = serde_json::from_value(manifest.evidence)?;
    let source = split.source();
    let pin = evidence.sources.get(source).context("missing source pin")?;
    let (selection, count) = match split {
        Split::Development => (manifest.development, 64),
        Split::Evaluation => (manifest.evaluation, 96),
        Split::Training => anyhow::bail!("training rows are not exported"),
    };
    ensure!(selection.len() == count, "invalid {split:?} selection size");
    if split == Split::Evaluation {
        ensure!(
            evidence.reference == selection[..12],
            "invalid signed reference subset"
        );
    }
    let mut rows = BTreeMap::new();
    for shard in manifest.shards.into_iter().filter(|s| s.split == split) {
        ensure!(
            shard.rows.len() == SHARD_ROWS && shard.output.size <= recipe::MAX_SHARD_BYTES,
            "invalid {split:?} shard size"
        );
        let mut bytes = Vec::new();
        cache.copy_verified(shard.output, &mut bytes)?;
        let text = std::str::from_utf8(&bytes)?
            .strip_suffix('\n')
            .context("shard is missing final newline")?;
        let lines: Vec<_> = text.split('\n').collect();
        ensure!(
            lines.len() == shard.rows.len(),
            "{split:?} shard row count differs"
        );
        for (line, expected) in lines.into_iter().zip(shard.rows) {
            let row: StoredRow = serde_json::from_str(line)?;
            ensure!(
                row.source == pin.sha256
                    && row.split == source
                    && row.row == expected
                    && row.row < pin.rows
                    && row.target.is_some() == (split == Split::Development),
                "{split:?} shard row differs from the signed selection"
            );
            ensure!(
                rows.insert(row.row, row).is_none(),
                "duplicate {split:?} row"
            );
        }
    }
    let ordered = selection
        .iter()
        .map(|id| {
            rows.remove(id)
                .with_context(|| format!("missing or duplicate selected {split:?} row"))
        })
        .collect::<Result<_>>()?;
    ensure!(rows.is_empty(), "unexpected {split:?} rows");
    Ok((dataset, ordered))
}

fn export_split(
    path: &Path,
    project_key: PublicKey,
    cache: &Cache,
    split: Split,
) -> Result<EvaluationExport> {
    let (dataset, rows) = read_split(path, project_key, cache, split)?;
    Ok(EvaluationExport {
        dataset,
        rows: rows
            .into_iter()
            .map(|r| EvaluationRow {
                source: r.source,
                split: r.split,
                row: r.row,
                prompt: r.prompt,
            })
            .collect(),
    })
}

pub(crate) fn export_evaluation(
    path: &Path,
    project_key: PublicKey,
    cache: &Cache,
) -> Result<EvaluationExport> {
    export_split(path, project_key, cache, Split::Evaluation)
}

/// Development prompts in signed selection order. Targets stay in the cache.
pub(crate) fn export_development(
    path: &Path,
    project_key: PublicKey,
    cache: &Cache,
) -> Result<EvaluationExport> {
    export_split(path, project_key, cache, Split::Development)
}

/// Canonical integer labels, which may be negative, parsed from development targets.
pub(crate) fn development_labels(
    path: &Path,
    project_key: PublicKey,
    cache: &Cache,
) -> Result<BTreeMap<u64, String>> {
    let (_, rows) = read_split(path, project_key, cache, Split::Development)?;
    let mut labels = BTreeMap::new();
    for row in rows {
        let value = row
            .target
            .as_deref()
            .and_then(|t| t.strip_suffix("<|im_end|>"))
            .and_then(|t| t.rsplit('\n').next())
            .and_then(|line| line.strip_prefix("FINAL: "))
            .filter(|v| v.parse::<i64>().is_ok_and(|n| n.to_string() == *v))
            .context("invalid development target")?;
        ensure!(
            labels.insert(row.row, value.to_owned()).is_none(),
            "duplicate development label"
        );
    }
    Ok(labels)
}

pub(crate) fn evaluation_labels(
    path: &Path,
    project_key: PublicKey,
    cache: &Cache,
) -> Result<BTreeMap<u64, String>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct StoredLabel {
        source: Sha256,
        split: String,
        row: u64,
        answer: String,
    }

    let (envelope, _) = verify_manifest(path, project_key)?;
    let manifest = envelope.manifest;
    let evidence: SelectionEvidence = serde_json::from_value(manifest.evidence)?;
    let pin = evidence
        .sources
        .get("gsm1k-test")
        .context("missing evaluation source pin")?;
    let selected: BTreeSet<_> = manifest.evaluation.into_iter().collect();
    ensure!(selected.len() == 96, "invalid evaluation selection");
    ensure!(
        manifest.evaluation_labels.size <= recipe::MAX_SHARD_BYTES,
        "evaluation labels exceed byte limit"
    );
    let mut bytes = Vec::new();
    cache.copy_verified(manifest.evaluation_labels, &mut bytes)?;
    let text = std::str::from_utf8(&bytes)?
        .strip_suffix('\n')
        .context("labels are missing final newline")?;
    let mut labels = BTreeMap::new();
    for line in text.split('\n') {
        let label: StoredLabel = serde_json::from_str(line)?;
        ensure!(
            label.source == pin.sha256
                && label.split == "gsm1k-test"
                && label.row < pin.rows
                && selected.contains(&label.row)
                && label
                    .answer
                    .parse::<i64>()
                    .is_ok_and(|n| n >= 0 && n.to_string() == label.answer),
            "invalid evaluation label"
        );
        ensure!(
            labels.insert(label.row, label.answer).is_none(),
            "duplicate evaluation label"
        );
    }
    ensure!(
        labels.len() == selected.len(),
        "incomplete evaluation labels"
    );
    Ok(labels)
}

impl Sources {
    fn build(&self) -> Result<Build> {
        let scratch = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let script = scratch.path().join("intake.py");
        let plan = scratch.path().join("plan.json");
        std::fs::write(&script, INTAKE)?;
        std::fs::write(scratch.path().join("requirements.txt"), REQUIREMENTS)?;
        let status = Process::new(&self.python)
            .arg("-I")
            .arg(script)
            .arg("--gsm8k-train")
            .arg(&self.gsm8k_train)
            .arg("--gsm8k-test")
            .arg(&self.gsm8k_test)
            .arg("--gsm1k-test")
            .arg(&self.gsm1k_test)
            .arg(&plan)
            .status()
            .context("run the approved offline dataset intake")?;
        ensure!(status.success(), "dataset intake exited with {status}");
        Build::from_plan(read_json(&plan)?, Sha256(Hasher::digest(INTAKE).into()))
    }
}

impl Build {
    fn from_plan(mut plan: Plan, intake_sha256: Sha256) -> Result<Self> {
        ensure!(
            plan.version == VERSION,
            "unsupported dataset intake version"
        );
        plan.evidence.sort_all_objects();
        let evidence: SelectionEvidence = serde_json::from_value(plan.evidence.clone())?;
        let mut seen = BTreeSet::new();
        let mut manifest = Manifest {
            version: VERSION,
            evidence: plan.evidence,
            intake_sha256,
            recipe: RECIPE,
            tokenizer_sha256: recipe::TOKENIZER_SHA256.parse()?,
            rows_per_shard: SHARD_ROWS,
            max_shard_bytes: recipe::MAX_SHARD_BYTES,
            max_record_bytes: recipe::MAX_RECORD_BYTES,
            max_shard_rows: recipe::MAX_ROWS,
            training: Vec::new(),
            development: Vec::new(),
            evaluation: Vec::new(),
            shards: Vec::new(),
            evaluation_labels: reference(&[]),
        };
        let mut shards = Vec::new();
        let mut labels = Vec::new();
        for (split, source, count, mut rows, selection) in [
            (
                Split::Training,
                "gsm8k-train",
                512,
                plan.training,
                &mut manifest.training,
            ),
            (
                Split::Development,
                "gsm8k-train",
                64,
                plan.development,
                &mut manifest.development,
            ),
            (
                Split::Evaluation,
                "gsm1k-test",
                96,
                plan.evaluation,
                &mut manifest.evaluation,
            ),
        ] {
            ensure!(rows.len() == count, "incorrect {split:?} selection size");
            let pin = evidence.sources.get(source).context("missing source pin")?;
            for row in &rows {
                ensure!(
                    row.source == pin.sha256 && row.split == source && row.row < pin.rows,
                    "invalid selected source identity"
                );
                ensure!(seen.insert((source, row.row)), "duplicate selected row");
                selection.push(row.row);
            }
            let evaluation = split == Split::Evaluation;
            if evaluation {
                ensure!(
                    evidence.reference == selection[..12],
                    "invalid reference subset"
                );
            }
            rows.sort_unstable_by_key(|row| row.row);
            for chunk in rows.chunks(SHARD_ROWS) {
                let mut input = Vec::new();
                for row in chunk {
                    json_line(
                        &mut input,
                        &Record {
                            source: row.source,
                            split: source,
                            row: row.row,
                            question: &row.question,
                            answer: (!evaluation).then_some(&row.answer),
                        },
                    )?;
                    if evaluation {
                        ensure!(
                            row.answer
                                .parse::<i64>()
                                .is_ok_and(|value| value >= 0 && value.to_string() == row.answer),
                            "noncanonical evaluation answer"
                        );
                        json_line(
                            &mut labels,
                            &Label {
                                source: row.source,
                                split: source,
                                row: row.row,
                                answer: &row.answer,
                            },
                        )?;
                    }
                }
                let output = recipe::preprocess(&input).with_context(|| {
                    format!(
                        "preprocess {split:?} starting at source row {}",
                        chunk[0].row
                    )
                })?;
                manifest.shards.push(Shard {
                    split,
                    rows: chunk.iter().map(|row| row.row).collect(),
                    input: reference(&input),
                    output: reference(&output),
                });
                shards.push(ShardBytes { input, output });
            }
        }
        manifest.evaluation_labels = reference(&labels);
        Ok(Self {
            manifest,
            shards,
            labels,
        })
    }

    fn shards(&self) -> impl Iterator<Item = (&Shard, &ShardBytes)> {
        self.manifest.shards.iter().zip(&self.shards)
    }

    fn tasks(&self) -> Vec<Task> {
        self.manifest
            .shards
            .iter()
            .filter(|shard| shard.split != Split::Evaluation)
            .enumerate()
            .map(|(id, shard)| Task {
                id: id as u64,
                input: shard.input,
                recipe: RECIPE,
            })
            .collect()
    }

    fn verify_completed(&self, coordinator: &Path, project: PublicKey) -> Result<()> {
        Coordinator::verify_recovery(coordinator, project)?;
        let coordinator = Coordinator::open(coordinator, project)?;
        let catalog = coordinator.project()?;
        let tasks = self.tasks();
        ensure!(
            catalog.project.tasks == tasks,
            "coordinator catalog differs from the reconstructed selection"
        );
        let accepted = coordinator.accepted_results()?;
        ensure!(
            accepted.len() == tasks.len(),
            "preprocessing batch is incomplete"
        );
        for result in accepted {
            let id = usize::try_from(result.result.task)?;
            ensure!(id < tasks.len(), "unexpected accepted task");
            ensure!(
                result.result.output == self.manifest.shards[id].output,
                "accepted shard differs from independently rebuilt shard {id}"
            );
        }
        Ok(())
    }

    fn store(&self, cache: &Cache, evaluation_only: bool) -> Result<()> {
        for (shard, bytes) in self.shards() {
            if !evaluation_only || shard.split == Split::Evaluation {
                cache.import(shard.input, bytes.input.as_slice())?;
                cache.import(shard.output, bytes.output.as_slice())?;
            }
        }
        cache.import(self.manifest.evaluation_labels, self.labels.as_slice())?;
        Ok(())
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_slice(&read_bounded(path)?).with_context(|| format!("read {}", path.display()))
}

fn read_bounded(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    ensure!(file.metadata()?.is_file(), "expected a regular file");
    let mut bytes = Vec::new();
    file.take(MAX_PLAN_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_PLAN_BYTES,
        "dataset file exceeds size limit"
    );
    Ok(bytes)
}

fn reference(bytes: &[u8]) -> ArtifactRef {
    ArtifactRef {
        digest: Digest(*blake3::hash(bytes).as_bytes()),
        size: bytes.len() as u64,
    }
}

fn json_line(output: &mut Vec<u8>, record: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *output, record)?;
    output.push(b'\n');
    Ok(())
}

/// Development label of a synthetic row. Some are negative.
#[cfg(test)]
pub(crate) fn synthetic_development_label(row: u64) -> String {
    (row as i64 % 5 - 2).to_string()
}

/// Synthetic signed dataset with evaluation and development rows, for report tests only.
#[cfg(test)]
pub(crate) fn synthetic_evaluation_fixture(
    path: &Path,
    key: &hydra_protocol::SigningKey,
    cache: &Cache,
) -> Result<EvaluationExport> {
    let source = Sha256([7; 32]);
    let train = Sha256([9; 32]);
    let rows: Vec<u64> = (0..96).collect();
    // Development selection order differs from source-row order.
    let development: Vec<u64> = (0..64).map(|i| 7000 - 3 * i).collect();
    let mut sorted = development.clone();
    sorted.sort_unstable();
    let mut labels = Vec::new();
    let mut shards = Vec::new();
    for chunk in rows.chunks(SHARD_ROWS) {
        let mut output = Vec::new();
        for &row in chunk {
            json_line(
                &mut output,
                &serde_json::json!({
                    "source": source,
                    "split": "gsm1k-test",
                    "row": row,
                    "prompt": hydra_protocol::inference::render_prompt(&format!("Question {row}?")),
                }),
            )?;
            json_line(
                &mut labels,
                &Label {
                    source,
                    split: "gsm1k-test",
                    row,
                    answer: "1",
                },
            )?;
        }
        let output_ref = cache.insert(output.as_slice())?;
        shards.push(Shard {
            split: Split::Evaluation,
            rows: chunk.to_vec(),
            input: output_ref,
            output: output_ref,
        });
    }
    for chunk in sorted.chunks(SHARD_ROWS) {
        let mut output = Vec::new();
        for &row in chunk {
            json_line(
                &mut output,
                &serde_json::json!({
                    "source": train,
                    "split": "gsm8k-train",
                    "row": row,
                    "prompt": hydra_protocol::inference::render_prompt(&format!("Train {row}?")),
                    "target": format!("work\nFINAL: {}<|im_end|>", synthetic_development_label(row)),
                }),
            )?;
        }
        let output_ref = cache.insert(output.as_slice())?;
        shards.push(Shard {
            split: Split::Development,
            rows: chunk.to_vec(),
            input: output_ref,
            output: output_ref,
        });
    }
    let labels_ref = cache.insert(labels.as_slice())?;
    let mut evidence = serde_json::json!({"sources":{"gsm1k-test":{"sha256":source,"rows":1205},"gsm8k-train":{"sha256":train,"rows":7473}},"reference":rows[..12]});
    evidence.sort_all_objects();
    let manifest = Manifest {
        version: VERSION,
        evidence,
        intake_sha256: Sha256([0; 32]),
        recipe: RECIPE,
        tokenizer_sha256: recipe::TOKENIZER_SHA256.parse()?,
        rows_per_shard: SHARD_ROWS,
        max_shard_bytes: recipe::MAX_SHARD_BYTES,
        max_record_bytes: recipe::MAX_RECORD_BYTES,
        max_shard_rows: recipe::MAX_ROWS,
        training: vec![],
        development,
        evaluation: rows,
        shards,
        evaluation_labels: labels_ref,
    };
    let signed = SignedDataset::sign(reference(&serde_json::to_vec(&manifest)?), key);
    let envelope = Envelope { manifest, signed };
    std::fs::write(path, serde_json::to_vec(&envelope)?)?;
    export_evaluation(path, key.into(), cache)
}
