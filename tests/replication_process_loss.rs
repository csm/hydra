#![cfg(all(feature = "network", debug_assertions))]

use hydra_protocol::{ArtifactRef, Project, Recipe, SignedResult, Task};
use serde_json::{Value, json};
#[path = "support/replication.rs"]
mod support;
use std::{
    fs,
    os::unix::process::ExitStatusExt,
    process::Stdio,
    thread,
    time::{Duration, Instant},
};
use support::{Process, command, ok, serve, serve_command};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Window {
    Before,
    After,
}

impl Window {
    fn name(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
        }
    }
}

#[test]
fn result_loss_before_standby_commit() {
    exercise_window(Window::Before);
}

#[test]
fn result_loss_after_standby_commit() {
    exercise_window(Window::After);
}

fn exercise_window(window: Window) {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let project = ok(root, &["keygen", "project.key"]);
    let worker = ok(root, &["keygen", "worker.key"]);
    let active_key = ok(root, &["keygen", "active.key"]);
    let standby_key = ok(root, &["keygen", "standby.key"]);
    let pin = project.trim();
    fs::write(root.join("input"), b"synthetic process loss input").unwrap();
    let input: ArtifactRef =
        serde_json::from_str(&ok(root, &["cache-add", "active/artifacts", "input"])).unwrap();
    let catalog = Project {
        generation: 5,
        workers: vec![worker.trim().parse().unwrap()],
        tasks: vec![Task {
            id: 42,
            input,
            recipe: Recipe::Blake3,
        }],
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
    fs::write(root.join("authority.json"), serde_json::to_vec(&json!({"project": pin, "generation": 5, "epoch": 1, "active": active_key.trim(), "standby": standby_key.trim()})).unwrap()).unwrap();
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
    let (standby, identity) = serve(
        root,
        "standby",
        &["serve-standby", "standby", pin, "standby.key", "--loopback"],
    );
    let standby_addr = identity["loopback_addr"].as_str().unwrap();
    let mut active_command = command(
        root,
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
    active_command.env(
        "HYDRA_TEST_RESULT_COMMIT_GATE",
        format!("{}:{}", window.name(), root.display()),
    );
    let (mut active, identity) = serve_command(root, "active", active_command);
    let active_err = root.join("active.err");
    let endpoint = identity["endpoint_id"].as_str().unwrap();
    let active_addr = identity["loopback_addr"].as_str().unwrap();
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
        active_addr,
    ];
    let worker_out = root.join("worker.out");
    let mut worker_process = Process(
        command(root, &work)
            .stdout(Stdio::from(fs::File::create(&worker_out).unwrap()))
            .stderr(Stdio::from(
                fs::File::create(root.join("worker.err")).unwrap(),
            ))
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while !root.join(window.name()).exists() {
        assert!(
            worker_process.0.try_wait().unwrap().is_none(),
            "worker exited: {}",
            fs::read_to_string(root.join("worker.err")).unwrap()
        );
        assert!(
            active.0.try_wait().unwrap().is_none(),
            "active exited: {}",
            fs::read_to_string(&active_err).unwrap()
        );
        assert!(Instant::now() < deadline, "commit gate timed out");
        thread::sleep(Duration::from_millis(20));
    }
    let state_path = fs::read_dir(root.join("worker-cache/worker-state"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .unwrap();
    let state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    let pending: SignedResult = serde_json::from_value(state["pending"].clone()).unwrap();
    pending.verify().unwrap();
    let head_path = root.join("standby/replicated-v1/head.json");
    let standby_head = fs::read(&head_path).unwrap();
    let head: Value = serde_json::from_slice(&standby_head).unwrap();
    assert_eq!(
        head["revision"],
        if window == Window::Before { 2 } else { 3 }
    );
    assert_eq!(
        head["state"]["accepted"]["42"],
        if window == Window::Before {
            Value::Null
        } else {
            state["pending"].clone()
        }
    );
    let active_head: Value =
        serde_json::from_slice(&fs::read(root.join("active/replicated-v1/head.json")).unwrap())
            .unwrap();
    assert_eq!(active_head["revision"], 2);
    assert!(active_head["state"]["accepted"].get("42").is_none());
    assert!(fs::read(&worker_out).unwrap().is_empty());
    active.0.kill().unwrap();
    assert_eq!(active.0.wait().unwrap().signal(), Some(libc::SIGKILL));
    // The worker may keep retrying a lost connection. Stop it only after the
    // active has been killed, preserving the real durable outbox for restart.
    if worker_process.0.try_wait().unwrap().is_none() {
        worker_process.0.kill().unwrap();
    }
    assert!(!worker_process.0.wait().unwrap().success());
    assert!(fs::read(&worker_out).unwrap().is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&state_path).unwrap()).unwrap()["pending"],
        state["pending"]
    );
    assert_eq!(fs::read(&head_path).unwrap(), standby_head);
    drop(standby);
    fs::write(root.join("promotion-raw.json"), serde_json::to_vec(&json!({"project": pin, "generation": 5, "epoch": 2, "active": standby_key.trim(), "standby": null})).unwrap()).unwrap();
    fs::write(
        root.join("promotion.json"),
        ok(
            root,
            &["sign-authority", "project.key", "promotion-raw.json"],
        ),
    )
    .unwrap();
    ok(root, &["promote-standby", "standby", pin, "promotion.json"]);
    let promoted_head = fs::read(&head_path).unwrap();
    let promoted_value: Value = serde_json::from_slice(&promoted_head).unwrap();
    assert_eq!(promoted_value["authority"]["authority"]["epoch"], 2);
    assert_eq!(
        promoted_value["state"]["last_attempt"],
        pending.result.attempt
    );
    assert!(
        promoted_value["state"]["leases"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        promoted_value["revision"],
        if window == Window::Before { 3 } else { 4 }
    );
    if window == Window::After {
        assert_eq!(promoted_value["state"]["accepted"]["42"], state["pending"]);
        let expected = format!(
            "{}\n",
            blake3::hash(b"synthetic process loss input").to_hex()
        );
        assert_eq!(
            fs::read(
                root.join("standby/artifacts")
                    .join(pending.result.output.digest.to_string())
            )
            .unwrap(),
            expected.as_bytes()
        );
    }
    let (promoted, identity) = serve(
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
    let replay: SignedResult = serde_json::from_str(&ok(
        root,
        &[
            "work-remote",
            pin,
            endpoint,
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
            "signed-authority.json",
        ],
    ))
    .unwrap();
    replay.verify().unwrap();
    if window == Window::After {
        assert_eq!(serde_json::to_value(&replay).unwrap(), state["pending"]);
        assert_eq!(fs::read(&head_path).unwrap(), promoted_head);
    } else {
        assert!(replay.result.attempt > pending.result.attempt);
        let committed: Value = serde_json::from_slice(&fs::read(&head_path).unwrap()).unwrap();
        assert_eq!(
            committed["state"]["accepted"]["42"],
            serde_json::to_value(&replay).unwrap()
        );
    }
    assert!(
        serde_json::from_slice::<Value>(&fs::read(&state_path).unwrap()).unwrap()["pending"]
            .is_null()
    );
    drop(promoted);
    ok(root, &["verify-recovery", "standby", pin]);
}
