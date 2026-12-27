use std::fs::{self, File, Metadata, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::inference::{
    BackendProfile, InferenceRecipe, ShardInput, ShardOutput, StopReason, render_prompt,
};
use hydra_protocol::{ArtifactRef, Sha256};
use reqwest::blocking::{Client, RequestBuilder};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest as _, Sha256 as Sha256Hasher};

use super::Outcome;

const EXECUTION_LIMIT: Duration = Duration::from_secs(10 * 60);
const CLEANUP_RESERVE: Duration = Duration::from_secs(5);
const TERM_GRACE: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const HEALTH_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_STARTUP_LOG_BYTES: usize = 1024 * 1024;
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const LISTENER_MARKER: &str = "listening on http://127.0.0.1:";

#[derive(Clone, Copy, clap::ValueEnum)]
enum Backend {
    Metal,
    Arm64Cpu,
    #[value(name = "x86-64-cpu")]
    X86_64Cpu,
}

impl From<Backend> for BackendProfile {
    fn from(value: Backend) -> Self {
        match value {
            Backend::Metal => Self::Metal,
            Backend::Arm64Cpu => Self::Arm64Cpu,
            Backend::X86_64Cpu => Self::X86_64Cpu,
        }
    }
}

#[derive(Clone, clap::Args)]
pub(crate) struct ExecutorOptions {
    /// Local executable from the pinned llama.cpp release.
    #[arg(long)]
    llama_server: Option<PathBuf>,
    /// SHA-256 of the operator-approved local executable.
    #[arg(long)]
    llama_server_sha256: Option<Sha256>,
    /// Build profile for the local executable.
    #[arg(long, value_enum)]
    backend: Option<Backend>,
    /// Local thread cap for generation and prompt evaluation.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(i32).range(1..))]
    threads: i32,
    /// Number of layers to offload locally. Defaults to 99 for Metal and 0 for CPU.
    #[arg(long, value_parser = clap::value_parser!(i32).range(0..))]
    gpu_layers: Option<i32>,
}

pub(crate) struct Executor {
    executable: PathBuf,
    binary_sha256: Sha256,
    verified_executable: FileStamp,
    backend: BackendProfile,
    threads: i32,
    gpu_layers: i32,
    model: PathBuf,
    verified_model: FileStamp,
    _cache_lock: CacheLock,
}

/// Track the verified file in an operator-owned cache across daemon claims.
#[derive(PartialEq, Eq)]
struct FileStamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl FileStamp {
    fn of(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }

    fn matches(&self, path: &Path) -> Result<bool> {
        let metadata = fs::symlink_metadata(path)?;
        Ok(metadata.is_file() && Self::of(&metadata) == *self)
    }
}

impl ExecutorOptions {
    pub(crate) fn prepare_local(
        self,
        cache_root: &Path,
        model: (ArtifactRef, Sha256),
    ) -> Result<PreparedExecutor> {
        let executable = self
            .llama_server
            .context("inference requires --llama-server")?
            .canonicalize()
            .context("resolve local llama-server")?;
        let binary_sha256 = self
            .llama_server_sha256
            .context("inference requires --llama-server-sha256")?;
        let backend = BackendProfile::from(self.backend.context("inference requires --backend")?);
        let verified_executable = verify_binary(&executable, binary_sha256)?;
        let gpu_layers = self
            .gpu_layers
            .unwrap_or(if backend == BackendProfile::Metal {
                99
            } else {
                0
            });
        ensure!(
            backend == BackendProfile::Metal || gpu_layers == 0,
            "CPU inference profiles require zero GPU layers"
        );

        let cache_lock = lock_cache(cache_root)?;
        Ok(PreparedExecutor {
            executable,
            binary_sha256,
            verified_executable,
            backend,
            threads: self.threads,
            gpu_layers,
            cache_lock,
            model,
        })
    }
}

pub(crate) struct PreparedExecutor {
    executable: PathBuf,
    binary_sha256: Sha256,
    verified_executable: FileStamp,
    backend: BackendProfile,
    threads: i32,
    gpu_layers: i32,
    cache_lock: CacheLock,
    model: (ArtifactRef, Sha256),
}

