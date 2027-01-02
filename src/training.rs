pub(crate) mod adapter;
mod compare;
mod executor;

pub(crate) use executor::{Executor, ExecutorOptions};

use std::{
    num::NonZeroU32,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use hydra_artifacts::Cache;
use hydra_protocol::training::{
    self, CudaCapability, TrainingBinding, TrainingResultDescriptor, decode_input_package,
    decode_output_package, encode_input_package,
};
use hydra_protocol::{
    ArtifactRef, Digest, Project, PublicKey, Recipe, Sha256, SignedProject, SignedResult, Task,
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256 as Hasher};

use crate::{Coordinator, print_json, read_key};

pub(crate) const LEASE_SECONDS: NonZeroU32 = NonZeroU32::new(4200).unwrap();
pub(crate) const MAX_ATTEMPTS: usize = training::MAX_ATTEMPTS as usize;
pub(crate) const MAX_OUTPUT_BYTES: u64 = training::MAX_OUTPUT_PACKAGE_BYTES;

const RECIPE: &[u8] = include_bytes!("../spikes/phase4-compatibility/pilot-recipe.json");
pub(crate) const PARENT: &[u8] = include_bytes!("../spikes/phase4-compatibility/parent.json");
const RUNNER: &[u8] = include_bytes!("../spikes/phase4-compatibility/pilot.py");
const BUNDLE: &[(&str, &[u8])] = &[
    ("pilot.py", RUNNER),
    ("pilot-recipe.json", RECIPE),
    ("parent.json", PARENT),
    (
        "stage.py",
        include_bytes!("../spikes/phase4-compatibility/stage.py"),
    ),
    (
        "train.py",
        include_bytes!("../spikes/phase4-compatibility/train.py"),
    ),
    (
        "uv.lock",
        include_bytes!("../spikes/phase4-compatibility/uv.lock"),
    ),
];
const SHARD_COUNT: usize = 16;
// The signed pilot predates the exported-adapter merge support in train.py.
const FROZEN_PILOT_BUNDLE: &str =
    "2589cea539f3458e179c294438cbaf71cba1c46d5e01b2c836ad79d1dd0119b6";

#[derive(Clone, Copy)]
pub(crate) enum BundlePolicy {
    Current,
    IncludeFrozenPilot,
}

#[derive(Deserialize)]
struct Limits {
    steps: u64,
    token_limit: u64,
    gpu_reserved_limit_bytes: u64,
    wall_seconds: u64,
}

fn limits() -> Result<Limits> {
    Ok(serde_json::from_slice(RECIPE)?)
}

fn cuda_requirement() -> Result<CudaCapability> {
    Ok(CudaCapability {
        major: 8,
        minor: 9,
        min_memory_bytes: limits()?.gpu_reserved_limit_bytes,
    })
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Build and sign the two-seed catalog from a sealed dataset.
    Stage {
        coordinator: PathBuf,
        key_file: PathBuf,
        dataset_manifest: PathBuf,
        /// Cache containing the verified prepared training shards.
        dataset_cache: PathBuf,
        /// Public key of the worker on the first qualified CUDA host.
        #[arg(long)]
        seed_42_worker: PublicKey,
        /// Public key of the worker on the second qualified CUDA host.
        #[arg(long)]
        seed_43_worker: PublicKey,
        #[arg(long)]
        generation: u64,
    },
    /// Export a verified committed adapter and print its signed training evidence.
    Export {
        coordinator: PathBuf,
        project_key: PublicKey,
        task: u64,
        /// New directory for the adapter files.
        output: PathBuf,
    },
    /// Compare two exported adapter directories and print canonical difference metrics.
    Compare {
        /// First exported adapter directory (reference for relative L2).
        a: PathBuf,
        /// Second exported adapter directory.
        b: PathBuf,
    },
}

impl Command {
    pub(crate) fn run(self) -> Result<()> {
        match self {
            Self::Stage {
                coordinator,
                key_file,
                dataset_manifest,
                dataset_cache,
                seed_42_worker,
                seed_43_worker,
                generation,
            } => {
                ensure!(
                    seed_42_worker != seed_43_worker,
                    "training seeds require distinct worker keys"
                );
                let key = read_key(&key_file)?;
                let (dataset, shards) =
                    crate::dataset::training_shards(&dataset_manifest, (&key).into())?;
                let source = Cache::open(dataset_cache)?;
                let mut shard_bytes = Vec::new();
                for artifact in &shards {
                    shard_bytes.push(read_artifact(
                        &source,
                        *artifact,
                        hydra_protocol::dataset::MAX_SHARD_BYTES,
                    )?);
                }
                let parts: Vec<_> = shard_bytes.iter().map(Vec::as_slice).collect();
                let cache = Cache::open(coordinator.join("artifacts"))?;
                let workers = vec![seed_42_worker, seed_43_worker];
                let mut tasks = Vec::new();
                for (seed, worker) in training::SEEDS.into_iter().zip(workers.iter().copied()) {
                    let binding = TrainingBinding {
                        version: training::VERSION,
                        recipe: reference(RECIPE),
                        dataset,
                        parent_manifest_sha256: sha256(PARENT),
                        runner_bundle_sha256: bundle_pin(),
                        shards: shards.clone(),
                        seed,
                        cuda: cuda_requirement()?,
                    };
                    binding.validate()?;
                    let package = encode_input_package(&serde_json::to_vec(&binding)?, &parts)?;
                    tasks.push(Task {
                        id: seed,
                        input: cache.insert(package.as_slice())?,
                        recipe: Recipe::TrainingV1 { worker, seed },
                    });
                }
                print_json(&SignedProject::sign(
                    Project {
                        generation,
                        workers,
                        tasks,
                    },
                    &key,
                )?)
            }
            Self::Export {
                coordinator,
                project_key,
                task,
                output,
            } => {
                let (task, result) = Coordinator::training_result(&coordinator, project_key, task)?;
                let cache = Cache::open(coordinator.join("artifacts"))?;
                let package = read_artifact(&cache, result.result.output, MAX_OUTPUT_BYTES)?;
                let (descriptor, config, weights) = validate_output(
                    &cache,
                    &task,
                    &result,
                    &package,
                    BundlePolicy::IncludeFrozenPilot,
                )?;
                let parent = output
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let stage = tempfile::tempdir_in(parent)?;
                std::fs::write(stage.path().join("adapter_config.json"), config)?;
                std::fs::write(stage.path().join("adapter_model.safetensors"), weights)?;
                std::fs::create_dir(&output)?;
                if let Err(error) = std::fs::rename(stage.path(), &output) {
                    let _ = std::fs::remove_dir(&output);
                    return Err(error).context("publish adapter directory");
                }
                print_json(&serde_json::json!({ "result": result, "descriptor": descriptor }))
            }
            Self::Compare { a, b } => compare::run(&a, &b),
        }
    }
}

fn sha256(bytes: &[u8]) -> Sha256 {
    Sha256(Hasher::digest(bytes).into())
}

fn bundle_pin() -> Sha256 {
    let mut hash = Hasher::new();
    hash.update(b"hydra/phase4/training-bundle/v1\0");
    for (name, bytes) in BUNDLE {
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(name.as_bytes());
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }
    Sha256(hash.finalize().into())
}

fn reference(bytes: &[u8]) -> ArtifactRef {
    ArtifactRef {
        digest: Digest(*blake3::hash(bytes).as_bytes()),
        size: bytes.len() as u64,
    }
}

pub(crate) fn read_artifact(cache: &Cache, artifact: ArtifactRef, max: u64) -> Result<Vec<u8>> {
    ensure!(
        (1..=max).contains(&artifact.size),
        "invalid training artifact size"
    );
    let mut bytes = Vec::with_capacity(usize::try_from(artifact.size)?);
    cache.copy_verified(artifact, &mut bytes)?;
    Ok(bytes)
}

pub(crate) fn read_input(
    cache: &Cache,
    task: &Task,
    policy: BundlePolicy,
) -> Result<(TrainingBinding, Vec<u8>)> {
    let package = read_artifact(cache, task.input, training::MAX_INPUT_PACKAGE_BYTES)?;
    let (metadata, payload) = decode_input_package(&package)?;
    let binding: TrainingBinding = serde_json::from_slice(metadata)?;
    binding.validate()?;
    let (_, seed) = task
        .recipe
        .training_assignment()
        .context("task is not a training assignment")?;
    let bundle_allowed = binding.runner_bundle_sha256 == bundle_pin()
        || (matches!(policy, BundlePolicy::IncludeFrozenPilot)
            && binding.runner_bundle_sha256 == FROZEN_PILOT_BUNDLE.parse()?);
    ensure!(
        binding.seed == seed
            && binding.recipe == reference(RECIPE)
            && binding.parent_manifest_sha256 == sha256(PARENT)
            && bundle_allowed
            && binding.shards.len() == SHARD_COUNT
            && binding.cuda == cuda_requirement()?,
        "training binding does not match the approved pilot recipe"
    );
    split_parts(payload, &binding.shards)?;
    Ok((binding, package))
}

fn split_parts<'a>(mut payload: &'a [u8], parts: &[ArtifactRef]) -> Result<Vec<&'a [u8]>> {
    let result = parts
        .iter()
        .map(|part| {
            let (bytes, rest) = payload
                .split_at_checked(usize::try_from(part.size)?)
                .context("truncated training artifact package")?;
            ensure!(
                reference(bytes) == *part,
                "training package part digest mismatch"
            );
            payload = rest;
            Ok(bytes)
        })
        .collect::<Result<_>>()?;
    ensure!(
        payload.is_empty(),
        "unexpected bytes at end of training artifact package"
    );
    Ok(result)
}

