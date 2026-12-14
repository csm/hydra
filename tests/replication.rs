#![cfg(feature = "network")]

use hydra_protocol::{ArtifactRef, Digest, Project, Recipe, SignedResult, Task};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Seek},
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
    let mut stdout = tempfile::tempfile().unwrap();
    let mut stderr = tempfile::tempfile().unwrap();
    let mut child = Process(
        command(root, args)
            .stdout(Stdio::from(stdout.try_clone().unwrap()))
            .stderr(Stdio::from(stderr.try_clone().unwrap()))
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(40);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "command timed out: {args:?}");
        thread::sleep(Duration::from_millis(20));
    };
    let mut out = String::new();
    stdout.rewind().unwrap();
    stdout.read_to_string(&mut out).unwrap();
    let mut err = String::new();
    stderr.rewind().unwrap();
    stderr.read_to_string(&mut err).unwrap();
    (status.success(), out, err)
}
fn ok(root: &Path, args: &[&str]) -> String {
    let (success, stdout, stderr) = run(root, args);
    assert!(success, "{args:?}: {stderr}");
    stdout
}
fn serve(root: &Path, label: &str, args: &[&str]) -> (Process, Value) {
    let out = root.join(format!("{label}.out"));
    let err = root.join(format!("{label}.err"));
    let mut process = Process(
        command(root, args)
            .stdout(Stdio::from(fs::File::create(&out).unwrap()))
            .stderr(Stdio::from(fs::File::create(&err).unwrap()))
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let identity = loop {
        if let Ok(identity) = serde_json::from_slice(&fs::read(&out).unwrap()) {
            break identity;
        }
        assert!(
            process.0.try_wait().unwrap().is_none(),
            "{label} exited: {}",
            fs::read_to_string(&err).unwrap()
        );
        assert!(Instant::now() < deadline, "{label} startup timed out");
        thread::sleep(Duration::from_millis(20));
    };
    (process, identity)
}

#[test]
fn standby_replication_recovers_after_rejected_artifact_write() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let project = ok(root, &["keygen", "project.key"]);
    let worker = ok(root, &["keygen", "worker.key"]);
    let active_key = ok(root, &["keygen", "active.key"]);
    let standby_key = ok(root, &["keygen", "standby.key"]);
    let pin = project.trim();
    let data: Vec<u8> = (0..300_000).map(|i| (i % 251) as u8).collect();
    fs::write(root.join("input"), &data).unwrap();
    let input: ArtifactRef =
        serde_json::from_str(&ok(root, &["cache-add", "active/artifacts", "input"])).unwrap();
    let earlier_data = b"accepted before bootstrap";
    fs::write(root.join("earlier-input"), earlier_data).unwrap();
    let earlier_input: ArtifactRef = serde_json::from_str(&ok(
        root,
        &["cache-add", "active/artifacts", "earlier-input"],
    ))
    .unwrap();
    let catalog = Project {
        generation: 5,
        workers: vec![worker.trim().parse().unwrap()],
        tasks: vec![
            Task {
                id: 41,
                input: earlier_input,
                recipe: Recipe::Blake3,
            },
            Task {
                id: 42,
                input,
                recipe: Recipe::Blake3,
            },
        ],
    };
    fs::write(
        root.join("catalog.json"),
        serde_json::to_vec(&catalog).unwrap(),
    )
    .unwrap();
    fs::write(
        root.join("project.json"),
        ok(root, &["sign-project", "project.key", "catalog.json"]),
    )
    .unwrap();
    ok(root, &["init", "active", pin, "project.json"]);
    let earlier: SignedResult = serde_json::from_str(&ok(
        root,
        &["work", "active", pin, "worker.key", "local-cache", "--once"],
    ))
    .unwrap();
    earlier.verify().unwrap();
    assert_eq!(earlier.result.task, 41);
    let authority = json!({"project": pin, "generation": 5, "epoch": 1, "active": active_key.trim(), "standby": standby_key.trim()});
    fs::write(
        root.join("authority.json"),
        serde_json::to_vec(&authority).unwrap(),
    )
    .unwrap();
    fs::write(
        root.join("signed-authority.json"),
        ok(root, &["sign-authority", "project.key", "authority.json"]),
    )
    .unwrap();
    ok(
        root,
        &[
            "bootstrap-standby",
            "active",
            "standby",
            pin,
            "signed-authority.json",
        ],
    );
    let initial_head: Value =
        serde_json::from_slice(&fs::read(root.join("standby/replicated-v1/head.json")).unwrap())
            .unwrap();
    assert_eq!(initial_head["revision"], 1);
    assert_eq!(
        initial_head["state"]["accepted"]["41"],
        serde_json::to_value(&earlier).unwrap()
    );
    let earlier_output = format!("{}\n", Digest(*blake3::hash(earlier_data).as_bytes()));
    assert_eq!(
        fs::read(
            root.join("standby/artifacts")
                .join(earlier.result.output.digest.to_string())
        )
        .unwrap(),
        earlier_output.as_bytes(),
    );
    let (success, _, error) = run(
        root,
        &["work", "active", pin, "worker.key", "local-cache", "--once"],
    );
    assert!(
        !success && error.contains("replicated"),
        "standalone claim must reject replicated state: {error}"
    );
    let (success, _, error) = run(
        root,
        &["serve-standby", "standby", pin, "active.key", "--loopback"],
    );
    assert!(!success, "standby accepted the wrong endpoint key: {error}");
    let (standby, standby_identity) = serve(
        root,
        "standby",
        &["serve-standby", "standby", pin, "standby.key", "--loopback"],
    );
    let standby_addr = standby_identity["loopback_addr"].as_str().unwrap();
    let (active, active_identity) = serve(
        root,
        "active",
        &[
            "serve-coordinator",
            "active",
            pin,
            "active.key",
            "--loopback",
            "--standby-loopback-peer",
            standby_addr,
        ],
    );
    let endpoint = active_identity["endpoint_id"].as_str().unwrap();
    let addr = active_identity["loopback_addr"].as_str().unwrap();
    let work = [
        "work-remote",
        pin,
        endpoint,
        "replay.json",
        "worker.key",
        "worker-cache",
        "--once",
        "--loopback",
        "--loopback-peer",
        addr,
    ];

    // A directory at the expected content-addressed output path makes durable
    // publication fail even when the test runs with elevated filesystem rights.
    let output = format!("{}\n", Digest(*blake3::hash(&data).as_bytes()));
    let output_digest = Digest(*blake3::hash(output.as_bytes()).as_bytes());
    let blocked = root
        .join("standby/artifacts")
        .join(output_digest.to_string());
    fs::create_dir(&blocked).unwrap();
    let (success, _, error) = run(root, &work);
    assert!(
        !success,
        "worker received success despite blocked standby artifact: {error}"
    );
    let read_head = |store: &str| -> Value {
        serde_json::from_slice(&fs::read(root.join(store).join("replicated-v1/head.json")).unwrap())
            .unwrap()
    };
    let active_head = read_head("active");
    let standby_head = read_head("standby");
    assert_eq!(active_head, standby_head);
    assert_eq!(
        standby_head["revision"],
        2,
        "worker failure: {error}; active: {}; standby: {}",
        fs::read_to_string(root.join("active.err")).unwrap(),
        fs::read_to_string(root.join("standby.err")).unwrap()
    );
    assert!(standby_head["state"]["accepted"].get("42").is_none());
    assert_eq!(
        standby_head["state"]["accepted"]["41"],
        serde_json::to_value(&earlier).unwrap()
    );
    let active_head_path = root.join("active/replicated-v1/head.json");
    let stale_head = fs::read(&active_head_path).unwrap();
    fs::remove_dir(&blocked).unwrap();
    // Seed a retained prefix to exercise the offset-adjusted upload source.
    let partial = root
        .join("standby/artifacts/partial")
        .join(output_digest.to_string());
    fs::create_dir_all(partial.parent().unwrap()).unwrap();
    fs::write(&partial, &output.as_bytes()[..17]).unwrap();
    let result: SignedResult = serde_json::from_str(&ok(root, &work)).unwrap();
    result.verify().unwrap();
    assert!(!partial.exists(), "completed partial was not removed");
    assert_eq!(result.result.task, 42);
    assert_eq!(result.result.output.digest, output_digest);
    let active_bytes = fs::read(
        root.join("active/artifacts")
            .join(output_digest.to_string()),
    )
    .unwrap();
    let standby_bytes = fs::read(
        root.join("standby/artifacts")
            .join(output_digest.to_string()),
    )
    .unwrap();
    assert_eq!(active_bytes, output.as_bytes());
    assert_eq!(standby_bytes, active_bytes);
    let active_head = read_head("active");
    let standby_head = read_head("standby");
    assert_eq!(active_head, standby_head);
    assert_eq!(standby_head["revision"], 3);
    assert_eq!(
        standby_head["state"]["accepted"]["42"],
        serde_json::to_value(&result).unwrap()
    );
    // Simulate a standby commit that left the active with a valid stale head.
    drop(active);
    fs::write(&active_head_path, stale_head).unwrap();
    let (active, restarted) = serve(
        root,
        "active-restarted",
        &[
            "serve-coordinator",
            "active",
            pin,
            "active.key",
            "--loopback",
            "--standby-loopback-peer",
            standby_addr,
        ],
    );
    let restarted_addr = restarted["loopback_addr"].as_str().unwrap();
    let restarted_endpoint = restarted["endpoint_id"].as_str().unwrap();
    assert!(
        ok(
            root,
            &[
                "work-remote",
                pin,
                restarted_endpoint,
                "replay.json",
                "worker.key",
                "worker-cache",
                "--once",
                "--loopback",
                "--loopback-peer",
                restarted_addr,
            ]
        )
        .is_empty()
    );
    assert_eq!(
        fs::read(&active_head_path).unwrap(),
        fs::read(root.join("standby/replicated-v1/head.json")).unwrap(),
    );
    assert_eq!(
        fs::read(
            root.join("active/artifacts")
                .join(output_digest.to_string())
        )
        .unwrap(),
        output.as_bytes()
    );
    drop(active);
    drop(standby);
    ok(root, &["verify-recovery", "active", pin]);
    ok(root, &["verify-recovery", "standby", pin]);
    let head_path = root.join("standby/replicated-v1/head.json");
    let original = fs::read(&head_path).unwrap();
    let mut changed: Value = serde_json::from_slice(&original).unwrap();
    changed["revision"] = json!(4);
    fs::write(&head_path, serde_json::to_vec(&changed).unwrap()).unwrap();
    let (success, _, error) = run(root, &["verify-recovery", "standby", pin]);
    assert!(
        !success && error.contains("digest"),
        "changed revision passed recovery: {error}"
    );
    fs::write(&head_path, &original).unwrap();
    ok(root, &["verify-recovery", "standby", pin]);
}