impl PreparedExecutor {
    pub(crate) fn matches_profile(
        &self,
        backend: BackendProfile,
        sha256: Sha256,
        size: u64,
        threads: u32,
        gpu_layers: u32,
    ) -> bool {
        self.backend == backend
            && self.binary_sha256 == sha256
            && self.verified_executable.size == size
            && i64::from(self.threads) == i64::from(threads)
            && i64::from(self.gpu_layers) == i64::from(gpu_layers)
    }

    pub(crate) fn finish(self, cache: &Cache) -> Result<Executor> {
        let (artifact, sha256) = self.model;
        let started = Instant::now();
        let model = cache.artifact_path(&artifact);
        let metadata = fs::symlink_metadata(&model).context("verify cached inference model")?;
        let verified_model = FileStamp::of(&metadata);
        let pinned = cache
            .open_pinned(artifact, sha256)
            .context("verify cached inference model")?;
        ensure!(
            FileStamp::of(&pinned.metadata()?) == verified_model,
            "cached inference model changed during verification"
        );
        let executor = Executor {
            executable: self.executable,
            binary_sha256: self.binary_sha256,
            verified_executable: self.verified_executable,
            backend: self.backend,
            threads: self.threads,
            gpu_layers: self.gpu_layers,
            model,
            verified_model,
            _cache_lock: self.cache_lock,
        };
        executor.verify_assets()?;
        eprintln!(
            "inference model verified in {:.3}s, backend {:?}, binary {}, threads {}, GPU layers {}",
            started.elapsed().as_secs_f64(),
            executor.backend,
            executor.binary_sha256,
            executor.threads,
            executor.gpu_layers,
        );
        Ok(executor)
    }
}

struct CacheLock(File);

impl Drop for CacheLock {
    fn drop(&mut self) {
        // Release the lock even when a concurrent fork briefly holds an
        // inherited descriptor before close-on-exec takes effect.
        let _ = self.0.unlock();
    }
}

fn lock_cache(cache_root: &Path) -> Result<CacheLock> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(cache_root.join(".inference.lock"))
        .context("open inference cache lock")?;
    ensure!(
        lock.metadata()?.is_file(),
        "inference cache lock is not a regular file"
    );
    match lock.try_lock() {
        Ok(()) => Ok(CacheLock(lock)),
        Err(TryLockError::WouldBlock) => bail!("another inference executor holds the cache lock"),
        Err(TryLockError::Error(error)) => Err(error).context("lock inference cache"),
    }
}

fn verify_binary(path: &Path, expected: Sha256) -> Result<FileStamp> {
    let metadata = fs::symlink_metadata(path).context("inspect local llama-server")?;
    ensure!(
        metadata.is_file() && metadata.mode() & 0o111 != 0,
        "local llama-server must be a regular executable file"
    );
    let stamp = FileStamp::of(&metadata);
    let mut file = File::open(path).context("open local llama-server")?;
    ensure!(
        FileStamp::of(&file.metadata()?) == stamp,
        "local llama-server changed during verification"
    );
    let mut hasher = Sha256Hasher::new();
    io::copy(
        &mut (&mut file).take(metadata.len().saturating_add(1)),
        &mut hasher,
    )
    .context("hash local llama-server")?;
    ensure!(
        Sha256(hasher.finalize().into()) == expected,
        "llama-server SHA-256 does not match the approved digest"
    );
    ensure!(
        stamp.matches(path)?,
        "local llama-server changed during verification"
    );
    Ok(stamp)
}

impl Executor {
    pub(crate) fn verify_assets(&self) -> Result<()> {
        ensure!(
            self.verified_model
                .matches(&self.model)
                .context("inspect verified inference model")?,
            "cached inference model changed since verification",
        );
        ensure!(
            self.verified_executable
                .matches(&self.executable)
                .context("inspect verified llama-server")?,
            "local llama-server changed since verification",
        );
        Ok(())
    }

