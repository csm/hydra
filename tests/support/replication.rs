use serde_json::Value;
use std::{
    fs,
    io::{Read, Seek},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub struct Process(pub Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub fn command(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hydra"));
    cmd.current_dir(root).args(args);
    cmd
}
pub fn run(root: &Path, args: &[&str]) -> (bool, String, String) {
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
pub fn ok(root: &Path, args: &[&str]) -> String {
    let (success, stdout, stderr) = run(root, args);
    assert!(success, "{args:?}: {stderr}");
    stdout
}
pub fn serve(root: &Path, label: &str, args: &[&str]) -> (Process, Value) {
    serve_command(root, label, command(root, args))
}

pub fn serve_command(root: &Path, label: &str, mut cmd: Command) -> (Process, Value) {
    let out = root.join(format!("{label}.out"));
    let err = root.join(format!("{label}.err"));
    let mut process = Process(
        cmd.stdout(Stdio::from(fs::File::create(&out).unwrap()))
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
