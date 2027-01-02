//! Offline preparation of model-bound, paired evaluation catalogs.
mod candidate;
mod develop;
mod report;
use anyhow::{Context, Result, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::{
    ArtifactRef, Digest, Project, PublicKey, Recipe, Sha256, SignedProject, Task,
    evaluation::{EvaluationProtocol, SignedEvaluationProtocol},
    inference::{BackendProfile, EvaluationRecipe, EvaluationSource, ShardInput, render_prompt},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256 as Hasher};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(clap::Subcommand)]
pub(crate) enum Command {
    /// Sign or verify the fixed evaluation protocol for a sealed dataset.
    Protocol {
        #[command(subcommand)]
        command: ProtocolCommand,
    },
    /// Score development rows for the two seeds and lock the candidate selection.
    Develop {
        #[command(subcommand)]
        command: develop::Command,
    },
    /// Build, sign, and verify the candidate manifest.
    Candidate {
        #[command(subcommand)]
        command: candidate::Command,
    },
    /// Initialize one verified staged catalog for serving.
    Init {
        stage: PathBuf,
        project: PublicKey,
        coordinator: PathBuf,
        catalog: String,
    },
    /// Run the pinned parent and candidate on the single-host reference rows.
    Reference {
        stage: PathBuf,
        project: PublicKey,
        manifest: PathBuf,
        private_cache: PathBuf,
        #[arg(long, required = true, num_args = 6)]
        coordinators: Vec<PathBuf>,
        #[command(flatten)]
        development: develop::DevEvidence,
        #[command(flatten)]
        executor: super::executor::ExecutorOptions,
    },
    /// Build a canonical paired report from six completed coordinators.
    Report {
        stage: PathBuf,
        project: PublicKey,
        manifest: PathBuf,
        private_cache: PathBuf,
        #[arg(long, required = true, num_args = 6)]
        coordinators: Vec<PathBuf>,
        #[command(flatten)]
        development: develop::DevEvidence,
        #[command(flatten)]
        evidence: ReportEvidence,
    },
    /// Stage six signed catalogs without serving or activating them.
    Stage {
        project_key_file: PathBuf,
        manifest: PathBuf,
        private_cache: PathBuf,
        output_dir: PathBuf,
        #[arg(long)]
        parent: PathBuf,
        #[arg(long)]
        candidate: PathBuf,
        #[arg(long)]
        preflight: PathBuf,
        /// Project-signed evaluation protocol document.
        #[arg(long)]
        protocol: PathBuf,
        /// Selection record printed by `develop select`. Its model must be the candidate.
        #[arg(long)]
        selection: PathBuf,
        #[command(flatten)]
        development: develop::DevEvidence,
        /// Optional grant record to retain with the run.
        #[arg(long)]
        grant: Option<PathBuf>,
        /// JSON array of qualified, worker-specific backend and runner pins.
        #[arg(long)]
        profiles: PathBuf,
        #[arg(long, required = true, value_delimiter = ',')]
        workers: Vec<PublicKey>,
        #[arg(long)]
        generation: u64,
    },
}

#[derive(clap::Args, Default)]
pub(crate) struct ReportEvidence {
    /// Manifest of retained relay counter snapshots.
    #[arg(long)]
    pub(super) transfer_evidence: Option<PathBuf>,
    /// Retained observations from `evaluation reference`.
    #[arg(long)]
    pub(super) reference_evidence: Option<PathBuf>,
}