    pub(crate) fn execute(
        &self,
        recipe: &hydra_protocol::Recipe,
        input: ArtifactRef,
        shard: &ShardInput,
    ) -> Result<Outcome> {
        let dynamic;
        let (settings, add_special) = match recipe {
            hydra_protocol::Recipe::Gsm8k(settings) => {
                settings.validate()?;
                shard.validate()?;
                (settings.as_ref(), true)
            }
            hydra_protocol::Recipe::ModelBoundEvalV1(bound) => {
                bound.validate()?;
                shard.validate_for_rows(bound.source.rows())?;
                dynamic = bound.inference_settings();
                (&dynamic, false)
            }
            _ => anyhow::bail!("task has no inference recipe"),
        };
        self.verify_assets()?;
        verify_binary(&self.executable, self.binary_sha256)?;
        let started = Instant::now();
        let outcome = match self.run(settings, input, shard, started, add_special) {
            Ok(outcome) => {
                eprintln!(
                    "inference row {} finished in {:.3}s",
                    shard.row,
                    started.elapsed().as_secs_f64()
                );
                outcome
            }
            Err(error) => {
                eprintln!(
                    "inference row {} failed after {:.3}s: {error:#}",
                    shard.row,
                    started.elapsed().as_secs_f64()
                );
                Outcome::ExecutionFailed
            }
        };
        if let hydra_protocol::Recipe::ModelBoundEvalV1(bound) = recipe {
            return Ok(Outcome::Evaluated {
                execution: super::EvaluationExecution {
                    model: bound.model,
                    run: bound.run,
                    backend: self.backend,
                    binary_sha256: self.binary_sha256,
                    binary_size: self.verified_executable.size,
                    threads: self.threads.try_into()?,
                    gpu_layers: self.gpu_layers.try_into()?,
                    elapsed_ms: started.elapsed().as_millis().try_into()?,
                },
                outcome: Box::new(outcome),
            });
        }
        Ok(outcome)
    }