pub(crate) fn check_capability(binding: &TrainingBinding, reported: &CudaCapability) -> Result<()> {
    ensure!(
        reported.major == binding.cuda.major
            && reported.minor == binding.cuda.minor
            && reported.min_memory_bytes >= binding.cuda.min_memory_bytes,
        "worker CUDA capability or available memory does not meet the signed requirement"
    );
    Ok(())
}

pub(crate) fn verify_output(
    cache: &Cache,
    task: &Task,
    result: &SignedResult,
    policy: BundlePolicy,
) -> Result<()> {
    let package = read_artifact(cache, result.result.output, MAX_OUTPUT_BYTES)?;
    validate_output(cache, task, result, &package, policy)?;
    Ok(())
}

pub(crate) fn validate_output<'a>(
    cache: &Cache,
    task: &Task,
    result: &SignedResult,
    package: &'a [u8],
    policy: BundlePolicy,
) -> Result<(TrainingResultDescriptor, &'a [u8], &'a [u8])> {
    let (binding, _) = read_input(cache, task, policy)?;
    let (metadata, parts) = decode_output_package(package)?;
    let descriptor: TrainingResultDescriptor = serde_json::from_slice(metadata)?;
    let (worker, _) = task
        .recipe
        .training_assignment()
        .context("unknown training assignment")?;
    ensure!(
        worker == result.signer,
        "training result has the wrong assigned worker"
    );
    descriptor.validate_binding(task.input, &binding, result.result.attempt)?;
    verify_budget(&descriptor)?;
    let parts = split_parts(parts, &[descriptor.adapter_config, descriptor.adapter])?;
    adapter::validate(parts[0], parts[1])?;
    Ok((descriptor, parts[0], parts[1]))
}