#[derive(clap::Subcommand)]
pub(crate) enum ProtocolCommand {
    /// Print the project-signed v1 protocol for the sealed dataset.
    Sign {
        project_key_file: PathBuf,
        manifest: PathBuf,
        private_cache: PathBuf,
    },
    /// Verify a signed protocol against the project key and sealed dataset.
    Verify {
        project: PublicKey,
        protocol: PathBuf,
        manifest: PathBuf,
        private_cache: PathBuf,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProtocolDocument {
    protocol: EvaluationProtocol,
    signed: SignedEvaluationProtocol,
}

/// Verify the signature, canonical body, v1 values, and dataset binding.
fn load_protocol(
    bytes: &[u8],
    project: PublicKey,
    dataset: ArtifactRef,
) -> Result<EvaluationProtocol> {
    let document: ProtocolDocument = serde_json::from_slice(bytes)?;
    document.signed.verify(project)?;
    ensure!(
        document.signed.body == ref_bytes(&serde_json::to_vec(&document.protocol)?),
        "protocol body differs from its signature"
    );
    document.protocol.validate()?;
    ensure!(
        document.protocol.dataset == dataset,
        "protocol is bound to a different dataset"
    );
    Ok(document.protocol)
}

/// Staged catalog names: three per model for the test run, two per seed for development.
pub(super) const CATALOG_NAMES: [&str; 10] = [
    "parent-0",
    "parent-1",
    "parent-2",
    "candidate-0",
    "candidate-1",
    "candidate-2",
    "seed-42-0",
    "seed-42-1",
    "seed-43-0",
    "seed-43-1",
];

/// Which signed run a stage, report or selection concerns.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Parent and candidate on the held-out test rows.
    Test,
    /// Seed 42 and seed 43 candidates on the development rows.
    Development,
}
impl Kind {
    /// Model names in catalog order. They name the signed catalogs and inventory entries.
    fn models(self) -> [&'static str; 2] {
        match self {
            Self::Test => ["parent", "candidate"],
            Self::Development => ["seed-42", "seed-43"],
        }
    }
    fn source(self) -> EvaluationSource {
        match self {
            Self::Test => EvaluationSource::Gsm1kTest,
            Self::Development => EvaluationSource::Gsm8kTrain,
        }
    }
    /// The preflight `split` value. Test preflights omit the field.
    fn split(self) -> Option<&'static str> {
        (self == Self::Development).then_some("development")
    }
    fn rows(self, protocol: &EvaluationProtocol) -> usize {
        match self {
            Self::Test => protocol.selection.test_rows as usize,
            Self::Development => protocol.selection.development_rows as usize,
        }
    }
    /// Catalogs per model. Each holds 32 rows.
    fn shards(self, protocol: &EvaluationProtocol) -> usize {
        self.rows(protocol) / 32
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FilePin {
    sha256: Sha256,
    size: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifacts {
    runner: FilePin,
    parent: FilePin,
    candidate: FilePin,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    context_tokens: u32,
    prompt_tokens: u32,
    generation_tokens: u32,
    threads: u32,
    gpu_layers: u32,
    temperature: u32,
    top_k: u32,
    seed: u32,
    stop_word: String,
    stream: bool,
    add_special: bool,
    parse_special: bool,
    parallel: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Count {
    token_count: u32,
    rejection: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    source_sha256: Sha256,
    split: String,
    row: u64,
    parent: Count,
    candidate: Count,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preflight {
    version: u32,
    /// Absent for the test comparison. `development` puts seed 42 in `parent` and seed 43 in `candidate`.
    #[serde(default)]
    split: Option<String>,
    dataset: ArtifactRef,
    verified_export_sha256: FilePin,
    artifacts: Artifacts,
    runner_version: String,
    settings: Settings,
    render: String,
    rows: Vec<Row>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    worker: PublicKey,
    backend: BackendProfile,
    runner_sha256: Sha256,
    runner_size: u64,
    threads: u32,
    gpu_layers: u32,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    artifact: ArtifactRef,
    sha256: Sha256,
}
/// The test run binding, version 3. A development binding has its own `kind` and fields.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    version: u32,
    dataset: ArtifactRef,
    protocol: ArtifactRef,
    /// The locked development selection record.
    selection: ArtifactRef,
    parent: Model,
    candidate: Model,
    preflight: ArtifactRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    grant: Option<ArtifactRef>,
    profiles: ArtifactRef,
    first_generation: u64,
    workers: Vec<PublicKey>,
    rows: Vec<u64>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InventoryEntry {
    model: String,
    generation: u64,
    rows: Vec<u64>,
    catalog: ArtifactRef,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    run: ArtifactRef,
    catalogs: Vec<InventoryEntry>,
}

fn bounded(path: &Path, max: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)
        .with_context(|| format!("open {}", path.display()))?
        .take(max + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty() && bytes.len() as u64 <= max,
        "empty or oversized input"
    );
    Ok(bytes)
}
fn sha(bytes: &[u8]) -> Sha256 {
    Sha256(Hasher::digest(bytes).into())
}
fn ref_bytes(bytes: &[u8]) -> ArtifactRef {
    ArtifactRef {
        digest: Digest(*blake3::hash(bytes).as_bytes()),
        size: bytes.len() as u64,
    }
}
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(bytes)?;
    Ok(())
}
fn pin_model(cache: &Cache, path: &Path, expected: &FilePin) -> Result<Model> {
    ensure!(
        expected.size > 0 && expected.size <= 16 * 1024 * 1024 * 1024,
        "model size out of bounds"
    );
    let mut f = File::open(path)?;
    let mut h = Hasher::new();
    let mut size = 0u64;
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        ensure!(size <= expected.size, "model length differs");
        h.update(&buf[..n]);
    }
    let digest = Sha256(h.finalize().into());
    ensure!(
        size == expected.size && digest == expected.sha256,
        "model differs from preflight"
    );
    let artifact = cache.insert(File::open(path)?)?;
    ensure!(artifact.size == size, "model changed during staging");
    cache.open_pinned(artifact, digest)?;
    Ok(Model {
        artifact,
        sha256: digest,
    })
}
fn prepare_rows(
    rows: &[crate::dataset::EvaluationRow],
    preflight_rows: &[Row],
    protocol: &EvaluationProtocol,
    count: usize,
) -> Result<Vec<ShardInput>> {
    ensure!(
        count > 0
            && count.is_multiple_of(32)
            && rows.len() == count
            && preflight_rows.len() == count,
        "wrong row count"
    );
    let prompt_limit = 1..=protocol.limits.prompt_tokens;
    let mut inputs = Vec::new();
    let empty = render_prompt("");
    let (prefix, suffix) = empty
        .split_once("<|im_end|>\n<|im_start|>assistant\n")
        .context("invalid render")?;
    for (r, p) in rows.iter().zip(preflight_rows) {
        ensure!(
            r.source == p.source_sha256
                && r.split == p.split
                && r.row == p.row
                && p.parent.rejection.is_none()
                && p.candidate.rejection.is_none()
                && prompt_limit.contains(&p.parent.token_count)
                && prompt_limit.contains(&p.candidate.token_count)
                && p.parent.token_count == p.candidate.token_count,
            "preflight row mismatch or rejection"
        );
        let question = r
            .prompt
            .strip_prefix(prefix)
            .and_then(|x| x.strip_suffix(&format!("<|im_end|>\n<|im_start|>assistant\n{suffix}")))
            .context("invalid rendered prompt")?;
        let input = ShardInput {
            row: u32::try_from(r.row)?,
            question: question.to_owned(),
        };
        input.validate_for_rows(kind_rows(r)?)?;
        ensure!(
            render_prompt(&input.question) == r.prompt,
            "prompt roundtrip failed"
        );
        inputs.push(input);
    }
    Ok(inputs)
}

/// Row-number domain of an exported row's source split.
fn kind_rows(row: &crate::dataset::EvaluationRow) -> Result<u32> {
    match row.split.as_str() {
        "gsm1k-test" => Ok(EvaluationSource::Gsm1kTest.rows()),
        "gsm8k-train" => Ok(EvaluationSource::Gsm8kTrain.rows()),
        _ => anyhow::bail!("unexpected row split"),
    }
}

fn validate_preflight(
    exported: &crate::dataset::EvaluationExport,
    pf: &Preflight,
    protocol: &EvaluationProtocol,
    kind: Kind,
) -> Result<Vec<ShardInput>> {
    let mut export_bytes = serde_json::to_vec_pretty(&exported)?;
    export_bytes.push(b'\n');
    ensure!(
        pf.version == 1
            && pf.split.as_deref() == kind.split()
            && pf.dataset == exported.dataset
            && pf.verified_export_sha256.size == export_bytes.len() as u64
            && pf.verified_export_sha256.sha256 == sha(&export_bytes),
        "preflight dataset/export/split mismatch"
    );
    let s = &pf.settings;
    let (limits, g, r) = (&protocol.limits, &protocol.generation, &protocol.rendering);
    let runner = format!(
        "build {}, commit {}",
        g.runner_release.trim_start_matches('b'),
        g.runner_revision
            .get(..7)
            .context("short runner revision")?
    );
    ensure!(
        s.context_tokens == limits.context_tokens
            && s.prompt_tokens == limits.prompt_tokens
            && s.generation_tokens == limits.completion_tokens
            && s.temperature == g.temperature
            && s.top_k == g.top_k
            && s.seed == g.seed
            && s.stop_word == r.stop_word
            && s.stream == g.stream
            && s.add_special == r.add_special
            && s.parse_special == r.parse_special
            && s.parallel == g.parallel
            && (1..=64).contains(&s.threads)
            && s.gpu_layers <= 256
            && pf.render == r.render_id
            && pf.runner_version.contains(&runner),
        "preflight settings differ from the signed protocol"
    );
    prepare_rows(&exported.rows, &pf.rows, protocol, kind.rows(protocol))
}

/// Verified inputs shared by test and development staging. Nothing is written yet.
struct Staged {
    kind: Kind,
    protocol: EvaluationProtocol,
    protocol_bytes: Vec<u8>,
    pf_bytes: Vec<u8>,
    pf: Preflight,
    profile_bytes: Vec<u8>,
    grant_bytes: Option<Vec<u8>>,
    inputs: Vec<ShardInput>,
}

/// Check the protocol, preflight, profiles and workers against the exported rows.
#[allow(clippy::too_many_arguments)]
fn validate_staging(
    kind: Kind,
    exported: &crate::dataset::EvaluationExport,
    project: PublicKey,
    protocol: &Path,
    preflight: &Path,
    grant: Option<&Path>,
    profiles: &Path,
    workers: &[PublicKey],
) -> Result<Staged> {
    let protocol_bytes = bounded(protocol, 1024 * 1024)?;
    let protocol = load_protocol(&protocol_bytes, project, exported.dataset)?;
    let pf_bytes = bounded(preflight, 1024 * 1024)?;
    let pf: Preflight = serde_json::from_slice(&pf_bytes)?;
    let inputs = validate_preflight(exported, &pf, &protocol, kind)?;
    let s = &pf.settings;
    ensure!(
        pf.artifacts.parent.sha256 != pf.artifacts.candidate.sha256,
        "the two models must differ"
    );
    let grant_bytes = grant.map(|path| bounded(path, 1024 * 1024)).transpose()?;
    let profile_bytes = bounded(profiles, 1024 * 1024)?;
    let declared: Vec<Profile> = serde_json::from_slice(&profile_bytes)?;
    ensure!(
        declared.len() == workers.len()
            && declared.iter().map(|p| p.worker).collect::<BTreeSet<_>>()
                == workers.iter().copied().collect(),
        "profiles must cover workers exactly"
    );
    ensure!(
        declared
            .iter()
            .all(|p| p.runner_size > 0 && (1..=64).contains(&p.threads) && p.gpu_layers <= 256),
        "invalid profile bounds"
    );
    ensure!(
        declared
            .iter()
            .any(|p| p.runner_sha256 == pf.artifacts.runner.sha256
                && p.runner_size == pf.artifacts.runner.size
                && p.threads == s.threads
                && p.gpu_layers == s.gpu_layers),
        "preflight runner absent from profiles"
    );
    ensure!(
        declared.iter().any(|p| p.backend != declared[0].backend),
        "need two hardware profiles"
    );
    Ok(Staged {
        kind,
        protocol,
        protocol_bytes,
        pf_bytes,
        pf,
        profile_bytes,
        grant_bytes,
        inputs,
    })
}

/// Cache references to the verified inputs that a run binding retains.
struct StagedRefs {
    protocol: ArtifactRef,
    preflight: ArtifactRef,
    grant: Option<ArtifactRef>,
    profiles: ArtifactRef,
}

/// Where and how to write one staged run.
struct StageTarget<'a> {
    key: &'a hydra_protocol::SigningKey,
    output_dir: PathBuf,
    /// GGUF paths in the preflight's `parent` and `candidate` slot order.
    models: [PathBuf; 2],
    workers: &'a [PublicKey],
    generation: u64,
}

/// Pin both models, write the run binding from `bind`, and sign the catalogs and inventory.
fn stage_run(
    staged: &Staged,
    target: StageTarget,
    bind: impl FnOnce(&Cache, &StagedRefs, [Model; 2]) -> Result<Vec<u8>>,
) -> Result<Inventory> {
    let StageTarget {
        key,
        output_dir: destination,
        models,
        workers,
        generation,
    } = target;
    ensure!(!destination.try_exists()?, "stage directory already exists");
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = tempfile::tempdir_in(parent)?;
    let output_dir = staging.path();
    let cache = Cache::open(output_dir.join("artifacts"))?;
    let models = [
        pin_model(&cache, &models[0], &staged.pf.artifacts.parent)?,
        pin_model(&cache, &models[1], &staged.pf.artifacts.candidate)?,
    ];
    let refs = StagedRefs {
        protocol: cache.insert(staged.protocol_bytes.as_slice())?,
        preflight: cache.insert(staged.pf_bytes.as_slice())?,
        grant: staged
            .grant_bytes
            .as_deref()
            .map(|bytes| cache.insert(bytes))
            .transpose()?,
        profiles: cache.insert(staged.profile_bytes.as_slice())?,
    };
    let binding_bytes = bind(&cache, &refs, models)?;
    let run = cache.insert(binding_bytes.as_slice())?;
    write_new(&output_dir.join("run.json"), &binding_bytes)?;
    let mut entries = Vec::new();
    let per_model = staged.inputs.len() / 32;
    for (model_index, (name, model)) in staged.kind.models().into_iter().zip(&models).enumerate() {
        for (shard, rows) in staged.inputs.chunks_exact(32).enumerate() {
            let generation = generation + (model_index * per_model + shard) as u64;
            let recipe = Recipe::ModelBoundEvalV1(Box::new(EvaluationRecipe {
                model: model.artifact,
                model_sha256: model.sha256,
                run,
                source: staged.kind.source(),
            }));
            let mut tasks = Vec::new();
            for row in rows {
                let bytes = serde_json::to_vec(row)?;
                let input = cache.insert(bytes.as_slice())?;
                tasks.push(Task {
                    id: row.row.into(),
                    input,
                    recipe: recipe.clone(),
                });
            }
            let catalog = SignedProject::sign_elastic(
                Project {
                    generation,
                    workers: workers.to_vec(),
                    tasks,
                },
                key,
            )?;
            let bytes = serde_json::to_vec(&catalog)?;
            ensure!(bytes.len() <= 1024 * 1024, "catalog exceeds RPC limit");
            let reference = cache.insert(bytes.as_slice())?;
            ensure!(reference == ref_bytes(&bytes), "catalog reference mismatch");
            write_new(&output_dir.join(format!("{name}-{shard}.json")), &bytes)?;
            entries.push(InventoryEntry {
                model: name.into(),
                generation,
                rows: rows.iter().map(|r| u64::from(r.row)).collect(),
                catalog: reference,
            });
        }
    }
    let inventory = Inventory {
        run,
        catalogs: entries,
    };
    write_new(
        &output_dir.join("inventory.json"),
        &serde_json::to_vec_pretty(&inventory)?,
    )?;
    fs::create_dir(&destination)?;
    if let Err(error) = fs::rename(output_dir, &destination) {
        let _ = fs::remove_dir(&destination);
        return Err(error).context("publish evaluation stage");
    }
    Ok(inventory)
}

fn ensure_workers(workers: &[PublicKey], generation: u64, catalogs: u64) -> Result<()> {
    ensure!(
        workers.len() >= 3
            && workers.iter().copied().collect::<BTreeSet<_>>().len() == workers.len(),
        "need at least three distinct workers"
    );
    ensure!(
        generation > 0 && generation.checked_add(catalogs - 1).is_some(),
        "invalid generation range"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn stage_export(
    exported: &crate::dataset::EvaluationExport,
    key: &hydra_protocol::SigningKey,
    manifest: &Path,
    development: &develop::DevEvidence,
    output_dir: PathBuf,
    parent: PathBuf,
    candidate: PathBuf,
    preflight: PathBuf,
    protocol: PathBuf,
    selection: PathBuf,
    grant: Option<PathBuf>,
    profiles: PathBuf,
    workers: Vec<PublicKey>,
    generation: u64,
) -> Result<Inventory> {
    let staged = validate_staging(
        Kind::Test,
        exported,
        key.into(),
        &protocol,
        &preflight,
        grant.as_deref(),
        &profiles,
        &workers,
    )?;
    // The test comparison starts only from a development selection that chose this candidate.
    let selection_bytes = bounded(&selection, 1024 * 1024)?;
    develop::verify_locked(
        &selection_bytes,
        &staged.protocol,
        ref_bytes(&staged.protocol_bytes),
        exported.dataset,
        staged.pf.artifacts.candidate.sha256,
        generation,
    )?;
    // The record must equal the one derived from the development evidence, not merely be
    // internally consistent.
    if let Some(matched_parent) =
        development.ensure_derives(key.into(), manifest, &selection_bytes)?
    {
        let parent = &staged.pf.artifacts.parent;
        ensure!(
            matched_parent == (parent.sha256, parent.size),
            "test parent differs from the matched development conversion"
        );
    }
    stage_run(
        &staged,
        StageTarget {
            key,
            output_dir,
            models: [parent, candidate],
            workers: &workers,
            generation,
        },
        |cache, refs, [parent, candidate]| {
            Ok(serde_json::to_vec(&Binding {
                version: 3,
                dataset: exported.dataset,
                protocol: refs.protocol,
                selection: cache.insert(selection_bytes.as_slice())?,
                parent,
                candidate,
                preflight: refs.preflight,
                grant: refs.grant,
                profiles: refs.profiles,
                first_generation: generation,
                workers: workers.clone(),
                rows: staged.inputs.iter().map(|r| u64::from(r.row)).collect(),
            })?)
        },
    )
}

impl Command {
    pub(crate) fn run(self) -> Result<()> {
        match self {
            Self::Init {
                stage,
                project,
                coordinator,
                catalog,
            } => super::initialize_evaluation(&stage, project, &coordinator, &catalog),
            Self::Reference {
                stage,
                project,
                manifest,
                private_cache,
                coordinators,
                development,
                executor,
            } => report::reference::run(
                stage,
                project,
                manifest,
                private_cache,
                coordinators,
                &development,
                executor,
            ),
            Self::Report {
                stage,
                project,
                manifest,
                private_cache,
                coordinators,
                development,
                evidence,
            } => report::run_with_evidence(
                stage,
                project,
                manifest,
                private_cache,
                coordinators,
                &development,
                &evidence,
            ),
            Self::Protocol { command } => command.run(),
            Self::Develop { command } => command.run(),
            Self::Candidate { command } => command.run(),
            Self::Stage {
                project_key_file,
                manifest,
                private_cache,
                output_dir,
                parent,
                candidate,
                preflight,
                protocol,
                selection,
                development,
                grant,
                profiles,
                workers,
                generation,
            } => {
                ensure_workers(&workers, generation, 6)?;
                let key = crate::read_key(&project_key_file)?;
                let exported = crate::dataset::export_evaluation(
                    &manifest,
                    (&key).into(),
                    &Cache::open(private_cache)?,
                )?;
                crate::print_json(&stage_export(
                    &exported,
                    &key,
                    &manifest,
                    &development,
                    output_dir,
                    parent,
                    candidate,
                    preflight,
                    protocol,
                    selection,
                    grant,
                    profiles,
                    workers,
                    generation,
                )?)
            }
        }
    }
}

/// Canonical signed document: compact JSON of the protocol and its envelope.
fn sign_protocol(
    exported: &crate::dataset::EvaluationExport,
    key: &hydra_protocol::SigningKey,
) -> Result<Vec<u8>> {
    let protocol = EvaluationProtocol::v1(exported.dataset);
    let signed = SignedEvaluationProtocol::sign(ref_bytes(&serde_json::to_vec(&protocol)?), key);
    let mut bytes = serde_json::to_vec(&ProtocolDocument { protocol, signed })?;
    bytes.push(b'\n');
    Ok(bytes)
}

impl ProtocolCommand {
    fn run(self) -> Result<()> {
        match self {
            Self::Sign {
                project_key_file,
                manifest,
                private_cache,
            } => {
                let key = crate::read_key(&project_key_file)?;
                let exported = crate::dataset::export_evaluation(
                    &manifest,
                    (&key).into(),
                    &Cache::open(private_cache)?,
                )?;
                std::io::stdout().write_all(&sign_protocol(&exported, &key)?)?;
                Ok(())
            }
            Self::Verify {
                project,
                protocol,
                manifest,
                private_cache,
            } => {
                let bytes = bounded(&protocol, 1024 * 1024)?;
                let exported = crate::dataset::export_evaluation(
                    &manifest,
                    project,
                    &Cache::open(private_cache)?,
                )?;
                load_protocol(&bytes, project, exported.dataset)?;
                #[derive(Serialize)]
                struct Summary {
                    protocol: ArtifactRef,
                    dataset: ArtifactRef,
                    version: u16,
                }
                crate::print_json(&Summary {
                    protocol: ref_bytes(&bytes),
                    dataset: exported.dataset,
                    version: 1,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn write_protocol(
        dir: &Path,
        name: &str,
        dataset: ArtifactRef,
        key: &hydra_protocol::SigningKey,
    ) -> PathBuf {
        let path = dir.join(name);
        let protocol = EvaluationProtocol::v1(dataset);
        let signed =
            SignedEvaluationProtocol::sign(ref_bytes(&serde_json::to_vec(&protocol).unwrap()), key);
        let document = ProtocolDocument { protocol, signed };
        fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        path
    }

    /// A preflight report for `export` with equal token counts for both model slots.
    pub(super) fn preflight_json(
        exported: &crate::dataset::EvaluationExport,
        runner: Sha256,
        slots: [&[u8]; 2],
        split: Option<&str>,
    ) -> serde_json::Value {
        use serde_json::json;
        let mut encoded = serde_json::to_vec_pretty(exported).unwrap();
        encoded.push(b'\n');
        let rows: Vec<_> = exported.rows.iter().map(|r| json!({"source_sha256":r.source,"split":r.split,"row":r.row,"parent":{"token_count":100,"rejection":null},"candidate":{"token_count":100,"rejection":null}})).collect();
        let mut pf = json!({"version":1,"dataset":exported.dataset,"verified_export_sha256":{"sha256":sha(&encoded),"size":encoded.len()},"artifacts":{"runner":{"sha256":runner,"size":20},"parent":{"sha256":sha(slots[0]),"size":slots[0].len()},"candidate":{"sha256":sha(slots[1]),"size":slots[1].len()}},"runner_version":"version: (build 13171, commit 88405c1)","settings":{"context_tokens":512,"prompt_tokens":320,"generation_tokens":192,"threads":2,"gpu_layers":0,"temperature":0,"top_k":1,"seed":42,"stop_word":"<|im_end|>","stream":false,"add_special":false,"parse_special":true,"parallel":1},"render":"hydra-phase2-chatml-v1","rows":rows});
        if let Some(split) = split {
            pf["split"] = json!(split);
        }
        pf
    }

    pub(super) fn profiles_json(workers: &[PublicKey], runner: Sha256) -> serde_json::Value {
        use serde_json::json;
        workers.iter().enumerate().map(|(i,worker)| json!({"worker":worker,"backend":if i==0 {"arm64_cpu"} else {"x86_64_cpu"},"runner_sha256":runner,"runner_size":20,"threads":2,"gpu_layers":0})).collect()
    }

    /// Initialize and fully serve each named catalog with three workers. `answer` gives the
    /// completion text for a catalog, row and worker index. Returns the coordinator directories.
    pub(super) fn serve(
        stage: &Path,
        dir: &Path,
        key: &hydra_protocol::SigningKey,
        workers: &[hydra_protocol::SigningKey],
        names: &[&str],
        runner: Sha256,
        answer: &dyn Fn(&str, u32, usize) -> String,
    ) -> Result<Vec<PathBuf>> {
        use crate::inference::{EvaluationExecution, Outcome};
        use hydra_protocol::{
            SignedResult, TaskResult,
            inference::{BackendProfile, ShardOutput, StopReason},
        };
        let project = PublicKey::from(key);
        let mut paths = Vec::new();
        for name in names {
            let path = dir.join(format!("coord-{name}"));
            crate::inference::initialize_evaluation(stage, project, &path, name)?;
            let coordinator = crate::Coordinator::open(&path, project)?;
            let output_cache = Cache::open(path.join("worker-cache"))?;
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
                                text: answer(name, assignment.task.id as u32, i),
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
        Ok(paths)
    }

    #[test]
    fn preserves_frozen_rows_and_rejects_incompatible_or_changed_prompts() {
        let source = Sha256([7; 32]);
        let rows: Vec<_> = (0..96)
            .map(|row| crate::dataset::EvaluationRow {
                source,
                split: "gsm1k-test".into(),
                row,
                prompt: render_prompt(&format!("Question {row}?")),
            })
            .collect();
        let mut preflight: Vec<_> = (0..96)
            .map(|row| Row {
                source_sha256: source,
                split: "gsm1k-test".into(),
                row,
                parent: Count {
                    token_count: 100,
                    rejection: None,
                },
                candidate: Count {
                    token_count: 100,
                    rejection: None,
                },
            })
            .collect();
        let protocol = EvaluationProtocol::v1(ref_bytes(b"synthetic dataset"));
        let inputs = prepare_rows(&rows, &preflight, &protocol, 96).unwrap();
        assert_eq!(inputs.len(), 96);
        assert_eq!(inputs[95].question, "Question 95?");
        preflight[5].parent.rejection = Some("prompt_exceeds_limit".into());
        assert!(prepare_rows(&rows, &preflight, &protocol, 96).is_err());
        preflight[5].parent.rejection = None;
        preflight[5].row = 7;
        assert!(prepare_rows(&rows, &preflight, &protocol, 96).is_err());
    }
    #[test]
    fn stages_six_signed_catalogs_from_synthetic_export_and_rejects_bad_preflight() {
        use serde_json::json;
        let f = develop::tests::Fixture::new();
        let locked = f.locked();
        let (record, evidence) = (&locked.record, &locked.evidence);
        let exported = &f.test_export;
        let inventory = f
            .stage_test("staged", b"seed 42 bytes", 5, record, evidence)
            .unwrap();
        let output = f.path("staged");
        assert_eq!(inventory.catalogs.len(), 6);
        let binding: serde_json::Value =
            serde_json::from_slice(&fs::read(output.join("run.json")).unwrap()).unwrap();
        assert!(binding.get("grant").is_none());
        assert_eq!(binding["version"], 3);
        assert_eq!(
            serde_json::to_value(ref_bytes(&fs::read(record).unwrap())).unwrap(),
            binding["selection"]
        );
        assert_eq!(
            serde_json::to_value(ref_bytes(&fs::read(&f.protocol).unwrap())).unwrap(),
            binding["protocol"]
        );
        for (offset, name) in [
            "parent-0",
            "parent-1",
            "parent-2",
            "candidate-0",
            "candidate-1",
            "candidate-2",
        ]
        .iter()
        .enumerate()
        {
            let catalog: SignedProject =
                serde_json::from_slice(&fs::read(output.join(format!("{name}.json"))).unwrap())
                    .unwrap();
            catalog.verify(f.project).unwrap();
            assert_eq!(catalog.project.generation, offset as u64 + 5);
            assert_eq!(catalog.project.tasks.len(), 32);
        }
        // Stage with a changed preflight or protocol.
        let stage = |name: &str, preflight: &Path, protocol: &Path| {
            stage_export(
                exported,
                &f.key,
                &f.manifest,
                evidence,
                f.path(name),
                f.write("parent", b"parent bytes"),
                f.write("candidate", b"seed 42 bytes"),
                preflight.to_owned(),
                protocol.to_owned(),
                record.clone(),
                None,
                f.profiles.clone(),
                f.worker_keys.clone(),
                5,
            )
        };
        let preflight = f.test_preflight("good-preflight", b"seed 42 bytes");
        let staged = validate_staging(
            Kind::Test,
            exported,
            f.project,
            &f.protocol,
            &preflight,
            None,
            &f.profiles,
            &f.worker_keys,
        )
        .unwrap();
        let failed_output = f.path("failed-binding");
        let error = stage_run(
            &staged,
            StageTarget {
                key: &f.key,
                output_dir: failed_output.clone(),
                models: [
                    f.write("failed-parent", b"parent bytes"),
                    f.write("failed-candidate", b"seed 42 bytes"),
                ],
                workers: &f.worker_keys,
                generation: 5,
            },
            |_, _, _| anyhow::bail!("test binding rejected"),
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("test binding rejected"));
        assert!(!failed_output.exists());
        let mut pf: serde_json::Value =
            serde_json::from_slice(&fs::read(&preflight).unwrap()).unwrap();
        let bad_pf = f.path("bad-preflight");
        pf["rows"][0]["candidate"]["token_count"] = json!(101);
        fs::write(&bad_pf, serde_json::to_vec(&pf).unwrap()).unwrap();
        assert!(stage("bad", &bad_pf, &f.protocol).is_err());
        // Preflight settings must equal the signed protocol.
        pf["rows"][0]["candidate"]["token_count"] = json!(100);
        pf["settings"]["generation_tokens"] = json!(191);
        fs::write(&bad_pf, serde_json::to_vec(&pf).unwrap()).unwrap();
        let err = stage("bad-settings", &bad_pf, &f.protocol).err().unwrap();
        assert!(err.to_string().contains("signed protocol"), "{err}");
        // A protocol signed by another key is rejected.
        let other = hydra_protocol::SigningKey::from_bytes(&[41; 32]);
        let foreign = write_protocol(f.dir.path(), "foreign", exported.dataset, &other);
        assert!(stage("bad-signer", &preflight, &foreign).is_err());
        // A protocol for another dataset is rejected.
        let elsewhere = write_protocol(f.dir.path(), "elsewhere", ref_bytes(b"other"), &f.key);
        let err = stage("bad-dataset", &preflight, &elsewhere).err().unwrap();
        assert!(err.to_string().contains("different dataset"), "{err}");
        // A changed body fails even with the original signature.
        let mut document: serde_json::Value =
            serde_json::from_slice(&fs::read(&f.protocol).unwrap()).unwrap();
        document["protocol"]["reporting"]["bootstrap_resamples"] = json!(1);
        let tampered = f.path("tampered");
        fs::write(&tampered, serde_json::to_vec(&document).unwrap()).unwrap();
        assert!(stage("bad-body", &preflight, &tampered).is_err());
    }
    #[test]
    fn protocol_signing_is_deterministic_and_verifies() {
        let key = hydra_protocol::SigningKey::from_bytes(&[40; 32]);
        let exported = crate::dataset::EvaluationExport {
            dataset: ref_bytes(b"synthetic dataset"),
            rows: vec![],
        };
        let first = sign_protocol(&exported, &key).unwrap();
        assert_eq!(first, sign_protocol(&exported, &key).unwrap());
        let project = PublicKey::from(&key);
        let protocol = load_protocol(&first, project, exported.dataset).unwrap();
        assert_eq!(protocol, EvaluationProtocol::v1(exported.dataset));
        assert!(load_protocol(&first, project, ref_bytes(b"x")).is_err());
    }
}