    fn run(
        &self,
        recipe: &InferenceRecipe,
        input: ArtifactRef,
        shard: &ShardInput,
        started: Instant,
        add_special: bool,
    ) -> Result<Outcome> {
        let deadline = started + EXECUTION_LIMIT;
        let work_deadline = deadline - CLEANUP_RESERVE;
        let mut credential =
            tempfile::NamedTempFile::new().context("create private llama-server API key file")?;
        let mut random = [0u8; 32];
        getrandom::fill(&mut random).context("generate llama-server API key")?;
        let key = Sha256(random).to_string();
        writeln!(credential, "{key}").context("write llama-server API key")?;
        let mut authorization = HeaderValue::from_str(&format!("Bearer {key}"))?;
        authorization.set_sensitive(true);

        let log = tempfile::tempfile().context("open private llama-server startup log")?;
        let mut child = ManagedChild(
            self.command(recipe, credential.path())
                .stderr(log.try_clone()?)
                .spawn()
                .context("start approved llama-server")?,
        );
        let result = (|| {
            let port = child.wait_for_listener(&log, work_deadline)?;
            let client = local_client()?;
            let base = format!("http://127.0.0.1:{port}");
            loop {
                child.ensure_running()?;
                let attempt_deadline = (Instant::now() + HEALTH_TIMEOUT).min(work_deadline);
                if let Ok(Health { status }) =
                    read_json(client.get(format!("{base}/health")), attempt_deadline)
                    && status == "ok"
                {
                    break;
                }
                sleep_before(work_deadline, POLL_INTERVAL)?;
            }
            eprintln!(
                "inference row {} server ready in {:.3}s",
                shard.row,
                started.elapsed().as_secs_f64()
            );
            drop(credential);

            let post = |path, payload: serde_json::Value| {
                client
                    .post(format!("{base}/{path}"))
                    .header(AUTHORIZATION, authorization.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(payload.to_string())
            };
            child.ensure_running()?;
            let prompt = render_prompt(&shard.question);
            let tokenization: Tokenization = read_json(
                post(
                    "tokenize",
                    json!({
                        "content": &prompt,
                        "add_special": add_special,
                        "parse_special": true,
                    }),
                ),
                work_deadline,
            )
            .context("tokenize inference prompt")?;
            let prompt_tokens = u32::try_from(tokenization.tokens.len())?;
            ensure!(
                prompt_tokens != 0,
                "llama-server returned an empty tokenization"
            );
            if prompt_tokens > recipe.max_prompt_tokens {
                return Ok(Outcome::PromptTooLong { prompt_tokens });
            }

            // Phase 4 uses the exact IDs measured by preflight, with no implicit BOS/EOS.
            let prompt = if add_special {
                json!(prompt)
            } else {
                json!(tokenization.tokens)
            };
            child.ensure_running()?;
            let completion: Completion = read_json(
                post(
                    "completion",
                    json!({
                        "prompt": prompt,
                        "stream": false,
                        "seed": recipe.seed,
                        "temperature": recipe.temperature,
                        "top_k": recipe.top_k,
                        "n_predict": recipe.max_generated_tokens,
                        "cache_prompt": recipe.prompt_cache,
                        "stop": [&recipe.stop_word],
                    }),
                ),
                work_deadline,
            )
            .context("generate inference completion")?;
            child.ensure_running()?;
            Ok(Outcome::Completed {
                output: completion.output(recipe, input, prompt_tokens, self)?,
            })
        })();
        child.finish(deadline)?;
        result
    }

    fn command(&self, recipe: &InferenceRecipe, credential: &Path) -> Command {
        let mut command = Command::new(&self.executable);
        // The pinned build is self-contained. Keep the user and system scratch
        // locations for platform runtime caches and leave configuration and
        // credentials from the worker environment out of the subprocess.
        command.env_clear();
        for name in ["HOME", "TMPDIR"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .arg("--model")
            .arg(&self.model)
            .arg("--api-key-file")
            .arg(credential)
            .args(["--host", "127.0.0.1", "--port", "0"])
            .args(["--parallel", &recipe.parallel_slots.to_string()])
            .args(["--threads", &self.threads.to_string()])
            .args(["--threads-batch", &self.threads.to_string()])
            .args(["--n-gpu-layers", &self.gpu_layers.to_string()])
            .args(["--ctx-size", &recipe.context_size.to_string()])
            .args(["--batch-size", &recipe.batch_size.to_string()])
            .args(["--ubatch-size", &recipe.microbatch_size.to_string()])
            .args(["--cache-ram", &recipe.cache_ram_mib.to_string()])
            .args([
                "--no-cache-idle-slots",
                "--no-cache-prompt",
                "--no-context-shift",
            ])
            .args(["--flash-attn", "off", "--offline", "--no-ui", "--no-slots"])
            .args(["--cors-origins", "localhost", "--log-colors", "off"]);
        command
    }
}

fn remaining(deadline: Instant) -> Result<Duration> {
    let duration = deadline.saturating_duration_since(Instant::now());
    ensure!(!duration.is_zero(), "inference execution deadline reached");
    Ok(duration)
}

fn sleep_before(deadline: Instant, interval: Duration) -> Result<()> {
    thread::sleep(remaining(deadline)?.min(interval));
    Ok(())
}

fn local_client() -> Result<Client> {
    // Cargo can unify Iroh's reqwest TLS support with the loopback client.
    // Configure its connector without changing the process-wide provider.
    #[expect(
        deprecated,
        reason = "inference uses loopback HTTP and ring is already linked"
    )]
    let provider = rustls::crypto::ring::default_provider();
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    Ok(Client::builder()
        .tls_backend_preconfigured(tls)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .http1_only()
        .build()?)
}