fn verify_budget(d: &TrainingResultDescriptor) -> Result<()> {
    let limit = limits()?;
    ensure!(
        d.steps == limit.steps
            && (d.steps..=limit.token_limit).contains(&d.tokens)
            && d.runtime_ms <= limit.wall_seconds * 1000
            && d.peak_cuda_reserved_bytes <= limit.gpu_reserved_limit_bytes,
        "training evidence exceeds the pilot recipe limits"
    );
    let r = &d.runtime;
    ensure!(
        r.platform.starts_with("Linux-")
            && r.accelerator == "NVIDIA L4"
            && r.python == "3.12.16"
            && r.cuda_runtime == "12.8"
            && r.torch == "2.7.1+cu128"
            && r.transformers == "4.53.3"
            && r.peft == "0.16.0"
            && r.accelerate == "1.8.1"
            && r.safetensors == "0.5.3",
        "training runtime differs from the approved environment"
    );
    Ok(())
}

#[cfg(test)]
pub(crate) fn test_binding(
    seed: u64,
    shards: Vec<ArtifactRef>,
    dataset: ArtifactRef,
) -> TrainingBinding {
    TrainingBinding {
        version: training::VERSION,
        recipe: reference(RECIPE),
        dataset,
        parent_manifest_sha256: sha256(PARENT),
        runner_bundle_sha256: bundle_pin(),
        shards,
        seed,
        cuda: cuda_requirement().unwrap(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_bundle_is_accepted_only_as_retained_evidence() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cache = Cache::open(dir.path())?;
        let shards: Vec<&[u8]> = (0..SHARD_COUNT)
            .map(|i| &b"abcdefghijklmnop"[i..=i])
            .collect();
        let mut binding = test_binding(
            42,
            shards.iter().map(|part| reference(part)).collect(),
            reference(b"dataset"),
        );
        let build_task = |binding: &TrainingBinding| -> Result<Task> {
            let package = encode_input_package(&serde_json::to_vec(binding)?, &shards)?;
            Ok(Task {
                id: binding.seed,
                input: cache.insert(package.as_slice())?,
                recipe: Recipe::TrainingV1 {
                    worker: PublicKey([1; 32]),
                    seed: binding.seed,
                },
            })
        };

        let current = build_task(&binding)?;
        read_input(&cache, &current, BundlePolicy::Current)?;
        binding.runner_bundle_sha256 = FROZEN_PILOT_BUNDLE.parse()?;
        let frozen = build_task(&binding)?;
        assert!(read_input(&cache, &frozen, BundlePolicy::Current).is_err());
        read_input(&cache, &frozen, BundlePolicy::IncludeFrozenPilot)?;

        binding.runner_bundle_sha256 = sha256(b"unapproved bundle");
        let unknown = build_task(&binding)?;
        assert!(read_input(&cache, &unknown, BundlePolicy::IncludeFrozenPilot).is_err());
        Ok(())
    }
}
