use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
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

// Include directory entries as well as bytes so verification cannot silently create files.
fn tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn visit(root: &Path, path: &Path, entries: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            if entry.file_type().unwrap().is_dir() {
                entries.insert(relative, None);
                visit(root, &path, entries);
            } else {
                entries.insert(relative, Some(fs::read(&path).unwrap()));
            }
        }
    }
    let mut entries = BTreeMap::new();
    visit(root, root, &mut entries);
    entries
}

fn copy_tree(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).unwrap();
    for (path, contents) in tree(source) {
        match contents {
            Some(bytes) => fs::write(destination.join(path), bytes).unwrap(),
            None => fs::create_dir_all(destination.join(path)).unwrap(),
        }
    }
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

    // Recover from an independent copy after the original coordinator is gone.
    let recovery = root.join("recovery");
    copy_tree(&root.join("coordinator"), &recovery);
    fs::remove_dir_all(root.join("coordinator")).unwrap();
    let verify = || {
        hydra(root, &["verify-recovery", "recovery", pin])
            .output()
            .unwrap()
    };
    let before = tree(&recovery);
    success(verify());
    assert_eq!(tree(&recovery), before);

    // Both task inputs and committed outputs are required and must match their hashes.
    for artifact in [input, first.result.output] {
        let path = recovery.join("artifacts").join(artifact.digest.to_string());
        let bytes = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let damaged = tree(&recovery);
        assert!(!verify().status.success());
        assert_eq!(tree(&recovery), damaged);
        let mut wrong_bytes = bytes.clone();
        wrong_bytes[0] ^= 1;
        fs::write(&path, wrong_bytes).unwrap();
        let damaged = tree(&recovery);
        assert!(!verify().status.success());
        assert_eq!(tree(&recovery), damaged);
        fs::write(&path, bytes).unwrap();
    }

    let state_path = recovery.join("state.json");
    let original = fs::read(&state_path).unwrap();
    let mut state: Value = serde_json::from_slice(&original).unwrap();
    state["accepted"][first.result.task.to_string()]["signature"] = Value::String("00".repeat(64));
    fs::write(&state_path, serde_json::to_vec(&state).unwrap()).unwrap();
    let damaged = tree(&recovery);
    assert!(!verify().status.success());
    assert_eq!(tree(&recovery), damaged);
    fs::write(&state_path, original).unwrap();
    assert_eq!(tree(&recovery), before);
    success(verify());
    assert_eq!(tree(&recovery), before);
}
