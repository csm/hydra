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
    let state_dir = root.join("worker-cache/worker-state");
    let state_path = fs::read_dir(&state_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .expect("worker state JSON");
    let pending_state = fs::read(&state_path).unwrap();
    let pending: Value = serde_json::from_slice(&pending_state).unwrap();
    let pending_result: SignedResult = serde_json::from_value(pending["pending"].clone()).unwrap();
    pending_result.verify().unwrap();
    assert_eq!(pending_result.result.task, 42);
    assert_eq!(pending["authority"]["authority"]["epoch"], 1);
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
    assert_eq!(serde_json::to_value(&result).unwrap(), pending["pending"]);
    let resolved: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert!(resolved["pending"].is_null());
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
    drop(standby);
    fs::write(
        root.join("promotion-raw.json"),
        serde_json::to_vec(&json!({"project": pin, "generation": 5, "epoch": 2, "active": standby_key.trim(), "standby": null})).unwrap(),
    ).unwrap();
    fs::write(
        root.join("promotion.json"),
        ok(
            root,
            &["sign-authority", "project.key", "promotion-raw.json"],
        ),
    )
    .unwrap();
    ok(root, &["promote-standby", "standby", pin, "promotion.json"]);
    let promoted_path = root.join("standby/replicated-v1/head.json");
    let promoted_head = fs::read(&promoted_path).unwrap();
    let promoted: Value = serde_json::from_slice(&promoted_head).unwrap();
    assert_eq!(promoted["revision"], 4);
    assert_eq!(promoted["state"]["accepted"]["42"], pending["pending"]);
    // Restore the exact durable worker state from before its successful reply.
    fs::write(&state_path, &pending_state).unwrap();
    let (promoted_service, promoted_identity) = serve(
        root,
        "replay-promoted",
        &[
            "serve-coordinator",
            "standby",
            pin,
            "standby.key",
            "--loopback",
        ],
    );
    let promoted_addr = promoted_identity["loopback_addr"].as_str().unwrap();
    let replayed: SignedResult = serde_json::from_str(&ok(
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
            "--standby-loopback-peer",
            promoted_addr,
            "--authority",
            "signed-authority.json",
        ],
    ))
    .unwrap();
    replayed.verify().unwrap();
    assert_eq!(serde_json::to_value(&replayed).unwrap(), pending["pending"]);
    assert_eq!(fs::read(&promoted_path).unwrap(), promoted_head);
    let after_replay: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert!(after_replay["pending"].is_null());
    assert_eq!(after_replay["authority"]["authority"]["epoch"], 2);

    // Preserve the higher authority and reintroduce the outstanding signed result.
    // A connection to the former active cannot retire it or roll back the epoch.
    let mut regression = after_replay.clone();
    regression["pending"] = pending["pending"].clone();
    fs::write(&state_path, serde_json::to_vec(&regression).unwrap()).unwrap();
    drop(promoted_service);
    let (success, _, error) = run(
        root,
        &[
            "work-remote",
            pin,
            standby_key.trim(),
            "replay.json",
            "worker.key",
            "worker-cache",
            "--once",
            "--loopback",
            "--loopback-peer",
            restarted_addr,
        ],
    );
    assert!(
        !success,
        "former active resolved a higher-epoch pending result: {error}"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&state_path).unwrap()).unwrap(),
        regression
    );
    assert_eq!(fs::read(&promoted_path).unwrap(), promoted_head);
    drop(active);
    ok(root, &["verify-recovery", "active", pin]);
    ok(root, &["verify-recovery", "standby", pin]);
    let head_path = root.join("standby/replicated-v1/head.json");
    let original = fs::read(&head_path).unwrap();
    let mut changed: Value = serde_json::from_slice(&original).unwrap();
    changed["revision"] = json!(5);
    fs::write(&head_path, serde_json::to_vec(&changed).unwrap()).unwrap();
    let (success, _, error) = run(root, &["verify-recovery", "standby", pin]);
    assert!(
        !success && error.contains("digest"),
        "changed revision passed recovery: {error}"
    );
    fs::write(&head_path, &original).unwrap();
    ok(root, &["verify-recovery", "standby", pin]);
}

