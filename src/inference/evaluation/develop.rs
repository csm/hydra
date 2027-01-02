//! Development-row scoring and deterministic candidate selection.
//!
//! The two seeded candidates run on the 64 development rows through the same pinned pipeline as
//! the test comparison. The selection record carries the scores. The test stage and the test
//! report accept only a record that names their candidate.
pub(super) mod lineage;

use super::{
    Inventory, Kind, Model, StageTarget, ensure_workers, report, stage_run, validate_staging,
};
use anyhow::{Context, Result, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::{ArtifactRef, PublicKey, Sha256, evaluation::EvaluationProtocol};
use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, collections::BTreeSet, io::Write, path::PathBuf};

#[derive(clap::Subcommand)]
pub(crate) enum Command {
    /// Initialize one verified staged development catalog for serving.
    Init {
        stage: PathBuf,
        project: PublicKey,
        coordinator: PathBuf,
        /// One of seed-42-0, seed-42-1, seed-43-0, or seed-43-1.
        catalog: String,
    },
    /// Stage four signed development catalogs without serving or activating them.
    Stage {
        project_key_file: PathBuf,
        manifest: PathBuf,
        /// The dataset coordinator's artifact cache or a reproduced cache with the shards.
        cache: PathBuf,
        output_dir: PathBuf,
        /// Project-signed evaluation protocol document.
        #[arg(long)]
        protocol: PathBuf,
        #[arg(long)]
        seed_42: PathBuf,
        #[arg(long)]
        seed_43: PathBuf,
        /// Coordinator containing both committed training results.
        #[arg(long)]
        training_coordinator: PathBuf,
        #[arg(long, required = true, num_args = 2)]
        merge_records: Vec<PathBuf>,
        #[arg(long, required = true, num_args = 2)]
        conversion_records: Vec<PathBuf>,
        /// Preflight report made with `--split development`.
        #[arg(long)]
        preflight: PathBuf,
        /// JSON array of qualified, worker-specific backend and runner pins.
        #[arg(long)]
        profiles: PathBuf,
        #[arg(long, required = true, value_delimiter = ',')]
        workers: Vec<PublicKey>,
        #[arg(long)]
        generation: u64,
    },
    /// Verify retained training and conversion evidence against a completed development run.
    VerifyLineage {
        stage: PathBuf,
        project: PublicKey,
        manifest: PathBuf,
        cache: PathBuf,
        #[arg(long, required = true, num_args = 4)]
        coordinators: Vec<PathBuf>,
        #[arg(long)]
        training_coordinator: PathBuf,
        #[arg(long, required = true, num_args = 2)]
        merge_records: Vec<PathBuf>,
        #[arg(long, required = true, num_args = 2)]
        conversion_records: Vec<PathBuf>,
    },
    /// Print the canonical selection record from four completed coordinators.
    Select {
        stage: PathBuf,
        project: PublicKey,
        manifest: PathBuf,
        cache: PathBuf,
        #[arg(long, required = true, num_args = 4)]
        coordinators: Vec<PathBuf>,
    },
}

impl Command {
    pub(crate) fn run(self) -> Result<()> {
        match self {
            Self::Init {
                stage,
                project,
                coordinator,
                catalog,
            } => {
                ensure!(
                    catalog.starts_with("seed-"),
                    "not a development catalog name"
                );
                crate::inference::initialize_evaluation(&stage, project, &coordinator, &catalog)
            }
            Self::Stage {
                project_key_file,
                manifest,
                cache,
                output_dir,
                protocol,
                seed_42,
                seed_43,
                training_coordinator,
                merge_records,
                conversion_records,
                preflight,
                profiles,
                workers,
                generation,
            } => {
                ensure_workers(&workers, generation, 4)?;
                let key = crate::read_key(&project_key_file)?;
                let exported = crate::dataset::export_development(
                    &manifest,
                    (&key).into(),
                    &Cache::open(cache)?,
                )?;
                crate::print_json(&stage_develop(
                    &exported,
                    &key,
                    output_dir,
                    seed_42,
                    seed_43,
                    preflight,
                    protocol,
                    profiles,
                    workers,
                    generation,
                    Some((&training_coordinator, &merge_records, &conversion_records)),
                )?)
            }
            Self::VerifyLineage {
                stage,
                project,
                manifest,
                cache,
                coordinators,
                training_coordinator,
                merge_records,
                conversion_records,
            } => {
                let verified = report::verify_run(
                    Kind::Development,
                    &stage,
                    project,
                    &manifest,
                    &cache,
                    &coordinators,
                    None,
                )?;
                ensure!(
                    merge_records.len() == 2 && conversion_records.len() == 2,
                    "two records required in seed order"
                );
                ensure!(
                    stage.join("artifacts").is_dir(),
                    "development stage cache is missing"
                );
                let stage_cache = Cache::open(stage.join("artifacts"))?;
                for model in verified.models {
                    stage_cache.open_pinned(model.artifact, model.sha256)?;
                }
                ensure!(
                    verified.run.size > 0 && verified.run.size <= 1024 * 1024,
                    "run artifact outside bounds"
                );
                let mut bytes = Vec::new();
                stage_cache.copy_verified(verified.run, &mut bytes)?;
                let binding: Binding = serde_json::from_slice(&bytes)?;
                let lineage = lineage::verify(
                    &training_coordinator,
                    project,
                    binding.dataset,
                    verified.models,
                    [merge_records[0].as_path(), merge_records[1].as_path()],
                    [
                        conversion_records[0].as_path(),
                        conversion_records[1].as_path(),
                    ],
                )?;
                binding.verified_lineage(&stage_cache)?;
                if let Some(reference) = binding.lineage {
                    let mut stored = Vec::new();
                    stage_cache.copy_verified(reference, &mut stored)?;
                    ensure!(
                        stored == serde_json::to_vec(&lineage)?,
                        "signed lineage differs from retained evidence"
                    );
                }
                crate::print_json(
                    &serde_json::json!({"development_run": verified.run, "lineage": lineage}),
                )
            }
            Self::Select {
                stage,
                project,
                manifest,
                cache,
                coordinators,
            } => {
                let selection = select(stage, project, manifest, cache, coordinators)?;
                std::io::stdout().write_all(&selection.canonical()?)?;
                Ok(())
            }
        }
    }
}