fn read_json<T: serde::de::DeserializeOwned>(
    request: RequestBuilder,
    deadline: Instant,
) -> Result<T> {
    let mut response = request
        .timeout(remaining(deadline)?)
        .send()
        .map_err(|error| {
            if error.is_timeout() {
                anyhow::Error::new(error).context("inference HTTP deadline reached")
            } else {
                error.into()
            }
        })?;
    ensure!(
        response.status().is_success(),
        "llama-server returned HTTP {}",
        response.status()
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size <= MAX_RESPONSE_BYTES as u64),
        "llama-server response exceeds its byte limit"
    );
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        remaining(deadline)?;
        let count = response.read(&mut chunk);
        remaining(deadline)?;
        let count = count?;
        if count == 0 {
            break;
        }
        ensure!(
            bytes.len() + count <= MAX_RESPONSE_BYTES,
            "llama-server response exceeds its byte limit"
        );
        bytes.extend_from_slice(&chunk[..count]);
    }
    remaining(deadline)?;
    serde_json::from_slice(&bytes).map_err(|error| {
        anyhow::anyhow!(
            "invalid llama-server JSON response at line {}, column {}",
            error.line(),
            error.column(),
        )
    })
}

#[derive(Deserialize)]
struct Health {
    status: String,
}

#[derive(Deserialize)]
struct Tokenization {
    tokens: Vec<i32>,
}

#[derive(Deserialize)]
struct Completion {
    content: String,
    stop: bool,
    stop_type: String,
    stopping_word: String,
    truncated: bool,
    tokens_evaluated: u32,
    tokens_predicted: u32,
}

impl Completion {
    fn output(
        self,
        recipe: &InferenceRecipe,
        input: ArtifactRef,
        prompt_tokens: u32,
        executor: &Executor,
    ) -> Result<ShardOutput> {
        ensure!(
            self.stop && self.tokens_evaluated == prompt_tokens,
            "llama-server completion did not match the tokenized prompt"
        );
        let stop = match self.stop_type.as_str() {
            "eos" => StopReason::Eos,
            "word" if self.stopping_word == recipe.stop_word => StopReason::Word,
            "limit" => StopReason::Limit,
            _ => StopReason::Unknown,
        };
        let output = ShardOutput {
            input,
            backend: executor.backend,
            binary_sha256: executor.binary_sha256,
            stop,
            truncated: self.truncated,
            prompt_tokens,
            generated_tokens: self.tokens_predicted,
            text: self.content,
        };
        output.validate_with_prompt_limit(recipe.max_prompt_tokens)?;
        Ok(output)
    }
}

struct ManagedChild(Child);

impl ManagedChild {
    fn ensure_running(&mut self) -> Result<()> {
        if let Some(status) = self.0.try_wait()? {
            bail!("llama-server exited during inference ({status})");
        }
        Ok(())
    }

    fn wait_for_listener(&mut self, log: &File, deadline: Instant) -> Result<u16> {
        // Let llama-server bind its own ephemeral TCP port. Its startup log
        // confirms the bound socket before any request to that port is sent.
        let mut log_bytes = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut parsed = 0;
        loop {
            remaining(deadline)?;
            self.ensure_running()?;
            let count = log.read_at(&mut chunk, log_bytes.len() as u64)?;
            ensure!(
                log_bytes.len() + count <= MAX_STARTUP_LOG_BYTES,
                "llama-server startup log exceeded its byte limit"
            );
            log_bytes.extend_from_slice(&chunk[..count]);
            while let Some(newline) = log_bytes[parsed..].iter().position(|&byte| byte == b'\n') {
                let end = parsed + newline;
                if let Some(port) = listener_port(&log_bytes[parsed..end]) {
                    return Ok(port);
                }
                parsed = end + 1;
            }
            sleep_before(deadline, POLL_INTERVAL)?;
        }
    }

