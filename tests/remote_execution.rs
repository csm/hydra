#![cfg(feature = "network")]

use hydra_protocol::{ArtifactRef, Digest, Project, Recipe, SignedResult, Task};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn command(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hydra"));
    cmd.current_dir(root).args(args);
    cmd
}
fn run(root: &Path, args: &[&str]) -> (bool, String, String) {
    let stdout = tempfile::tempfile().unwrap();
    let stderr = tempfile::tempfile().unwrap();
    let mut process = Process(
        command(root, args)
            .stdout(Stdio::from(stdout.try_clone().unwrap()))
            .stderr(Stdio::from(stderr.try_clone().unwrap()))
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = process.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "command timed out: {args:?}");
        thread::sleep(Duration::from_millis(20));
    };
    use std::io::{Read, Seek};
    let read = |mut file: fs::File| {
        file.rewind().unwrap();
        let mut s = String::new();
        file.read_to_string(&mut s).unwrap();
        s
    };
    (status.success(), read(stdout), read(stderr))
}
fn ok(root: &Path, args: &[&str]) -> String {
    let (success, stdout, stderr) = run(root, args);
    assert!(success, "{args:?}: {stderr}");
    stdout
}

struct Fixture {
    pin: String,
    worker: String,
    endpoint: String,
    addr: String,
    input: ArtifactRef,
    data: Vec<u8>,
    _server: Process,
}

fn fixture(root: &Path, data: Vec<u8>) -> Fixture {
    fixture_with_recipe(root, data, Recipe::Blake3)
}

fn fixture_with_recipe(root: &Path, data: Vec<u8>, recipe: Recipe) -> Fixture {
    let project = ok(root, &["keygen", "project.key"]);
    let worker = ok(root, &["keygen", "worker.key"]);
    ok(root, &["keygen", "endpoint.key"]);
    let pin = project.trim();
    fs::write(root.join("input"), &data).unwrap();
    let input: ArtifactRef =
        serde_json::from_str(&ok(root, &["cache-add", "coordinator/artifacts", "input"])).unwrap();
    let catalog = Project {
        generation: 5,
        workers: vec![worker.trim().parse().unwrap()],
        tasks: vec![Task {
            id: 42,
            input,
            recipe,
        }],
    };
    fs::write(
        root.join("catalog.json"),
        serde_json::to_vec(&catalog).unwrap(),
    )
    .unwrap();
    let signed = ok(root, &["sign-project", "project.key", "catalog.json"]);
    fs::write(root.join("project.json"), signed).unwrap();
    ok(root, &["init", "coordinator", pin, "project.json"]);
    let server_out = root.join("server.out");
    let server_err = root.join("server.err");
    let mut server = Process(
        command(
            root,
            &[
                "serve-coordinator",
                "coordinator",
                pin,
                "endpoint.key",
                "--loopback",
            ],
        )
        .stdout(Stdio::from(fs::File::create(&server_out).unwrap()))
        .stderr(Stdio::from(fs::File::create(&server_err).unwrap()))
        .spawn()
        .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let identity: Value = loop {
        if let Ok(value) = serde_json::from_slice(&fs::read(&server_out).unwrap()) {
            break value;
        }
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "server exited: {}",
            fs::read_to_string(&server_err).unwrap()
        );
        assert!(Instant::now() < deadline, "server startup timed out");
        thread::sleep(Duration::from_millis(20));
    };
    Fixture {
        pin: pin.to_string(),
        worker: worker.trim().to_string(),
        endpoint: identity["endpoint_id"].as_str().unwrap().to_string(),
        addr: identity["loopback_addr"].as_str().unwrap().to_string(),
        input,
        data,
        _server: server,
    }
}