/// The retained development evidence that a test stage or report re-derives the selection from.
#[derive(clap::Args, Clone)]
pub(crate) struct DevEvidence {
    /// Development stage directory.
    #[arg(long)]
    pub(super) development_stage: PathBuf,
    /// Cache that holds the development shards: the dataset coordinator's artifact cache
    /// or a reproduced cache. It may differ from the private evaluation cache.
    #[arg(long)]
    pub(super) development_cache: PathBuf,
    #[arg(long, required = true, num_args = 4)]
    pub(super) development_coordinators: Vec<PathBuf>,
}

impl DevEvidence {
    /// Re-run `select` and require the stored record to equal the derived bytes exactly.
    pub(super) fn ensure_derives(
        &self,
        project: PublicKey,
        manifest: &std::path::Path,
        record: &[u8],
    ) -> Result<Option<(Sha256, u64)>> {
        let derived = select(
            self.development_stage.clone(),
            project,
            manifest.to_owned(),
            self.development_cache.clone(),
            self.development_coordinators.clone(),
        )?;
        ensure!(
            derived.canonical()? == record,
            "selection record differs from the record derived from the development evidence"
        );
        let (_, lineage) = self.load_run(derived.run)?;
        Ok(lineage.map(|lineage| lineage.parent()))
    }

    /// The selection derived from this evidence, with the signed lineage of its run.
    pub(super) fn signed_lineage(
        &self,
        project: PublicKey,
        manifest: &std::path::Path,
    ) -> Result<(Selection, Binding, lineage::Lineage)> {
        let selection = select(
            self.development_stage.clone(),
            project,
            manifest.to_owned(),
            self.development_cache.clone(),
            self.development_coordinators.clone(),
        )?;
        let (binding, lineage) = self.load_run(selection.run)?;
        let lineage = lineage.context(
            "development run has no signed lineage (v1); a candidate needs a v2 development run",
        )?;
        Ok((selection, binding, lineage))
    }

