//! Offline preparation of model-bound, paired evaluation catalogs.
mod report;
use anyhow::{Context, Result, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::{
    ArtifactRef, Digest, Project, PublicKey, Recipe, Sha256, SignedProject, Task,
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
    /// Initialize one verified staged catalog for serving.
    Init {
        stage: PathBuf,
        project: PublicKey,
        coordinator: PathBuf,
        catalog: String,
    },
    /// Build a canonical paired report from six completed coordinators.
    Report {
        stage: PathBuf,
        project: PublicKey,
        manifest: PathBuf,
        private_cache: PathBuf,
        #[arg(long, required = true, num_args = 6)]
        coordinators: Vec<PathBuf>,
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
#[derive(Serialize)]
struct Model {
    artifact: ArtifactRef,
    sha256: Sha256,
}
#[derive(Serialize)]
struct Binding {
    version: u32,
    dataset: ArtifactRef,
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
#[derive(Serialize)]
struct InventoryEntry {
    model: &'static str,
    generation: u64,
    rows: Vec<u64>,
    catalog: ArtifactRef,
}
#[derive(Serialize)]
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
) -> Result<Vec<ShardInput>> {
    ensure!(
        rows.len() == 96 && preflight_rows.len() == 96,
        "wrong row count"
    );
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
                && (1..=320).contains(&p.parent.token_count)
                && (1..=320).contains(&p.candidate.token_count)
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
        input.validate()?;
        ensure!(
            render_prompt(&input.question) == r.prompt,
            "prompt roundtrip failed"
        );
        inputs.push(input);
    }
    Ok(inputs)
}

fn validate_preflight(
    exported: &crate::dataset::EvaluationExport,
    pf: &Preflight,
) -> Result<Vec<ShardInput>> {
    let mut export_bytes = serde_json::to_vec_pretty(&exported)?;
    export_bytes.push(b'\n');
    ensure!(
        pf.version == 1
            && pf.dataset == exported.dataset
            && pf.verified_export_sha256.size == export_bytes.len() as u64
            && pf.verified_export_sha256.sha256 == sha(&export_bytes),
        "preflight dataset/export mismatch"
    );
    let s = &pf.settings;
    ensure!(
        s.context_tokens == 512
            && s.prompt_tokens == 320
            && s.generation_tokens == 192
            && s.temperature == 0
            && s.top_k == 1
            && s.seed == 42
            && s.stop_word == "<|im_end|>"
            && !s.stream
            && !s.add_special
            && s.parse_special
            && s.parallel == 1
            && (1..=64).contains(&s.threads)
            && s.gpu_layers <= 256
            && pf.render == "hydra-phase2-chatml-v1"
            && pf.runner_version.contains("build 13171, commit 88405c1"),
        "unsupported preflight settings"
    );
    prepare_rows(&exported.rows, &pf.rows)
}

#[allow(clippy::too_many_arguments)]
fn stage_export(
    exported: &crate::dataset::EvaluationExport,
    key: &hydra_protocol::SigningKey,
    output_dir: PathBuf,
    parent: PathBuf,
    candidate: PathBuf,
    preflight: PathBuf,
    grant: Option<PathBuf>,
    profiles: PathBuf,
    workers: Vec<PublicKey>,
    generation: u64,
) -> Result<Inventory> {
    let pf_bytes = bounded(&preflight, 1024 * 1024)?;
    let pf: Preflight = serde_json::from_slice(&pf_bytes)?;
    let inputs = validate_preflight(exported, &pf)?;
    let s = &pf.settings;
    ensure!(
        pf.artifacts.parent.sha256 != pf.artifacts.candidate.sha256,
        "parent and candidate models must differ"
    );
    let grant_bytes = grant
        .as_deref()
        .map(|path| bounded(path, 1024 * 1024))
        .transpose()?;
    let profile_bytes = bounded(&profiles, 1024 * 1024)?;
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
    fs::create_dir(&output_dir)?;
    let cache = Cache::open(output_dir.join("artifacts"))?;
    let parent = pin_model(&cache, &parent, &pf.artifacts.parent)?;
    let candidate = pin_model(&cache, &candidate, &pf.artifacts.candidate)?;
    let pf_ref = cache.insert(pf_bytes.as_slice())?;
    let grant_ref = grant_bytes
        .as_deref()
        .map(|bytes| cache.insert(bytes))
        .transpose()?;
    let profiles_ref = cache.insert(profile_bytes.as_slice())?;
    let binding = Binding {
        version: 1,
        dataset: exported.dataset,
        parent,
        candidate,
        preflight: pf_ref,
        grant: grant_ref,
        profiles: profiles_ref,
        first_generation: generation,
        workers: workers.clone(),
        rows: inputs.iter().map(|r| u64::from(r.row)).collect(),
    };
    let binding_bytes = serde_json::to_vec(&binding)?;
    let run = cache.insert(binding_bytes.as_slice())?;
    write_new(&output_dir.join("run.json"), &binding_bytes)?;
    let mut entries = Vec::new();
    for (model_index, (name, model)) in [
        ("parent", &binding.parent),
        ("candidate", &binding.candidate),
    ]
    .into_iter()
    .enumerate()
    {
        for (shard, rows) in inputs.chunks_exact(32).enumerate() {
            let generation = generation + (model_index * 3 + shard) as u64;
            let recipe = Recipe::ModelBoundEvalV1(Box::new(EvaluationRecipe {
                model: model.artifact,
                model_sha256: model.sha256,
                run,
                source: EvaluationSource::Gsm1kTest,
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
                    workers: workers.clone(),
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
                model: name,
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
    Ok(inventory)
}

impl Command {
    pub(crate) fn run(self) -> Result<()> {
        let Self::Stage {
            project_key_file,
            manifest,
            private_cache,
            output_dir,
            parent,
            candidate,
            preflight,
            grant,
            profiles,
            workers,
            generation,
        } = self
        else {
            if let Self::Init {
                stage,
                project,
                coordinator,
                catalog,
            } = self
            {
                return super::initialize_evaluation(&stage, project, &coordinator, &catalog);
            }
            if let Self::Report {
                stage,
                project,
                manifest,
                private_cache,
                coordinators,
            } = self
            {
                return report::run(stage, project, manifest, private_cache, coordinators);
            }
            unreachable!();
        };
        ensure!(
            workers.len() >= 3
                && workers.iter().copied().collect::<BTreeSet<_>>().len() == workers.len(),
            "need at least three distinct workers"
        );
        ensure!(
            generation > 0 && generation.checked_add(5).is_some(),
            "invalid generation range"
        );
        let key = crate::read_key(&project_key_file)?;
        let exported = crate::dataset::export_evaluation(
            &manifest,
            (&key).into(),
            &Cache::open(private_cache)?,
        )?;
        crate::print_json(&stage_export(
            &exported, &key, output_dir, parent, candidate, preflight, grant, profiles, workers,
            generation,
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let inputs = prepare_rows(&rows, &preflight).unwrap();
        assert_eq!(inputs.len(), 96);
        assert_eq!(inputs[95].question, "Question 95?");
        preflight[5].parent.rejection = Some("prompt_exceeds_limit".into());
        assert!(prepare_rows(&rows, &preflight).is_err());
        preflight[5].parent.rejection = None;
        preflight[5].row = 7;
        assert!(prepare_rows(&rows, &preflight).is_err());
    }
    #[test]
    fn stages_six_signed_catalogs_from_synthetic_export_and_rejects_bad_preflight() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let key = hydra_protocol::SigningKey::from_bytes(&[40; 32]);
        let workers: Vec<PublicKey> = (1..=3)
            .map(|n| (&hydra_protocol::SigningKey::from_bytes(&[n; 32])).into())
            .collect();
        let source = Sha256([7; 32]);
        let exported = crate::dataset::EvaluationExport {
            dataset: ref_bytes(b"synthetic dataset"),
            rows: (0..96)
                .map(|row| crate::dataset::EvaluationRow {
                    source,
                    split: "gsm1k-test".into(),
                    row,
                    prompt: render_prompt(&format!("Question {row}?")),
                })
                .collect(),
        };
        let mut encoded = serde_json::to_vec_pretty(&exported).unwrap();
        encoded.push(b'\n');
        let parent = dir.path().join("parent");
        let candidate = dir.path().join("candidate");
        fs::write(&parent, b"parent bytes").unwrap();
        fs::write(&candidate, b"candidate bytes").unwrap();
        let profiles = dir.path().join("profiles");
        let runner = Sha256([8; 32]);
        let profiles_json: Vec<_> = workers.iter().enumerate().map(|(i,worker)| json!({"worker":worker,"backend":if i==0 {"arm64_cpu"} else {"x86_64_cpu"},"runner_sha256":runner,"runner_size":20,"threads":2,"gpu_layers":0})).collect();
        fs::write(&profiles, serde_json::to_vec(&profiles_json).unwrap()).unwrap();
        let rows: Vec<_> = exported.rows.iter().map(|r| json!({"source_sha256":r.source,"split":r.split,"row":r.row,"parent":{"token_count":100,"rejection":null},"candidate":{"token_count":100,"rejection":null}})).collect();
        let mut pf = json!({"version":1,"dataset":exported.dataset,"verified_export_sha256":{"sha256":sha(&encoded),"size":encoded.len()},"artifacts":{"runner":{"sha256":runner,"size":20},"parent":{"sha256":sha(b"parent bytes"),"size":12},"candidate":{"sha256":sha(b"candidate bytes"),"size":15}},"runner_version":"version: (build 13171, commit 88405c1)","settings":{"context_tokens":512,"prompt_tokens":320,"generation_tokens":192,"threads":2,"gpu_layers":0,"temperature":0,"top_k":1,"seed":42,"stop_word":"<|im_end|>","stream":false,"add_special":false,"parse_special":true,"parallel":1},"render":"hydra-phase2-chatml-v1","rows":rows});
        let preflight = dir.path().join("preflight");
        fs::write(&preflight, serde_json::to_vec(&pf).unwrap()).unwrap();
        let output = dir.path().join("staged");
        stage_export(
            &exported,
            &key,
            output.clone(),
            parent.clone(),
            candidate.clone(),
            preflight.clone(),
            None,
            profiles.clone(),
            workers.clone(),
            1,
        )
        .unwrap();
        let binding: serde_json::Value =
            serde_json::from_slice(&fs::read(output.join("run.json")).unwrap()).unwrap();
        assert!(binding.get("grant").is_none());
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
            catalog.verify((&key).into()).unwrap();
            assert_eq!(catalog.project.generation, offset as u64 + 1);
            assert_eq!(catalog.project.tasks.len(), 32);
        }
        pf["rows"][0]["candidate"]["token_count"] = json!(101);
        fs::write(&preflight, serde_json::to_vec(&pf).unwrap()).unwrap();
        assert!(
            stage_export(
                &exported,
                &key,
                dir.path().join("bad"),
                parent,
                candidate,
                preflight,
                None,
                profiles,
                workers,
                1
            )
            .is_err()
        );
    }
}