#[test]
fn remote_worker_copies_large_and_empty_artifacts() {
    for size in [0, 2 * 1024 * 1024 + 12345] {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let fx = fixture_with_recipe(root, data, Recipe::Copy);
        let result: SignedResult =
            serde_json::from_str(&ok(root, &fx.args("worker.key", "worker-cache", &[]))).unwrap();
        result.verify().unwrap();
        assert_eq!(result.signer.to_string(), fx.worker);
        assert_eq!(result.result.task, 42);
        assert_eq!(result.result.output, fx.input);
        let status: Value =
            serde_json::from_str(&ok(root, &["status", "coordinator", &fx.pin])).unwrap();
        assert_eq!(
            status["tasks"][0]["accepted"],
            serde_json::to_value(&result).unwrap()
        );
        fs::write(
            root.join("output.json"),
            serde_json::to_vec(&result.result.output).unwrap(),
        )
        .unwrap();
        ok(
            root,
            &[
                "cache-get",
                "coordinator/artifacts",
                "output.json",
                "output",
            ],
        );
        assert_eq!(fs::read(root.join("output")).unwrap(), fx.data);
    }
}

impl Fixture {
    fn args<'a>(&'a self, key: &'a str, cache: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
        let mut args = vec![
            "work-remote",
            &self.pin,
            &self.endpoint,
            "replay.json",
            key,
            cache,
            "--once",
            "--loopback",
            "--loopback-peer",
            &self.addr,
        ];
        args.extend_from_slice(extra);
        args
    }
}

#[test]
fn remote_worker_transfers_and_submits_verified_artifacts() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    ok(root, &["keygen", "outsider.key"]);
    let data: Vec<u8> = (0..300_000).map(|i| (i % 251) as u8).collect();
    let fx = fixture(root, data);
    let (pin, input, data, worker) = (fx.pin.as_str(), fx.input, fx.data.clone(), &fx.worker);
    let args = |key| fx.args(key, "worker-cache", &[]);
    let (success, _, stderr) = run(root, &args("outsider.key"));
    assert!(!success && stderr.contains("allowlist"), "{stderr}");
    let status: Value = serde_json::from_str(&ok(root, &["status", "coordinator", pin])).unwrap();
    assert!(status["tasks"][0]["lease"].is_null());
    assert!(status["tasks"][0]["accepted"].is_null());

    let source = root
        .join("coordinator/artifacts")
        .join(input.digest.to_string());
    let mut corrupt = data.clone();
    corrupt[0] ^= 1;
    fs::write(&source, corrupt).unwrap();
    let (success, _, stderr) = run(root, &args("worker.key"));
    assert!(
        !success && stderr.contains("verify and publish downloaded input"),
        "{stderr}"
    );
    assert!(
        !root
            .join("worker-cache")
            .join(input.digest.to_string())
            .exists()
    );
    let status: Value = serde_json::from_str(&ok(root, &["status", "coordinator", pin])).unwrap();
    assert!(status["tasks"][0]["accepted"].is_null());
    let attempt = status["tasks"][0]["lease"]["attempt"].as_u64().unwrap();
    fs::write(source, &data).unwrap();
    let result: SignedResult = serde_json::from_str(&ok(root, &args("worker.key"))).unwrap();
    result.verify().unwrap();
    assert_eq!(result.signer.to_string(), *worker);
    assert_eq!(result.result.task, 42);
    let status: Value = serde_json::from_str(&ok(root, &["status", "coordinator", pin])).unwrap();
    assert_eq!(result.result.attempt, attempt);
    assert_eq!(
        status["tasks"][0]["accepted"],
        serde_json::to_value(&result).unwrap()
    );
    assert!(ok(root, &args("worker.key")).is_empty());
    fs::write(root.join("input.json"), serde_json::to_vec(&input).unwrap()).unwrap();
    ok(
        root,
        &["cache-get", "worker-cache", "input.json", "worker-input"],
    );
    assert_eq!(fs::read(root.join("worker-input")).unwrap(), data);
    fs::write(
        root.join("output.json"),
        serde_json::to_vec(&result.result.output).unwrap(),
    )
    .unwrap();
    ok(
        root,
        &[
            "cache-get",
            "coordinator/artifacts",
            "output.json",
            "output",
        ],
    );
    assert_eq!(
        fs::read_to_string(root.join("output")).unwrap(),
        format!("{}\n", Digest(*blake3::hash(&data).as_bytes()))
    );
}