    fn load_run(&self, run: ArtifactRef) -> Result<(Binding, Option<lineage::Lineage>)> {
        ensure!(
            run.size > 0 && run.size <= 1024 * 1024,
            "development run outside bounds"
        );
        let cache = Cache::open(self.development_stage.join("artifacts"))?;
        let mut bytes = Vec::new();
        cache.copy_verified(run, &mut bytes)?;
        let binding: Binding = serde_json::from_slice(&bytes)?;
        let lineage = binding.verified_lineage(&cache)?;
        Ok((binding, lineage))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum BindingKind {
    Development,
}

/// The development run binding. It has its own `kind` and fields, so a test run can never
/// parse as one, nor the reverse.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub kind: BindingKind,
    pub version: u32,
    pub dataset: ArtifactRef,
    pub protocol: ArtifactRef,
    pub seed_42: Model,
    pub seed_43: Model,
    pub preflight: ArtifactRef,
    pub profiles: ArtifactRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage: Option<ArtifactRef>,
    pub first_generation: u64,
    pub workers: Vec<PublicKey>,
    pub rows: Vec<u64>,
}

impl Binding {
    pub(super) fn verified_lineage(&self, cache: &Cache) -> Result<Option<lineage::Lineage>> {
        match (self.version, self.lineage) {
            (1, None) => Ok(None),
            (2, Some(reference)) => {
                ensure!(
                    reference.size > 0 && reference.size <= 1024 * 1024,
                    "lineage artifact outside bounds"
                );
                let mut bytes = Vec::new();
                cache.copy_verified(reference, &mut bytes)?;
                let lineage: lineage::Lineage = serde_json::from_slice(&bytes)?;
                ensure!(
                    serde_json::to_vec(&lineage)? == bytes,
                    "noncanonical lineage artifact"
                );
                lineage.validate(self.dataset, [self.seed_42, self.seed_43])?;
                Ok(Some(lineage))
            }
            _ => anyhow::bail!("unsupported development binding version or lineage"),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stage_develop(
    exported: &crate::dataset::EvaluationExport,
    key: &hydra_protocol::SigningKey,
    output_dir: PathBuf,
    seed_42: PathBuf,
    seed_43: PathBuf,
    preflight: PathBuf,
    protocol: PathBuf,
    profiles: PathBuf,
    workers: Vec<PublicKey>,
    generation: u64,
    evidence: Option<(&std::path::Path, &[PathBuf], &[PathBuf])>,
) -> Result<Inventory> {
    let staged = validate_staging(
        Kind::Development,
        exported,
        key.into(),
        &protocol,
        &preflight,
        None,
        &profiles,
        &workers,
    )?;
    stage_run(
        &staged,
        StageTarget {
            key,
            output_dir,
            models: [seed_42, seed_43],
            workers: &workers,
            generation,
        },
        |cache, refs, [seed_42, seed_43]| {
            let lineage = if let Some((coordinator, merge, conversion)) = evidence {
                ensure!(
                    merge.len() == 2 && conversion.len() == 2,
                    "two merge and conversion records required in seed order"
                );
                let verified = lineage::verify(
                    coordinator,
                    key.into(),
                    exported.dataset,
                    [seed_42, seed_43],
                    [merge[0].as_path(), merge[1].as_path()],
                    [conversion[0].as_path(), conversion[1].as_path()],
                )?;
                let bytes = serde_json::to_vec(&verified)?;
                Some(cache.insert(bytes.as_slice())?)
            } else {
                None
            };
            Ok(serde_json::to_vec(&Binding {
                kind: BindingKind::Development,
                version: if lineage.is_some() { 2 } else { 1 },
                dataset: exported.dataset,
                protocol: refs.protocol,
                seed_42,
                seed_43,
                preflight: refs.preflight,
                profiles: refs.profiles,
                lineage,
                first_generation: generation,
                workers: workers.clone(),
                rows: staged.inputs.iter().map(|r| u64::from(r.row)).collect(),
            })?)
        },
    )
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SeedRow {
    row: u32,
    reference: String,
    answer: Option<String>,
    /// `consensus`, `unresolved`, or `terminal_failure`.
    status: String,
    correct: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SeedScore {
    seed: u32,
    model_sha256: Sha256,
    assigned_rows: u32,
    correct: u32,
    consensus: u32,
    unresolved: u32,
    terminal_failures: u32,
    rows: Vec<SeedRow>,
}

impl SeedScore {
    /// Assigned, correct, consensus, unresolved, and terminally failed row counts.
    fn counts(rows: &[SeedRow]) -> [u32; 5] {
        let count =
            |keep: &dyn Fn(&SeedRow) -> bool| rows.iter().filter(|r| keep(r)).count() as u32;
        [
            rows.len() as u32,
            count(&|r| r.correct),
            count(&|r| r.status == "consensus"),
            count(&|r| r.status == "unresolved"),
            count(&|r| r.status == "terminal_failure"),
        ]
    }

    fn new(seed: u32, model_sha256: Sha256, rows: Vec<SeedRow>) -> Self {
        let [
            assigned_rows,
            correct,
            consensus,
            unresolved,
            terminal_failures,
        ] = Self::counts(&rows);
        Self {
            seed,
            model_sha256,
            assigned_rows,
            correct,
            consensus,
            unresolved,
            terminal_failures,
            rows,
        }
    }

    /// The stored counts and row outcomes must agree.
    fn validate(&self, protocol: &EvaluationProtocol) -> Result<()> {
        ensure!(
            self.rows.iter().all(|r| {
                let consensus = r.status == "consensus";
                matches!(
                    r.status.as_str(),
                    "consensus" | "unresolved" | "terminal_failure"
                ) && r.answer.is_some() == consensus
                    && r.correct == (r.answer.as_deref() == Some(r.reference.as_str()))
            }),
            "invalid selection row outcome"
        );
        ensure!(
            self.rows.len() == protocol.selection.development_rows as usize
                && self
                    .rows
                    .iter()
                    .map(|r| r.row)
                    .collect::<BTreeSet<_>>()
                    .len()
                    == self.rows.len(),
            "selection rows differ from the protocol"
        );
        ensure!(
            [
                self.assigned_rows,
                self.correct,
                self.consensus,
                self.unresolved,
                self.terminal_failures
            ] == Self::counts(&self.rows),
            "selection counts differ from row outcomes"
        );
        Ok(())
    }
}

/// The locked outcome of development scoring.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    version: u16,
    dataset: ArtifactRef,
    protocol: ArtifactRef,
    pub(super) run: ArtifactRef,
    catalogs: Vec<ArtifactRef>,
    /// The last development catalog generation. Test generations must be higher.
    last_generation: u64,
    seeds: Vec<SeedScore>,
    pub(super) selected_seed: u32,
    selected_model_sha256: Sha256,
}

impl Selection {
    /// Highest development exact match; ties go to the lower seed.
    fn choose(seeds: &[SeedScore]) -> Result<&SeedScore> {
        seeds
            .iter()
            .max_by_key(|s| (s.correct, Reverse(s.seed)))
            .context("no seeds scored")
    }

    /// Canonical bytes: pretty JSON with a final LF, the same bytes `select` prints.
    pub(super) fn canonical(&self) -> Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    fn validate(&self, protocol: &EvaluationProtocol) -> Result<()> {
        ensure!(self.version == 1, "unsupported selection version");
        ensure!(
            self.seeds.iter().map(|s| s.seed).collect::<Vec<_>>() == protocol.selection.seeds
                && self.seeds.len() == 2
                && self.seeds[0].model_sha256 != self.seeds[1].model_sha256
                && self.catalogs.len() == 4,
            "selection seeds or catalogs differ from the protocol"
        );
        for seed in &self.seeds {
            seed.validate(protocol)?;
        }
        let winner = Self::choose(&self.seeds)?;
        ensure!(
            self.selected_seed == winner.seed && self.selected_model_sha256 == winner.model_sha256,
            "selected seed differs from the protocol rule"
        );
        Ok(())
    }
}

/// Check that a selection record locks `candidate` for a test run starting at `first_generation`.
pub(super) fn verify_locked(
    bytes: &[u8],
    protocol: &EvaluationProtocol,
    protocol_ref: ArtifactRef,
    dataset: ArtifactRef,
    candidate: Sha256,
    first_generation: u64,
) -> Result<()> {
    let selection: Selection = serde_json::from_slice(bytes).context("invalid selection record")?;
    ensure!(
        selection.canonical()? == bytes,
        "selection record is not canonical"
    );
    selection.validate(protocol)?;
    ensure!(
        selection.dataset == dataset && selection.protocol == protocol_ref,
        "selection is bound to a different dataset or protocol"
    );
    ensure!(
        selection.selected_model_sha256 == candidate,
        "candidate is not the selected development model"
    );
    ensure!(
        first_generation > selection.last_generation,
        "test generations must follow the development generations"
    );
    Ok(())
}

fn select(
    stage: PathBuf,
    project: PublicKey,
    manifest: PathBuf,
    cache: PathBuf,
    coordinators: Vec<PathBuf>,
) -> Result<Selection> {
    ensure!(
        coordinators.len() == 4,
        "exactly four coordinator directories required"
    );
    // Missing or incomplete evidence fails here, so no partial selection is possible.
    let mut verified = report::verify_run(
        Kind::Development,
        &stage,
        project,
        &manifest,
        &cache,
        &coordinators,
        None,
    )?;
    let mut seeds = Vec::new();
    for (index, seed) in verified
        .protocol
        .selection
        .seeds
        .clone()
        .into_iter()
        .enumerate()
    {
        let mut rows = Vec::new();
        for row in verified.rows.clone() {
            let outcome = verified.finish(index, row)?;
            rows.push(SeedRow {
                row,
                reference: verified.labels[&u64::from(row)].clone(),
                answer: outcome.answer,
                status: outcome.status.into(),
                correct: outcome.correct,
            });
        }
        seeds.push(SeedScore::new(seed, verified.models[index].sha256, rows));
    }
    verified.ensure_complete()?;
    let winner = Selection::choose(&seeds)?;
    let (selected_seed, selected_model_sha256) = (winner.seed, winner.model_sha256);
    let selection = Selection {
        version: 1,
        dataset: verified.protocol.dataset,
        protocol: verified.protocol_ref,
        run: verified.run,
        catalogs: verified.catalogs,
        last_generation: verified.first_generation + 3,
        seeds,
        selected_seed,
        selected_model_sha256,
    };
    selection.validate(&verified.protocol)?;
    Ok(selection)
}

/// A valid selection record for tests that start from a locked selection.
#[cfg(test)]
pub(super) fn synthetic_selection(
    protocol: &EvaluationProtocol,
    protocol_ref: ArtifactRef,
    dataset: ArtifactRef,
    selected: Sha256,
    last_generation: u64,
) -> Vec<u8> {
    let rows = |correct: usize| -> Vec<SeedRow> {
        (0..64)
            .map(|row| SeedRow {
                row,
                reference: "1".into(),
                answer: Some(if (row as usize) < correct { "1" } else { "2" }.into()),
                status: "consensus".into(),
                correct: (row as usize) < correct,
            })
            .collect()
    };
    use super::ref_bytes;
    let other = Sha256(ref_bytes(&selected.0).digest.0);
    Selection {
        version: 1,
        dataset,
        protocol: protocol_ref,
        run: ref_bytes(b"development run"),
        catalogs: (0..4).map(|n| ref_bytes(&[n])).collect(),
        last_generation,
        seeds: vec![
            SeedScore::new(protocol.selection.seeds[0], other, rows(10)),
            SeedScore::new(protocol.selection.seeds[1], selected, rows(20)),
        ],
        selected_seed: protocol.selection.seeds[1],
        selected_model_sha256: selected,
    }
    .canonical()
    .unwrap()
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::{ref_bytes, tests, validate_staging};
    use super::*;
    use hydra_protocol::SigningKey;
    use std::{fs, path::Path};

    pub(crate) struct Fixture {
        pub(crate) dir: tempfile::TempDir,
        pub(crate) key: SigningKey,
        pub(crate) project: PublicKey,
        pub(crate) workers: Vec<SigningKey>,
        pub(crate) worker_keys: Vec<PublicKey>,
        pub(crate) private: PathBuf,
        pub(crate) manifest: PathBuf,
        pub(crate) test_export: crate::dataset::EvaluationExport,
        pub(crate) dev_export: crate::dataset::EvaluationExport,
        pub(crate) runner: Sha256,
        pub(crate) protocol: PathBuf,
        pub(crate) profiles: PathBuf,
    }

    impl Fixture {
        pub(crate) fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let key = SigningKey::from_bytes(&[40; 32]);
            let project = PublicKey::from(&key);
            let workers: Vec<_> = [1u8, 2, 3].map(|n| SigningKey::from_bytes(&[n; 32])).into();
            let worker_keys: Vec<_> = workers.iter().map(PublicKey::from).collect();
            let private = dir.path().join("private");
            let manifest = dir.path().join("dataset.json");
            let cache = Cache::open(&private).unwrap();
            let test_export =
                crate::dataset::synthetic_evaluation_fixture(&manifest, &key, &cache).unwrap();
            let dev_export =
                crate::dataset::export_development(&manifest, project, &cache).unwrap();
            let runner = Sha256([8; 32]);
            let protocol = tests::write_protocol(dir.path(), "protocol", test_export.dataset, &key);
            let profiles = dir.path().join("profiles");
            fs::write(
                &profiles,
                serde_json::to_vec(&tests::profiles_json(&worker_keys, runner)).unwrap(),
            )
            .unwrap();
            Self {
                dir,
                key,
                project,
                workers,
                worker_keys,
                private,
                manifest,
                test_export,
                dev_export,
                runner,
                protocol,
                profiles,
            }
        }

        pub(crate) fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        pub(crate) fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.path(name);
            fs::write(&path, bytes).unwrap();
            path
        }

        pub(crate) fn dev_preflight(&self, split: Option<&str>) -> PathBuf {
            let pf = tests::preflight_json(
                &self.dev_export,
                self.runner,
                [b"seed 42 bytes", b"seed 43 bytes"],
                split,
            );
            self.write("dev-preflight", &serde_json::to_vec(&pf).unwrap())
        }

        pub(crate) fn stage_dev(&self, name: &str, preflight: &Path) -> Result<Inventory> {
            self.stage_dev_with(name, preflight, None)
        }

        pub(crate) fn stage_dev_with(
            &self,
            name: &str,
            preflight: &Path,
            evidence: Option<(&Path, &[PathBuf], &[PathBuf])>,
        ) -> Result<Inventory> {
            stage_develop(
                &self.dev_export,
                &self.key,
                self.path(name),
                self.write("seed-42", b"seed 42 bytes"),
                self.write("seed-43", b"seed 43 bytes"),
                preflight.to_owned(),
                self.protocol.clone(),
                self.profiles.clone(),
                self.worker_keys.clone(),
                1,
                evidence,
            )
        }

        /// Stage and serve both seeds. Each seed answers its first `correct` rows correctly,
        /// in selection order. Returns the stage and the four coordinators.
        pub(crate) fn develop(&self, correct: [usize; 2]) -> (PathBuf, Vec<PathBuf>) {
            self.develop_with(correct, None)
        }

        pub(crate) fn develop_with(
            &self,
            correct: [usize; 2],
            evidence: Option<(&Path, &[PathBuf], &[PathBuf])>,
        ) -> (PathBuf, Vec<PathBuf>) {
            let preflight = self.dev_preflight(Some("development"));
            self.stage_dev_with("dev-stage", &preflight, evidence)
                .unwrap();
            let stage = self.path("dev-stage");
            let order: Vec<u32> = self.dev_export.rows.iter().map(|r| r.row as u32).collect();
            let coordinators = tests::serve(
                &stage,
                self.dir.path(),
                &self.key,
                &self.workers,
                &["seed-42-0", "seed-42-1", "seed-43-0", "seed-43-1"],
                self.runner,
                &|catalog, row, _| {
                    let seed = usize::from(catalog.starts_with("seed-43"));
                    let rank = order.iter().position(|&r| r == row).unwrap();
                    if rank < correct[seed] {
                        format!(
                            "FINAL: {}",
                            crate::dataset::synthetic_development_label(row.into())
                        )
                    } else {
                        "FINAL: 99".into()
                    }
                },
            )
            .unwrap();
            (stage, coordinators)
        }

        pub(crate) fn select(&self, stage: &Path, coordinators: &[PathBuf]) -> Result<Selection> {
            select(
                stage.to_owned(),
                self.project,
                self.manifest.clone(),
                self.private.clone(),
                coordinators.to_vec(),
            )
        }
    }

    /// A development run, its derived selection record, and the evidence it came from.
    pub(crate) struct Locked {
        pub(crate) evidence: DevEvidence,
        pub(crate) selection: Selection,
        pub(crate) record: PathBuf,
    }

    impl Fixture {
        pub(crate) fn evidence(&self, stage: &Path, coordinators: &[PathBuf]) -> DevEvidence {
            DevEvidence {
                development_stage: stage.to_owned(),
                development_cache: self.private.clone(),
                development_coordinators: coordinators.to_vec(),
            }
        }

        /// Run development with seed 42 and seed 43 tied, so seed 42 is selected.
        pub(crate) fn locked(&self) -> Locked {
            self.locked_with(None)
        }

        pub(crate) fn locked_with(
            &self,
            lineage: Option<(&Path, &[PathBuf], &[PathBuf])>,
        ) -> Locked {
            let (stage, coordinators) = self.develop_with([20, 20], lineage);
            let selection = self.select(&stage, &coordinators).unwrap();
            assert_eq!(selection.selected_seed, 42);
            let record = self.write("selection.json", &selection.canonical().unwrap());
            Locked {
                evidence: self.evidence(&stage, &coordinators),
                selection,
                record,
            }
        }

        pub(crate) fn test_preflight(&self, name: &str, candidate: &[u8]) -> PathBuf {
            let pf = tests::preflight_json(
                &self.test_export,
                self.runner,
                [b"parent bytes", candidate],
                None,
            );
            self.write(name, &serde_json::to_vec(&pf).unwrap())
        }

        /// Stage the test run through the normal entry point.
        pub(crate) fn stage_test(
            &self,
            name: &str,
            candidate: &[u8],
            generation: u64,
            record: &Path,
            evidence: &DevEvidence,
        ) -> Result<Inventory> {
            super::super::stage_export(
                &self.test_export,
                &self.key,
                &self.manifest,
                evidence,
                self.path(name),
                self.write("parent", b"parent bytes"),
                self.write("candidate", candidate),
                self.test_preflight(&format!("{name}-preflight"), candidate),
                self.protocol.clone(),
                record.to_owned(),
                None,
                self.profiles.clone(),
                self.worker_keys.clone(),
                generation,
            )
        }

        /// Stage a test run with `record` bound in and no evidence check. Only a bypass like
        /// this can produce a run whose record the report must refuse.
        pub(crate) fn stage_unchecked(
            &self,
            name: &str,
            candidate: &[u8],
            generation: u64,
            record: &[u8],
        ) -> PathBuf {
            let staged = validate_staging(
                Kind::Test,
                &self.test_export,
                self.project,
                &self.protocol,
                &self.test_preflight(&format!("{name}-preflight"), candidate),
                None,
                &self.profiles,
                &self.worker_keys,
            )
            .unwrap();
            stage_run(
                &staged,
                StageTarget {
                    key: &self.key,
                    output_dir: self.path(name),
                    models: [
                        self.write("parent", b"parent bytes"),
                        self.write("candidate", candidate),
                    ],
                    workers: &self.worker_keys,
                    generation,
                },
                |cache, refs, [parent, candidate]| {
                    Ok(serde_json::to_vec(&super::super::Binding {
                        version: 3,
                        dataset: self.test_export.dataset,
                        protocol: refs.protocol,
                        selection: cache.insert(record)?,
                        parent,
                        candidate,
                        preflight: refs.preflight,
                        grant: None,
                        profiles: refs.profiles,
                        first_generation: generation,
                        workers: self.worker_keys.clone(),
                        rows: staged.inputs.iter().map(|r| u64::from(r.row)).collect(),
                    })?)
                },
            )
            .unwrap();
            self.path(name)
        }

        /// Stage and serve the six test catalogs for the selected candidate.
        pub(crate) fn test_run(&self, locked: &Locked) -> (PathBuf, Vec<PathBuf>) {
            self.test_run_answering(locked, &|_, _, _| "FINAL: 1".into())
        }

        pub(crate) fn test_run_answering(
            &self,
            locked: &Locked,
            answer: &dyn Fn(&str, u32, usize) -> String,
        ) -> (PathBuf, Vec<PathBuf>) {
            self.stage_test(
                "test-stage",
                b"seed 42 bytes",
                5,
                &locked.record,
                &locked.evidence,
            )
            .unwrap();
            let stage = self.path("test-stage");
            let names = [
                "parent-0",
                "parent-1",
                "parent-2",
                "candidate-0",
                "candidate-1",
                "candidate-2",
            ];
            let coordinators = tests::serve(
                &stage,
                self.dir.path(),
                &self.key,
                &self.workers,
                &names,
                self.runner,
                answer,
            )
            .unwrap();
            (stage, coordinators)
        }
    }

    /// A record that is internally consistent and picks seed 43, which really lost.
    pub(crate) fn fabricate(selection: &Selection) -> (Vec<u8>, Sha256) {
        let mut forged: Selection =
            serde_json::from_slice(&selection.canonical().unwrap()).unwrap();
        let rows = forged.seeds[1]
            .rows
            .iter()
            .map(|r| SeedRow {
                row: r.row,
                reference: r.reference.clone(),
                answer: Some(r.reference.clone()),
                status: "consensus".into(),
                correct: true,
            })
            .collect();
        let sha = forged.seeds[1].model_sha256;
        forged.seeds[1] = SeedScore::new(43, sha, rows);
        forged.selected_seed = 43;
        forged.selected_model_sha256 = sha;
        (forged.canonical().unwrap(), sha)
    }

    #[test]
    fn exports_development_prompts_and_labels_without_targets() {
        let f = Fixture::new();
        let cache = Cache::open(&f.private).unwrap();
        assert_eq!(f.dev_export.rows.len(), 64);
        // Rows keep the signed selection order, not source-row order.
        assert_eq!(
            f.dev_export
                .rows
                .iter()
                .map(|r| r.row)
                .take(3)
                .collect::<Vec<_>>(),
            [7000, 6997, 6994]
        );
        assert!(
            f.dev_export
                .rows
                .iter()
                .all(|r| r.split == "gsm8k-train" && r.prompt.contains("Train "))
        );
        assert!(
            !serde_json::to_string(&f.dev_export)
                .unwrap()
                .contains("target")
        );
        assert_eq!(f.test_export.rows.len(), 96);
        let labels = crate::dataset::development_labels(&f.manifest, f.project, &cache).unwrap();
        assert_eq!(labels.len(), 64);
        assert!(labels.values().any(|v| v.starts_with('-')));
        assert_eq!(
            labels[&7000],
            crate::dataset::synthetic_development_label(7000)
        );
        let other = PublicKey::from(&SigningKey::from_bytes(&[41; 32]));
        assert!(crate::dataset::export_development(&f.manifest, other, &cache).is_err());
    }

    #[test]
    fn stages_four_development_catalogs_with_a_distinct_binding() {
        let f = Fixture::new();
        let inventory = f
            .stage_dev("dev-stage", &f.dev_preflight(Some("development")))
            .unwrap();
        let stage = f.path("dev-stage");
        let binding: serde_json::Value =
            serde_json::from_slice(&fs::read(stage.join("run.json")).unwrap()).unwrap();
        assert_eq!(binding["kind"], "development");
        assert_eq!(binding["version"], 1);
        assert!(binding.get("selection").is_none());
        assert_eq!(inventory.catalogs.len(), 4);
        for (i, name) in ["seed-42-0", "seed-42-1", "seed-43-0", "seed-43-1"]
            .iter()
            .enumerate()
        {
            let catalog: hydra_protocol::SignedProject =
                serde_json::from_slice(&fs::read(stage.join(format!("{name}.json"))).unwrap())
                    .unwrap();
            catalog.verify(f.project).unwrap();
            assert_eq!(catalog.project.generation, i as u64 + 1);
            assert_eq!(catalog.project.tasks.len(), 32);
            let hydra_protocol::Recipe::ModelBoundEvalV1(recipe) = &catalog.project.tasks[0].recipe
            else {
                panic!("unexpected recipe")
            };
            assert_eq!(
                recipe.source,
                hydra_protocol::inference::EvaluationSource::Gsm8kTrain
            );
        }
        // Test-style and mislabeled preflights are refused.
        assert!(f.stage_dev("no-split", &f.dev_preflight(None)).is_err());
        assert!(
            f.stage_dev("bad-split", &f.dev_preflight(Some("evaluation")))
                .is_err()
        );
        // A development preflight does not stage a test run.
        let err = validate_staging(
            Kind::Test,
            &f.test_export,
            f.project,
            &f.protocol,
            &f.dev_preflight(Some("development")),
            None,
            &f.profiles,
            &f.worker_keys,
        )
        .err()
        .unwrap();
        assert!(err.to_string().contains("preflight"), "{err}");
        // An existing output directory is not reused.
        assert!(
            f.stage_dev("dev-stage", &f.dev_preflight(Some("development")))
                .is_err()
        );
    }

    #[test]
    fn selects_higher_score_and_ties_to_lower_seed() {
        let f = Fixture::new();
        let (stage, coordinators) = f.develop([30, 30]);
        let tie = f.select(&stage, &coordinators).unwrap();
        assert_eq!(
            (
                tie.selected_seed,
                tie.seeds[0].correct,
                tie.seeds[1].correct
            ),
            (42, 30, 30)
        );
        assert_eq!(tie.selected_model_sha256, tie.seeds[0].model_sha256);
        assert_eq!(tie.last_generation, 4);
        assert!(
            tie.seeds[0]
                .rows
                .iter()
                .any(|r| r.reference.starts_with('-') && r.correct)
        );
        assert_eq!(
            (
                tie.seeds[0].consensus,
                tie.seeds[0].unresolved,
                tie.seeds[0].terminal_failures
            ),
            (64, 0, 0)
        );
        // Reproducing the selection gives the same bytes.
        let first = tie.canonical().unwrap();
        let again = f.select(&stage, &coordinators).unwrap();
        assert_eq!(first, again.canonical().unwrap());
    }

    #[test]
    fn selects_the_better_seed() {
        for (correct, seed) in [([30, 31], 43), ([31, 30], 42), ([0, 64], 43), ([64, 0], 42)] {
            let f = Fixture::new();
            let (stage, coordinators) = f.develop(correct);
            let selection = f.select(&stage, &coordinators).unwrap();
            assert_eq!(selection.selected_seed, seed, "{correct:?}");
            assert_eq!(
                (selection.seeds[0].correct, selection.seeds[1].correct),
                (correct[0] as u32, correct[1] as u32)
            );
            assert_eq!(
                selection.seeds[usize::from(seed == 43)].model_sha256,
                selection.selected_model_sha256
            );
        }
    }

    #[test]
    fn refuses_missing_or_mixed_evidence() {
        let f = Fixture::new();
        let (stage, coordinators) = f.develop([10, 20]);
        // A missing coordinator directory is an error, not a selection.
        let mut missing = coordinators.clone();
        missing[3] = f.path("absent");
        assert!(f.select(&stage, &missing).is_err());
        // An initialized coordinator with no votes is incomplete.
        let idle = f.path("idle");
        crate::inference::initialize_evaluation(&stage, f.project, &idle, "seed-43-1").unwrap();
        let mut incomplete = coordinators.clone();
        incomplete[3] = idle;
        let err = f.select(&stage, &incomplete).err().unwrap();
        assert!(err.to_string().contains("incomplete"), "{err:#}");
        // Swapped coordinators do not match their catalogs.
        let mut mixed = coordinators.clone();
        mixed.swap(0, 2);
        assert!(f.select(&stage, &mixed).is_err());
        assert!(f.select(&stage, &coordinators[..3]).is_err());
        // The test report refuses a development stage.
        assert!(
            super::report::build(
                stage.clone(),
                f.project,
                f.manifest.clone(),
                f.private.clone(),
                coordinators.iter().cloned().cycle().take(6).collect(),
                &f.evidence(&stage, &coordinators),
            )
            .is_err()
        );
    }

    #[test]
    fn test_stage_requires_the_selection_derived_from_development_evidence() {
        let f = Fixture::new();
        let locked = f.locked();
        let (record, evidence) = (&locked.record, &locked.evidence);
        // The seed 43 model lost, so it cannot be the test candidate.
        let err = f
            .stage_test("wrong-model", b"seed 43 bytes", 5, record, evidence)
            .err()
            .unwrap();
        assert!(err.to_string().contains("not the selected"), "{err}");
        // Test generations must follow the development generations.
        let err = f
            .stage_test("early", b"seed 42 bytes", 4, record, evidence)
            .err()
            .unwrap();
        assert!(err.to_string().contains("must follow"), "{err}");
        // A hand-edited record is refused.
        let text = String::from_utf8(locked.selection.canonical().unwrap())
            .unwrap()
            .replacen("\"selected_seed\": 42", "\"selected_seed\": 43", 1);
        let edited = f.write("edited.json", text.as_bytes());
        assert!(
            f.stage_test("edited", b"seed 42 bytes", 5, &edited, evidence)
                .is_err()
        );
        let mut unknown = serde_json::to_value(&locked.selection).unwrap();
        unknown["extra"] = true.into();
        let unknown = f.write("unknown.json", &serde_json::to_vec(&unknown).unwrap());
        assert!(
            f.stage_test("unknown", b"seed 42 bytes", 5, &unknown, evidence)
                .is_err()
        );
        // A consistent record that picks the losing seed passes every record check ...
        let (forged, sha) = fabricate(&locked.selection);
        let protocol = EvaluationProtocol::v1(f.test_export.dataset);
        let protocol_bytes = fs::read(&f.protocol).unwrap();
        verify_locked(
            &forged,
            &protocol,
            ref_bytes(&protocol_bytes),
            f.test_export.dataset,
            sha,
            5,
        )
        .unwrap();
        // ... and is still refused, because the development evidence does not derive it.
        let forged = f.write("forged.json", &forged);
        let err = f
            .stage_test("forged", b"seed 43 bytes", 5, &forged, evidence)
            .err()
            .unwrap();
        assert!(err.to_string().contains("derived"), "{err:#}");
        // Evidence from the wrong coordinators does not derive the record either.
        let mut swapped = evidence.clone();
        swapped.development_coordinators.swap(0, 2);
        assert!(
            f.stage_test("swapped", b"seed 42 bytes", 5, record, &swapped)
                .is_err()
        );
        assert!(
            f.stage_test("missing", b"seed 42 bytes", 5, &f.path("none"), evidence)
                .is_err()
        );
        // The derived record stages.
        f.stage_test("ok", b"seed 42 bytes", 5, record, evidence)
            .unwrap();
    }

    #[test]
    fn test_report_refuses_a_fabricated_record_and_selection_refuses_a_test_stage() {
        let f = Fixture::new();
        let locked = f.locked();
        let (forged, _) = fabricate(&locked.selection);
        let stage = f.stage_unchecked("forged-stage", b"seed 43 bytes", 5, &forged);
        let err = super::report::build(
            stage,
            f.project,
            f.manifest.clone(),
            f.private.clone(),
            locked
                .evidence
                .development_coordinators
                .iter()
                .cloned()
                .cycle()
                .take(6)
                .collect(),
            &locked.evidence,
        )
        .err()
        .unwrap();
        assert!(err.to_string().contains("derived"), "{err:#}");
        // A test stage is not a development stage.
        let (test_stage, paths) = f.test_run(&locked);
        assert!(f.select(&test_stage, &paths[..4]).is_err());
    }

    #[test]
    fn validates_selection_rule_and_counts() {
        let protocol = EvaluationProtocol::v1(ref_bytes(b"d"));
        let protocol_ref = ref_bytes(b"p");
        let dataset = ref_bytes(b"d");
        let candidate = Sha256([5; 32]);
        let bytes = synthetic_selection(&protocol, protocol_ref, dataset, candidate, 3);
        verify_locked(&bytes, &protocol, protocol_ref, dataset, candidate, 4).unwrap();
        assert!(
            verify_locked(&bytes, &protocol, protocol_ref, dataset, Sha256([6; 32]), 4).is_err()
        );
        assert!(
            verify_locked(
                &bytes,
                &protocol,
                protocol_ref,
                ref_bytes(b"x"),
                candidate,
                4
            )
            .is_err()
        );
        assert!(verify_locked(&bytes, &protocol, ref_bytes(b"q"), dataset, candidate, 4).is_err());
        assert!(verify_locked(&bytes, &protocol, protocol_ref, dataset, candidate, 3).is_err());
        let mut selection: Selection = serde_json::from_slice(&bytes).unwrap();
        selection.seeds[0].correct += 20;
        assert!(selection.validate(&protocol).is_err());
        selection.seeds[0].correct -= 20;
        selection.selected_seed = 42;
        assert!(selection.validate(&protocol).is_err());
    }
}
