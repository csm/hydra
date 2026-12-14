//! Durable replay protection for authenticated project records.

use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use hydra_protocol::{PublicKey, SignedProject};
use serde::{Deserialize, Serialize};

/// A shared on-disk high-water mark for each trusted project key.
///
/// All users of a state file must use the same path and preserve its adjacent
/// lock file. Removing either file discards replay protection or coordination.
pub struct ReplayGuard {
    path: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u8,
    projects: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    project: PublicKey,
    generation: u64,
    fingerprint: String,
}

impl ReplayGuard {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Find the generation whose worker recovery state should be loaded.
    /// Writers atomically replace the entire file. Verify the fetched catalog
    /// through `verify_and_record` before using it.
    pub fn recorded_generation(&self, project: PublicKey) -> Result<Option<u64>> {
        Ok(read_state(&self.path)?
            .get(&project)
            .map(|entry| entry.generation))
    }

    /// Verify before reading or modifying the high-water mark.
    pub fn verify_and_record(&self, project: &SignedProject, expected: PublicKey) -> Result<()> {
        project.verify(expected).context("verify project record")?;
        ensure!(
            project.project.generation > 0,
            "project generation must be positive"
        );
        let fingerprint = blake3::hash(&project.signing_bytes()).to_hex().to_string();
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut lock_name = self.path.as_os_str().to_os_string();
        lock_name.push(".lock");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(PathBuf::from(lock_name))
            .context("open replay state lock")?;
        lock.lock().context("lock replay state")?;
        let mut entries = read_state(&self.path)?;
        if let Some(previous) = entries.get(&expected) {
            if project.project.generation < previous.generation {
                bail!("project record is older than the recorded generation");
            }
            if project.project.generation == previous.generation {
                ensure!(
                    previous.fingerprint == fingerprint,
                    "conflicting project record at recorded generation"
                );
                // A previous replacement may have succeeded before its directory
                // sync failed. Never acknowledge the retry until it is durable.
                return sync_directory(parent);
            }
        }
        entries.insert(
            expected,
            Entry {
                project: expected,
                generation: project.project.generation,
                fingerprint,
            },
        );
        let state = State {
            version: 1,
            projects: entries.into_values().collect(),
        };
        let mut temp =
            tempfile::NamedTempFile::new_in(parent).context("create temporary replay state")?;
        serde_json::to_writer(&mut temp, &state).context("encode replay state")?;
        temp.flush().context("flush replay state")?;
        temp.as_file().sync_all().context("sync replay state")?;
        temp.persist(&self.path).context("replace replay state")?;
        sync_directory(parent)
    }
}

fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|dir| dir.sync_all())
        .context("sync replay state directory")
}

fn read_state(path: &Path) -> Result<BTreeMap<PublicKey, Entry>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error).context("open replay state"),
    };
    let state: State = serde_json::from_reader(file).context("decode replay state")?;
    ensure!(state.version == 1, "unsupported replay state version");
    let mut entries = BTreeMap::new();
    for entry in state.projects {
        ensure!(entry.generation > 0, "invalid generation in replay state");
        ensure!(
            entry.fingerprint.len() == 64
                && entry
                    .fingerprint
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "invalid fingerprint in replay state"
        );
        ensure!(
            entries.insert(entry.project, entry).is_none(),
            "duplicate project in replay state"
        );
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hydra_protocol::{Project, SigningKey};
    use std::fs;

    fn record(key: &SigningKey, generation: u64, workers: Vec<PublicKey>) -> SignedProject {
        SignedProject::sign(
            Project {
                generation,
                workers,
                tasks: vec![],
            },
            key,
        )
        .unwrap()
    }

    #[test]
    fn restart_and_equivocation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        let key = SigningKey::from_bytes(&[1; 32]);
        let trusted = PublicKey::from(&key);
        let first = record(&key, 2, vec![]);
        ReplayGuard::open(&path)
            .verify_and_record(&first, trusted)
            .unwrap();
        let guard = ReplayGuard::open(&path);
        guard.verify_and_record(&first, trusted).unwrap();
        assert!(
            guard
                .verify_and_record(&record(&key, 1, vec![]), trusted)
                .is_err()
        );
        assert!(
            guard
                .verify_and_record(
                    &record(
                        &key,
                        2,
                        vec![PublicKey::from(&SigningKey::from_bytes(&[2; 32]))]
                    ),
                    trusted
                )
                .is_err()
        );
        guard
            .verify_and_record(&record(&key, 3, vec![]), trusted)
            .unwrap();
        assert!(guard.verify_and_record(&first, trusted).is_err());
    }

    #[test]
    fn concurrent_instances_keep_the_highest_generation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        let key = SigningKey::from_bytes(&[1; 32]);
        let trusted = PublicKey::from(&key);
        let threads: Vec<_> = (1..=16)
            .map(|generation| {
                let path = path.clone();
                let signed = record(&key, generation, vec![]);
                std::thread::spawn(move || {
                    let _ = ReplayGuard::open(path).verify_and_record(&signed, trusted);
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let guard = ReplayGuard::open(path);
        assert!(
            guard
                .verify_and_record(&record(&key, 15, vec![]), trusted)
                .is_err()
        );
        guard
            .verify_and_record(&record(&key, 16, vec![]), trusted)
            .unwrap();
    }

    #[test]
    fn invalid_records_do_not_mutate_and_corruption_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        let key = SigningKey::from_bytes(&[1; 32]);
        let trusted = PublicKey::from(&key);
        let guard = ReplayGuard::open(&path);
        let mut bad = record(&key, 100, vec![]);
        bad.project.generation = 101;
        assert!(guard.verify_and_record(&bad, trusted).is_err());
        assert!(!path.exists());
        assert!(
            guard
                .verify_and_record(&record(&key, 0, vec![]), trusted)
                .is_err()
        );
        guard
            .verify_and_record(&record(&key, 1, vec![]), trusted)
            .unwrap();
        fs::write(&path, b"broken").unwrap();
        assert!(
            guard
                .verify_and_record(&record(&key, 2, vec![]), trusted)
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), b"broken");
    }
}
