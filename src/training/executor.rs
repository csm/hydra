use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use hydra_artifacts::Cache;
use hydra_protocol::{
    ArtifactRef, Sha256,
    training::{
        self, CudaCapability, TrainingResultDescriptor, TrainingRuntime, encode_output_package,
    },
    work::Assignment,
};
use serde::{Deserialize, Serialize};
use tempfile::{TempDir, tempfile_in};

use super::{
    BUNDLE, BundlePolicy, PARENT, RECIPE, RUNNER, adapter, check_capability, cuda_requirement,
    limits, read_input, reference, sha256, split_parts, verify_budget,
};

#[derive(Args, Default)]
#[group(id = "training_executor")]
pub(crate) struct ExecutorOptions {
    /// Approved launcher for locked Python inside the CUDA training sandbox.
    #[arg(long, requires = "training_parent")]
    training_python: Option<PathBuf>,
    /// Operator-staged pinned parent model directory, mounted read-only in the sandbox.
    #[arg(long, requires = "training_python")]
    training_parent: Option<PathBuf>,
}

pub(crate) struct Executor {
    python: PathBuf,
    parent: PathBuf,
    workspace: TempDir,
    cuda: CudaCapability,
}

#[derive(Deserialize)]
struct Preflight {
    parent_manifest_sha256: Sha256,
    recipe_sha256: Sha256,
    runner_sha256: Sha256,
    device: String,
    accelerator: String,
    cuda_capability: [u16; 2],
    cuda_free_bytes: u64,
}

#[derive(Serialize)]
struct Job {
    seed: u64,
    attempt: u64,
    shards: Vec<ShardFile>,
}

#[derive(Serialize)]
struct ShardFile {
    path: PathBuf,
    size: u64,
    sha256: Sha256,
}

#[derive(Deserialize)]
struct Versions {
    torch: String,
    transformers: String,
    peft: String,
    accelerate: String,
    safetensors: String,
}

#[derive(Deserialize)]
struct Evidence {
    version: u16,
    task_sha256: Sha256,
    recipe_sha256: Sha256,
    parent_manifest_sha256: Sha256,
    runner_sha256: Sha256,
    seed: u64,
    attempt: u64,
    steps: u64,
    tokens: u64,
    wall_seconds: f64,
    peak_rss_bytes: u64,
    peak_cuda_reserved_bytes: u64,
    platform: String,
    python: String,
    cuda_runtime: String,
    accelerator: String,
    device: String,
    cuda_capability: [u16; 2],
    packages: Versions,
}

impl ExecutorOptions {
    pub(crate) fn prepare(self, cache_root: &Path) -> Result<Executor> {
        let python = self
            .training_python
            .context("training requires --training-python")?;
        ensure!(
            python.is_absolute(),
            "training launcher must be an absolute path"
        );
        let parent = self
            .training_parent
            .context("training requires --training-parent")?
            .canonicalize()?;
        let workspace = tempfile::tempdir_in(cache_root.canonicalize()?)?;
        for (name, bytes) in BUNDLE {
            let file = workspace.path().join(name);
            write_input(&file, bytes)?;
        }
        let mut executor = Executor {
            python,
            parent,
            workspace,
            cuda: cuda_requirement()?,
        };
        let mut command = executor.command();
        command.arg("--preflight");
        let stdout = executor.run(command)?;
        let status: Preflight = serde_json::from_slice(&stdout).context("decode CUDA preflight")?;
        let [major, minor] = status.cuda_capability;
        ensure!(
            status.parent_manifest_sha256 == sha256(PARENT)
                && status.recipe_sha256 == sha256(RECIPE)
                && status.runner_sha256 == sha256(RUNNER)
                && status.device == "cuda"
                && status.accelerator == "NVIDIA L4"
                && [major, minor] == [executor.cuda.major, executor.cuda.minor]
                && status.cuda_free_bytes >= executor.cuda.min_memory_bytes,
            "approved CUDA runner preflight did not match the pilot recipe"
        );
        executor.cuda.min_memory_bytes = status.cuda_free_bytes;
        Ok(executor)
    }
}

impl Executor {
    pub(crate) fn capability(&self) -> CudaCapability {
        self.cuda
    }