#[test]
fn promoted_standby_fences_old_active_and_recovers_work() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let project = ok(root, &["keygen", "project.key"]);
    let worker = ok(root, &["keygen", "worker.key"]);
    let active_key = ok(root, &["keygen", "active.key"]);
    let standby_key = ok(root, &["keygen", "standby.key"]);
    let other_key = ok(root, &["keygen", "other.key"]);
    let pin = project.trim();
    let earlier_data = b"already committed";
    let pending_data = b"interrupted before standby commit";
    let replacement_data = b"work after restoring redundancy";
    fs::write(root.join("earlier"), earlier_data).unwrap();
    fs::write(root.join("pending"), pending_data).unwrap();
    fs::write(root.join("replacement-input"), replacement_data).unwrap();
    let earlier_input: ArtifactRef =
        serde_json::from_str(&ok(root, &["cache-add", "active/artifacts", "earlier"])).unwrap();
    let pending_input: ArtifactRef =
        serde_json::from_str(&ok(root, &["cache-add", "active/artifacts", "pending"])).unwrap();
    let replacement_input: ArtifactRef = serde_json::from_str(&ok(
        root,
        &["cache-add", "active/artifacts", "replacement-input"],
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
                input: pending_input,
                recipe: Recipe::Blake3,
            },
            Task {
                id: 43,
                input: replacement_input,
                recipe: Recipe::Blake3,
            },
            Task {
                id: 44,
                input: replacement_input,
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
    let sign = |file: &str, epoch: u64, active: &str, standby: Option<&str>, key: &str| {
        let raw = format!("{file}.raw");
        fs::write(root.join(&raw), serde_json::to_vec(&json!({"project": pin, "generation": 5, "epoch": epoch, "active": active, "standby": standby})).unwrap()).unwrap();
        fs::write(root.join(file), ok(root, &["sign-authority", key, &raw])).unwrap();
    };
    sign(
        "initial.json",
        1,
        active_key.trim(),
        Some(standby_key.trim()),
        "project.key",
    );
    sign("promoted.json", 2, standby_key.trim(), None, "project.key");
    sign("stale.json", 1, standby_key.trim(), None, "project.key");
    sign(
        "wrong-active.json",
        2,
        other_key.trim(),
        None,
        "project.key",
    );
    let mut forged: Value =
        serde_json::from_slice(&fs::read(root.join("promoted.json")).unwrap()).unwrap();
    forged["authority"]["active"] = json!(other_key.trim());
    fs::write(
        root.join("wrong-signer.json"),
        serde_json::to_vec(&forged).unwrap(),
    )
    .unwrap();
    ok(
        root,
        &[
            "bootstrap-standby",
            "active",
            "standby",
            pin,
            "initial.json",
        ],
    );
    let (standby, standby_identity) = serve(
        root,
        "promotion-standby",
        &["serve-standby", "standby", pin, "standby.key", "--loopback"],
    );
    let standby_addr = standby_identity["loopback_addr"].as_str().unwrap();
    let (active, active_identity) = serve(
        root,
        "promotion-active",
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
    let active_addr = active_identity["loopback_addr"].as_str().unwrap();
    let active_endpoint = active_identity["endpoint_id"].as_str().unwrap();
    let output = format!("{}\n", Digest(*blake3::hash(pending_data).as_bytes()));
    let digest = Digest(*blake3::hash(output.as_bytes()).as_bytes());
    let blocked = root.join("standby/artifacts").join(digest.to_string());
    fs::create_dir(&blocked).unwrap();
    let (success, _, _) = run(
        root,
        &[
            "work-remote",
            pin,
            active_endpoint,
            "replay.json",
            "worker.key",
            "worker-cache",
            "--once",
            "--loopback",
            "--loopback-peer",
            active_addr,
        ],
    );
    assert!(
        !success,
        "a result without a standby commit was acknowledged"
    );
    fs::remove_dir(&blocked).unwrap();
    let head_path = root.join("standby/replicated-v1/head.json");
    let old_head: Value = serde_json::from_slice(&fs::read(&head_path).unwrap()).unwrap();
    assert_eq!(old_head["revision"], 2);
    assert_eq!(
        old_head["state"]["accepted"]["41"],
        serde_json::to_value(&earlier).unwrap()
    );
    assert!(old_head["state"]["accepted"].get("42").is_none());
    let previous_attempt = old_head["state"]["last_attempt"].as_u64().unwrap();
    for invalid in ["stale.json", "wrong-active.json", "wrong-signer.json"] {
        let (success, _, error) = run(root, &["promote-standby", "standby", pin, invalid]);
        assert!(!success, "promotion accepted {invalid}: {error}");
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&head_path).unwrap()).unwrap(),
            old_head
        );
    }
    let earlier_path = root
        .join("standby/artifacts")
        .join(earlier.result.output.digest.to_string());
    let saved = fs::read(&earlier_path).unwrap();
    fs::write(&earlier_path, vec![0; saved.len()]).unwrap();
    let (success, _, error) = run(root, &["promote-standby", "standby", pin, "promoted.json"]);
    assert!(
        !success,
        "promotion accepted corrupted recovery data: {error}"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&head_path).unwrap()).unwrap(),
        old_head
    );
    fs::write(&earlier_path, &saved).unwrap();
    ok(root, &["promote-standby", "standby", pin, "promoted.json"]);
    let promoted: Value = serde_json::from_slice(&fs::read(&head_path).unwrap()).unwrap();
    assert_eq!(promoted["revision"], 3);
    assert_eq!(
        promoted["state"]["accepted"]["41"],
        serde_json::to_value(&earlier).unwrap()
    );
    // Both original processes remain live. The standby reads the durable
    // fence and refuses to confirm authority for the old active.
    let (success, _, error) = run(
        root,
        &[
            "work-remote",
            pin,
            active_endpoint,
            "old-replay.json",
            "worker.key",
            "old-cache",
            "--once",
            "--loopback",
            "--loopback-peer",
            active_addr,
        ],
    );
    assert!(
        !success,
        "old active acknowledged work after promotion: {error}"
    );
    drop(standby);
    let (promoted_service, identity) = serve(
        root,
        "promoted",
        &[
            "serve-coordinator",
            "standby",
            pin,
            "standby.key",
            "--loopback",
        ],
    );
    let promoted_addr = identity["loopback_addr"].as_str().unwrap();
    let result: SignedResult = serde_json::from_str(&ok(
        root,
        &[
            "work-remote",
            pin,
            active_endpoint,
            "replay.json",
            "worker.key",
            "worker-cache",
            "--once",
            "--loopback",
            "--loopback-peer",
            active_addr,
            "--standby-loopback-peer",
            promoted_addr,
            "--authority",
            "initial.json",
        ],
    ))
    .unwrap();
    result.verify().unwrap();
    assert_eq!(result.result.task, 42);
    assert!(result.result.attempt > previous_attempt);
    assert_eq!(result.result.output.digest, digest);
    let committed: Value = serde_json::from_slice(&fs::read(&head_path).unwrap()).unwrap();
    assert_eq!(
        committed["state"]["accepted"]["41"],
        serde_json::to_value(&earlier).unwrap()
    );
    assert_eq!(
        committed["state"]["accepted"]["42"],
        serde_json::to_value(&result).unwrap()
    );
    drop(promoted_service);
    drop(active);
    ok(root, &["verify-recovery", "standby", pin]);
    let (restarted, _) = serve(
        root,
        "promoted-restarted",
        &[
            "serve-coordinator",
            "standby",
            pin,
            "standby.key",
            "--loopback",
        ],
    );
    drop(restarted);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&head_path).unwrap()).unwrap(),
        committed
    );

    // An uncommitted submission leaves a live lease on the promoted host.
    // Replacement must preserve it and the attempt high-water mark.
    let (single_copy, identity) = serve(
        root,
        "replacement-single-copy",
        &[
            "serve-coordinator",
            "standby",
            pin,
            "standby.key",
            "--loopback",
        ],
    );
    let single_addr = identity["loopback_addr"].as_str().unwrap();
    let output = format!("{}\n", Digest(*blake3::hash(replacement_data).as_bytes()));
    let output_digest = Digest(*blake3::hash(output.as_bytes()).as_bytes());
    let blocked = root
        .join("standby/artifacts")
        .join(output_digest.to_string());
    fs::create_dir(&blocked).unwrap();
    let work = [
        "work-remote",
        pin,
        standby_key.trim(),
        "replay.json",
        "worker.key",
        "worker-cache",
        "--once",
        "--loopback",
        "--loopback-peer",
        single_addr,
    ];
    let (success, _, error) = run(root, &work);
    assert!(!success, "blocked submission was acknowledged: {error}");
    fs::remove_dir(&blocked).unwrap();
    drop(single_copy);
    let before: Value = serde_json::from_slice(&fs::read(&head_path).unwrap()).unwrap();
    assert!(before["state"]["last_attempt"].as_u64().unwrap() > previous_attempt);
    assert!(before["state"]["accepted"].get("43").is_none());

    sign(
        "replacement.json",
        3,
        standby_key.trim(),
        Some(other_key.trim()),
        "project.key",
    );
    sign(
        "replacement-gap.json",
        4,
        standby_key.trim(),
        Some(other_key.trim()),
        "project.key",
    );
    sign(
        "replacement-wrong-active.json",
        3,
        active_key.trim(),
        Some(other_key.trim()),
        "project.key",
    );
    for invalid in ["replacement-gap.json", "replacement-wrong-active.json"] {
        let (success, _, error) = run(
            root,
            &["bootstrap-standby", "standby", "replacement", pin, invalid],
        );
        assert!(!success, "replacement accepted {invalid}: {error}");
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&head_path).unwrap()).unwrap(),
            before
        );
    }
    // A previously replicated directory from the old authority is not a
    // replacement seed, and must not change either durable head.
    let old_active_head = fs::read(root.join("active/replicated-v1/head.json")).unwrap();
    let (success, _, error) = run(
        root,
        &[
            "bootstrap-standby",
            "standby",
            "active",
            pin,
            "replacement.json",
        ],
    );
    assert!(
        !success,
        "replacement accepted incompatible target: {error}"
    );
    assert_eq!(
        fs::read(root.join("active/replicated-v1/head.json")).unwrap(),
        old_active_head
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&head_path).unwrap()).unwrap(),
        before
    );
    let blocked_seed = root
        .join("replacement/artifacts")
        .join(replacement_input.digest.to_string());
    fs::create_dir_all(&blocked_seed).unwrap();
    // Model an interrupted intent write before the source fence, followed by
    // a single-copy mutation. The retry must use the latest source snapshot.
    let authority: Value =
        serde_json::from_slice(&fs::read(root.join("replacement.json")).unwrap()).unwrap();
    let intent_path = root.join("standby/replicated-v1/bootstrap-intent.json");
    fs::write(
        &intent_path,
        serde_json::to_vec(&json!({
            "authority": authority,
            "revision": before["revision"],
            "digest": before["digest"],
            "standby": root.join("replacement").canonicalize().unwrap(),
            "complete": false
        }))
        .unwrap(),
    )
    .unwrap();
    let (success, _, error) = run(
        root,
        &[
            "bootstrap-standby",
            "standby",
            "replacement",
            pin,
            "replacement.json",
        ],
    );
    assert!(!success, "replacement accepted blocked artifact: {error}");
    let fenced: Value = serde_json::from_slice(&fs::read(&head_path).unwrap()).unwrap();
    assert_eq!(
        fenced["revision"].as_u64().unwrap(),
        before["revision"].as_u64().unwrap() + 1
    );
    assert_eq!(fenced["state"], before["state"]);
    fs::remove_dir(&blocked_seed).unwrap();
    ok(
        root,
        &[
            "bootstrap-standby",
            "standby",
            "replacement",
            pin,
            "replacement.json",
        ],
    );
    let replaced: Value = serde_json::from_slice(&fs::read(&head_path).unwrap()).unwrap();
    assert_eq!(replaced, fenced);
    assert_eq!(
        replaced["revision"].as_u64().unwrap(),
        before["revision"].as_u64().unwrap() + 1
    );
    assert_eq!(replaced["state"], before["state"]);
    assert_eq!(replaced["authority"]["authority"]["epoch"], 3);
    let replacement_head = root.join("replacement/replicated-v1/head.json");
    assert_eq!(
        fs::read(&replacement_head).unwrap(),
        fs::read(&head_path).unwrap()
    );
    assert_eq!(
        fs::read(
            root.join("replacement/artifacts")
                .join(earlier.result.output.digest.to_string())
        )
        .unwrap(),
        saved
    );
    ok(
        root,
        &[
            "bootstrap-standby",
            "standby",
            "replacement",
            pin,
            "replacement.json",
        ],
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&head_path).unwrap()).unwrap(),
        replaced
    );
    // Once the pair has been seeded, a missing destination cannot authorize
    // recreating an old snapshot if the standby has advanced independently.
    fs::rename(root.join("replacement"), root.join("saved-replacement")).unwrap();
    let (success, _, error) = run(
        root,
        &[
            "bootstrap-standby",
            "standby",
            "replacement",
            pin,
            "replacement.json",
        ],
    );
    assert!(
        !success && error.contains("cannot be seeded again"),
        "{error}"
    );
    fs::remove_dir_all(root.join("replacement")).unwrap();
    fs::rename(root.join("saved-replacement"), root.join("replacement")).unwrap();
    ok(root, &["verify-recovery", "replacement", pin]);

    let (replacement_service, identity) = serve(
        root,
        "replacement-standby",
        &[
            "serve-standby",
            "replacement",
            pin,
            "other.key",
            "--loopback",
        ],
    );
    let replacement_addr = identity["loopback_addr"].as_str().unwrap();
    let (restored, identity) = serve(
        root,
        "replacement-active",
        &[
            "serve-coordinator",
            "standby",
            pin,
            "standby.key",
            "--loopback",
            "--standby-loopback-peer",
            replacement_addr,
        ],
    );
    let restored_addr = identity["loopback_addr"].as_str().unwrap();
    let result: SignedResult = serde_json::from_str(&ok(
        root,
        &[
            "work-remote",
            pin,
            standby_key.trim(),
            "replay.json",
            "worker.key",
            "worker-cache",
            "--once",
            "--loopback",
            "--loopback-peer",
            restored_addr,
        ],
    ))
    .unwrap();
    assert_eq!(result.result.task, 43);
    assert_eq!(
        result.result.attempt,
        before["state"]["last_attempt"].as_u64().unwrap()
    );
    assert_eq!(result.result.output.digest, output_digest);
    assert_eq!(
        fs::read(&head_path).unwrap(),
        fs::read(&replacement_head).unwrap()
    );
    assert_eq!(
        fs::read(
            root.join("replacement/artifacts")
                .join(output_digest.to_string())
        )
        .unwrap(),
        output.as_bytes()
    );
    let worker_state = fs::read_dir(root.join("worker-cache/worker-state"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let state: Value = serde_json::from_slice(&fs::read(&worker_state).unwrap()).unwrap();
    assert_eq!(state["authority"]["authority"]["epoch"], 3);

    // The worker has learned epoch 3. Promote the replacement while the old
    // active remains live, then reconnect using endpoint-specific addresses.
    drop(replacement_service);
    sign(
        "second-promotion.json",
        4,
        other_key.trim(),
        None,
        "project.key",
    );
    ok(
        root,
        &[
            "promote-standby",
            "replacement",
            pin,
            "second-promotion.json",
        ],
    );
    let promoted_again: Value =
        serde_json::from_slice(&fs::read(&replacement_head).unwrap()).unwrap();
    assert_eq!(
        promoted_again["state"]["accepted"]["43"],
        serde_json::to_value(&result).unwrap()
    );
    let (new_active, identity) = serve(
        root,
        "replacement-promoted",
        &[
            "serve-coordinator",
            "replacement",
            pin,
            "other.key",
            "--loopback",
        ],
    );
    let new_addr = identity["loopback_addr"].as_str().unwrap();
    let new_binding = format!("{}={}", other_key.trim(), new_addr);
    let result: SignedResult = serde_json::from_str(&ok(
        root,
        &[
            "work-remote",
            pin,
            standby_key.trim(),
            "replay.json",
            "worker.key",
            "worker-cache",
            "--once",
            "--loopback",
            "--loopback-peer",
            restored_addr,
            "--coordinator-loopback-peer",
            &new_binding,
        ],
    ))
    .unwrap();
    assert_eq!(result.result.task, 44);
    let final_head: Value = serde_json::from_slice(&fs::read(&replacement_head).unwrap()).unwrap();
    assert_eq!(
        final_head["state"]["accepted"]["44"],
        serde_json::to_value(&result).unwrap()
    );
    assert_eq!(final_head["authority"]["authority"]["epoch"], 4);
    drop(new_active);
    drop(restored);
}