fn partial_path(root: &Path, input: ArtifactRef) -> std::path::PathBuf {
    root.join("worker-cache")
        .join("partial")
        .join(input.digest.to_string())
}

fn interrupted_run(root: &Path, fx: &Fixture) -> u64 {
    let (success, _, stderr) = run(
        root,
        &fx.args(
            "worker.key",
            "worker-cache",
            &["--interrupt-input-after", "1048576"],
        ),
    );
    assert!(
        !success && stderr.contains("interrupted for testing"),
        "{stderr}"
    );
    let partial = partial_path(root, fx.input);
    let len = fs::metadata(&partial).unwrap().len();
    assert!(len >= 1_048_576 && len < fx.input.size, "partial {len}");
    assert!(
        !root
            .join("worker-cache")
            .join(fx.input.digest.to_string())
            .exists()
    );
    len
}

#[test]
fn remote_worker_resumes_interrupted_input_transfer() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let data: Vec<u8> = (0..3 * 1024 * 1024 + 12_345)
        .map(|i| (i % 251) as u8)
        .collect();
    let fx = fixture(root, data);
    let retained = interrupted_run(root, &fx);
    let (success, stdout, stderr) = run(root, &fx.args("worker.key", "worker-cache", &[]));
    assert!(success, "{stderr}");
    assert!(
        stderr.contains(&format!(
            "resuming input {} at offset {retained}",
            fx.input.digest
        )),
        "{stderr}"
    );
    let result: SignedResult = serde_json::from_str(&stdout).unwrap();
    result.verify().unwrap();
    assert_eq!(result.signer.to_string(), fx.worker);
    assert!(!partial_path(root, fx.input).exists());
    let published = root.join("worker-cache").join(fx.input.digest.to_string());
    assert_eq!(fs::read(published).unwrap(), fx.data);
}

#[test]
fn remote_worker_discards_corrupt_retained_input() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let data: Vec<u8> = (0..3 * 1024 * 1024 + 12_345)
        .map(|i| (i % 251) as u8)
        .collect();
    let fx = fixture(root, data);
    interrupted_run(root, &fx);
    let partial = partial_path(root, fx.input);
    let mut bytes = fs::read(&partial).unwrap();
    bytes[10] ^= 0xff;
    fs::write(&partial, bytes).unwrap();
    let (success, _, stderr) = run(root, &fx.args("worker.key", "worker-cache", &[]));
    assert!(
        !success && stderr.contains("verify and publish downloaded input"),
        "{stderr}"
    );
    assert!(stderr.contains("resuming input"), "{stderr}");
    assert!(!partial.exists());
    let (success, stdout, stderr) = run(root, &fx.args("worker.key", "worker-cache", &[]));
    assert!(success, "{stderr}");
    assert!(!stderr.contains("resuming input"), "{stderr}");
    let result: SignedResult = serde_json::from_str(&stdout).unwrap();
    result.verify().unwrap();
    assert!(!partial.exists());
}

#[test]
fn fetch_rejects_n0_public_service_without_allow_flag() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = ok(root, &["keygen", "project.key"]);
    let publisher = ok(root, &["keygen", "endpoint.key"]);
    let started = Instant::now();
    let (success, _stdout, stderr) = run(
        root,
        &[
            "fetch-project",
            project.trim(),
            publisher.trim(),
            "replay.json",
            "--relay-url",
            "https://use1-1.relay.n0.iroh.link/",
            "--lookup-url",
            "https://dns.iroh.link/pkarr",
        ],
    );
    assert!(!success, "n0 public service was accepted: {stderr}");
    assert!(stderr.contains("--allow-public-services"), "{stderr}");
    // The policy check runs before any network activity, so this must not wait on the network.
    assert!(started.elapsed() < Duration::from_secs(10), "{stderr}");
}
