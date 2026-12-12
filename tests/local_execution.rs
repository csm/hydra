use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use hydra_protocol::{ArtifactRef, Digest, Project, Recipe, SignedResult, Task};
use serde_json::Value;

fn hydra(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra"));
    command.current_dir(root).args(args);
    command
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn run(root: &Path, args: &[&str]) -> String {
    success(hydra(root, args).output().unwrap())
}

#[test]
fn two_worker_processes_complete_a_signed_local_project() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let project = run(root, &["keygen", "project.key"]);
    let worker_one = run(root, &["keygen", "one.key"]);
    let worker_two = run(root, &["keygen", "two.key"]);
    let outsider = run(root, &["keygen", "outsider.key"]);
    let pin = project.trim();
    let data = b"public synthetic example\n";
    fs::write(root.join("input"), data).unwrap();
    let input: ArtifactRef =
        serde_json::from_str(&run(root, &["cache-add", "coordinator/artifacts", "input"])).unwrap();
    let catalog = Project {
        generation: 5,
        workers: vec![
            worker_one.trim().parse().unwrap(),
            worker_two.trim().parse().unwrap(),
        ],
        tasks: [1, 2]
            .into_iter()
            .map(|id| Task {
                id,
                input,
                recipe: Recipe::Blake3,
            })
            .collect(),
    };
    fs::write(
        root.join("catalog.json"),
        serde_json::to_vec(&catalog).unwrap(),
    )
    .unwrap();
    let signed = run(root, &["sign-project", "project.key", "catalog.json"]);
    fs::write(root.join("project.json"), signed).unwrap();
    run(root, &["init", "coordinator", pin, "project.json"]);

    let denied = hydra(root, &["status", "coordinator", outsider.trim()])
        .output()
        .unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("trusted project key"));
    let denied = hydra(
        root,
        &[
            "work",
            "coordinator",
            pin,
            "outsider.key",
            "others",
            "--once",
        ],
    )
    .output()
    .unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("allowlist"));

    let launch = |key, cache| {
        hydra(root, &["work", "coordinator", pin, key, cache, "--once"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = launch("one.key", "one-cache");
    let second = launch("two.key", "two-cache");
    let first: SignedResult =
        serde_json::from_str(&success(first.wait_with_output().unwrap())).unwrap();
    let second: SignedResult =
        serde_json::from_str(&success(second.wait_with_output().unwrap())).unwrap();
    assert_ne!(first.result.task, second.result.task);
    assert_ne!(first.result.attempt, second.result.attempt);
    assert_eq!(first.result.output, second.result.output);
    assert_eq!(first.signer.to_string(), worker_one.trim());
    assert_eq!(second.signer.to_string(), worker_two.trim());
    first.verify().unwrap();
    second.verify().unwrap();

    let status: Value = serde_json::from_str(&run(root, &["status", "coordinator", pin])).unwrap();
    let tasks = status["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2);
    assert!(
        tasks
            .iter()
            .all(|task| task["lease"].is_null() && task["accepted"].is_object())
    );
    assert!(
        run(
            root,
            &["work", "coordinator", pin, "one.key", "one-cache", "--once"]
        )
        .is_empty()
    );

    fs::write(
        root.join("output.json"),
        serde_json::to_vec(&first.result.output).unwrap(),
    )
    .unwrap();
    let export = [
        "cache-get",
        "coordinator/artifacts",
        "output.json",
        "output",
    ];
    run(root, &export);
    let expected = format!("{}\n", Digest(*blake3::hash(data).as_bytes()));
    assert_eq!(fs::read_to_string(root.join("output")).unwrap(), expected);
    assert!(!hydra(root, &export).output().unwrap().status.success());
    assert_eq!(fs::read_to_string(root.join("output")).unwrap(), expected);
}