    fn finish(&mut self, deadline: Instant) -> Result<()> {
        if self.0.try_wait()?.is_some() {
            remaining(deadline)?;
            return Ok(());
        }
        let pid = i32::try_from(self.0.id())?;
        // A Child owns the PID until it is reaped, so this cannot signal a
        // reused PID. If it exits after try_wait, the OS retains that PID.
        unsafe { libc::kill(pid, libc::SIGTERM) };
        let terminate_by = (Instant::now() + TERM_GRACE).min(deadline - Duration::from_secs(1));
        loop {
            if self.0.try_wait()?.is_some() {
                remaining(deadline)?;
                return Ok(());
            }
            let grace = terminate_by.saturating_duration_since(Instant::now());
            if grace.is_zero() {
                break;
            }
            thread::sleep(grace.min(POLL_INTERVAL));
        }
        self.0.kill().context("force-stop llama-server")?;
        self.0.wait().context("reap llama-server")?;
        remaining(deadline)?;
        Ok(())
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn listener_port(line: &[u8]) -> Option<u16> {
    let (_, port) = std::str::from_utf8(line)
        .ok()?
        .split_once(LISTENER_MARKER)?;
    port.trim().parse().ok().filter(|&port| port != 0)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::process::ExitStatusExt;

    use super::*;

    #[test]
    fn listener_must_be_an_assigned_ipv4_loopback_port() {
        assert_eq!(
            listener_port(b"srv server_on_lis: listening on http://127.0.0.1:31918"),
            Some(31918)
        );
        assert_eq!(listener_port(b"listening on http://0.0.0.0:31918"), None);
        assert_eq!(listener_port(b"listening on http://127.0.0.1:0"), None);
        assert_eq!(
            listener_port(b"listening on http://127.0.0.1:31918/off-site"),
            None
        );
    }

    #[test]
    fn inference_cache_lock_excludes_a_second_executor() {
        let dir = tempfile::tempdir().unwrap();
        let lock = lock_cache(dir.path()).unwrap();
        assert!(lock_cache(dir.path()).is_err());
        drop(lock);
        assert!(lock_cache(dir.path()).is_ok());
    }

    fn serve_once(
        reply: impl FnOnce(TcpStream) + Send + 'static,
    ) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/completion", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut request = String::new();
            loop {
                let mut line = String::new();
                let count = reader.read_line(&mut line).unwrap();
                if count == 0 || line == "\r\n" {
                    break;
                }
                request.push_str(&line);
            }
            reply(stream);
            request
        });
        (address, server)
    }

    #[test]
    fn local_http_does_not_follow_authenticated_redirects() {
        let (address, server) = serve_once(|mut stream| {
            stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /capture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let client = local_client().unwrap();
        let request = client.get(address).bearer_auth("fixture-key");
        let error =
            read_json::<serde_json::Value>(request, Instant::now() + Duration::from_secs(2))
                .unwrap_err();
        assert!(error.to_string().contains("302"), "{error:#}");
        assert!(
            server
                .join()
                .unwrap()
                .to_ascii_lowercase()
                .contains("authorization: bearer fixture-key")
        );
    }

    #[test]
    fn local_http_bounds_response_size_and_body_time() {
        let (address, server) = serve_once(|mut stream| {
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                MAX_RESPONSE_BYTES + 1
            )
            .unwrap();
        });
        let client = local_client().unwrap();
        let error = read_json::<serde_json::Value>(
            client.get(address),
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap_err();
        assert!(error.to_string().contains("byte limit"), "{error:#}");
        server.join().unwrap();

        let (address, server) = serve_once(|mut stream| {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{")
                .unwrap();
            thread::sleep(Duration::from_millis(500));
            let _ = stream.write_all(b"}");
        });
        let error = read_json::<serde_json::Value>(
            client.get(address),
            Instant::now() + Duration::from_millis(200),
        )
        .unwrap_err();
        assert!(error.to_string().contains("deadline"), "{error:#}");
        server.join().unwrap();
    }

    #[test]
    fn startup_failure_kills_and_reaps_term_resistant_child() {
        let log = tempfile::tempfile().unwrap();
        let mut child = ManagedChild(
            Command::new("/bin/sh")
                .args(["-c", "trap '' TERM; echo running >&2; exec /bin/sleep 30"])
                .stderr(log.try_clone().unwrap())
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        let work_deadline = start + Duration::from_millis(150);
        let deadline = work_deadline + Duration::from_secs(2);
        assert!(child.wait_for_listener(&log, work_deadline).is_err());
        assert!(log.metadata().unwrap().len() > 0);
        child.finish(deadline).unwrap();
        assert_eq!(
            child.0.try_wait().unwrap().unwrap().signal(),
            Some(libc::SIGKILL)
        );
    }
}