    pub(crate) fn execute(&self, cache: &Cache, assignment: &Assignment) -> Result<ArtifactRef> {
        let (binding, package) = read_input(cache, &assignment.task, BundlePolicy::Current)?;
        check_capability(&binding, &self.cuda)?;
        let (_, payload) = training::decode_input_package(&package)?;
        let parts = split_parts(payload, &binding.shards)?;
        let scratch = tempfile::tempdir_in(self.workspace.path())?;
        let mut job = Job {
            seed: binding.seed,
            attempt: assignment.attempt,
            shards: Vec::new(),
        };
        for (idx, bytes) in parts.into_iter().enumerate() {
            let path = scratch.path().join(format!("shard-{idx:02}.jsonl"));
            write_input(&path, bytes)?;
            job.shards.push(ShardFile {
                path,
                size: bytes.len() as u64,
                sha256: sha256(bytes),
            });
        }
        let task = scratch.path().join("task.json");
        let job_data = serde_json::to_vec(&job)?;
        write_input(&task, &job_data)?;
        let task_digest = sha256(&job_data);
        let output = scratch.path().join("output");
        let mut command = self.command();
        command
            .arg("--task")
            .arg(task)
            .arg("--task-sha256")
            .arg(task_digest.to_string())
            .arg("--out")
            .arg(&output);
        self.run(command)?;
        let evidence: Evidence = serde_json::from_slice(&read_file(
            &output.join("result.json"),
            training::MAX_DESCRIPTOR_BYTES,
        )?)?;
        ensure!(
            evidence.version == training::VERSION
                && evidence.task_sha256 == task_digest
                && evidence.recipe_sha256 == sha256(RECIPE)
                && evidence.parent_manifest_sha256 == sha256(PARENT)
                && evidence.runner_sha256 == sha256(RUNNER)
                && evidence.seed == binding.seed
                && evidence.attempt == assignment.attempt
                && evidence.device == "cuda"
                && evidence.cuda_capability == [self.cuda.major, self.cuda.minor],
            "CUDA runner evidence does not match the assignment"
        );
        let config = read_file(
            &output.join("adapter/adapter_config.json"),
            training::MAX_CONFIG_BYTES,
        )?;
        let weights = read_file(
            &output.join("adapter/adapter_model.safetensors"),
            training::MAX_ADAPTER_BYTES,
        )?;
        adapter::validate(&config, &weights)?;
        let descriptor = TrainingResultDescriptor {
            version: training::VERSION,
            adapter: reference(&weights),
            adapter_config: reference(&config),
            binding: assignment.task.input,
            recipe: binding.recipe,
            seed: binding.seed,
            attempt: assignment.attempt,
            steps: evidence.steps,
            tokens: evidence.tokens,
            runtime_ms: (evidence.wall_seconds * 1000.0).ceil() as u64,
            peak_memory_bytes: evidence.peak_rss_bytes,
            peak_cuda_reserved_bytes: evidence.peak_cuda_reserved_bytes,
            output_file_bytes: (config.len() + weights.len()) as u64,
            runtime: TrainingRuntime {
                platform: evidence.platform,
                python: evidence.python,
                cuda_runtime: evidence.cuda_runtime,
                accelerator: evidence.accelerator,
                torch: evidence.packages.torch,
                transformers: evidence.packages.transformers,
                peft: evidence.packages.peft,
                accelerate: evidence.packages.accelerate,
                safetensors: evidence.packages.safetensors,
            },
        };
        descriptor.validate_binding(assignment.task.input, &binding, assignment.attempt)?;
        verify_budget(&descriptor)?;
        let bytes = encode_output_package(&serde_json::to_vec(&descriptor)?, &config, &weights)?;
        Ok(cache.insert(bytes.as_slice())?)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.python);
        command.env_clear();
        for name in ["PATH", "HOME", "TMPDIR", "CUDA_VISIBLE_DEVICES"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        #[cfg(target_os = "linux")]
        {
            let parent_pid = std::process::id();
            // An exec-style launcher must terminate with the worker.
            unsafe {
                command.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() as u32 != parent_pid {
                        return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
                    }
                    Ok(())
                });
            }
        }
        command
            .arg("-B")
            .arg(self.workspace.path().join("pilot.py"))
            .arg("--parent")
            .arg(&self.parent)
            .arg("--device")
            .arg("cuda")
            .current_dir(self.workspace.path())
            .stdin(Stdio::null())
            .process_group(0)
            .env("PYTHONNOUSERSITE", "1");
        command
    }

    fn run(&self, mut command: Command) -> Result<Vec<u8>> {
        let mut log = tempfile_in(self.workspace.path())?;
        let error_log = tempfile_in(self.workspace.path())?;
        let deadline = Instant::now() + Duration::from_secs(limits()?.wall_seconds + 5);
        let mut child = command
            .stdout(log.try_clone()?)
            .stderr(error_log)
            .spawn()
            .context("launch approved training sandbox")?;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                if let Ok(pid) = i32::try_from(child.id()) {
                    // The unreaped child keeps the process-group ID reserved.
                    unsafe { libc::kill(-pid, libc::SIGKILL) };
                }
                let _ = child.wait();
                bail!("CUDA runner exceeded the wall-clock limit");
            }
            thread::sleep(Duration::from_millis(100));
        };
        ensure!(status.success(), "CUDA runner exited with {status}");
        log.seek(SeekFrom::Start(0))?;
        read_bounded(log, training::MAX_DESCRIPTOR_BYTES)
    }
}

fn write_input(path: &Path, data: &[u8]) -> Result<()> {
    std::fs::write(path, data)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400))?;
    Ok(())
}

fn read_file(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    ensure!(
        file.metadata()?.is_file(),
        "expected a regular training output"
    );
    read_bounded(file, limit)
}

fn read_bounded(file: File, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "CUDA runner output exceeded byte limit"
    );
    Ok(bytes)
}
