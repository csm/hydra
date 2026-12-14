//! Durable worker authority and exact outstanding submission.

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use hydra_protocol::{PublicKey, SignedResult, authority::SignedAuthority};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u8,
    project: PublicKey,
    generation: u64,
    worker: PublicKey,
    #[serde(deserialize_with = "deserialize_option")]
    authority: Option<SignedAuthority>,
    #[serde(deserialize_with = "deserialize_option")]
    pending: Option<SignedResult>,
}

fn deserialize_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer)
}

pub(super) struct WorkerState {
    path: PathBuf,
    directory: PathBuf,
    state: State,
    // Keep the same lock across the whole command, including network operations.
    _lock: File,
}

impl WorkerState {
    pub(super) fn open(
        cache_root: &Path,
        project: PublicKey,
        generation: u64,
        worker: PublicKey,
    ) -> Result<Self> {
        let directory = cache_root.join("worker-state");
        fs::create_dir_all(&directory).context("create worker state directory")?;
        // Sync bottom-up even for existing directories: an earlier creator may
        // have failed before syncing. This assumes ancestors are not concurrently
        // renamed or removed while the worker uses the cache.
        for ancestor in cache_root.ancestors() {
            let ancestor = if ancestor.as_os_str().is_empty() {
                Path::new(".")
            } else {
                ancestor
            };
            File::open(ancestor)
                .with_context(|| format!("open cache ancestor {}", ancestor.display()))?
                .sync_all()
                .with_context(|| format!("sync cache ancestor {}", ancestor.display()))?;
        }
        let basename = format!("{project}-{generation}-{worker}");
        let path = directory.join(format!("{basename}.json"));
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join(format!("{basename}.lock")))
            .context("open worker state lock")?;
        match lock.try_lock() {
            Ok(()) => (),
            Err(TryLockError::WouldBlock) => bail!("another command holds the worker state lock"),
            Err(TryLockError::Error(error)) => return Err(error).context("lock worker state"),
        }
        let state = match File::open(&path) {
            Ok(file) => serde_json::from_reader(file).context("decode worker state")?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => State {
                version: 1,
                project,
                generation,
                worker,
                authority: None,
                pending: None,
            },
            Err(error) => return Err(error).context("open worker state"),
        };
        let mut this = Self {
            path,
            directory,
            state,
            _lock: lock,
        };
        this.validate()?;
        ensure!(
            this.state.project == project
                && this.state.generation == generation
                && this.state.worker == worker,
            "worker state scope mismatch"
        );
        // A previous process may have renamed the file but failed its sync.
        this.sync()?;
        Ok(this)
    }

    // Always sync: this also resolves a rename whose directory sync failed in
    // this process, including when the in-memory value needs no further write.
    pub(super) fn sync(&mut self) -> Result<()> {
        let directory = File::open(&self.directory).context("open worker state directory")?;
        ensure!(
            directory.metadata()?.is_dir(),
            "worker state path is not a directory"
        );
        directory.sync_all().context("sync worker state directory")
    }

    fn validate(&self) -> Result<()> {
        ensure!(self.state.version == 1, "unsupported worker state version");
        if let Some(authority) = &self.state.authority {
            self.validate_authority(authority)?;
        }
        if let Some(result) = &self.state.pending {
            self.validate_result(result)?;
        }
        Ok(())
    }

    fn validate_authority(&self, authority: &SignedAuthority) -> Result<()> {
        authority
            .verify(self.state.project)
            .context("verify worker authority")?;
        ensure!(
            authority.authority.generation == self.state.generation,
            "authority generation mismatch"
        );
        Ok(())
    }

    fn validate_result(&self, result: &SignedResult) -> Result<()> {
        result.verify().context("verify pending result")?;
        ensure!(
            result.signer == self.state.worker
                && result.result.project == self.state.project
                && result.result.generation == self.state.generation,
            "pending result scope mismatch"
        );
        Ok(())
    }

    pub(super) fn authority(&self) -> Option<&SignedAuthority> {
        self.state.authority.as_ref()
    }

    pub(super) fn remember_authority(&mut self, authority: SignedAuthority) -> Result<()> {
        self.validate_authority(&authority)?;
        if let Some(previous) = &self.state.authority {
            ensure!(
                authority.authority.epoch >= previous.authority.epoch,
                "authority epoch rollback"
            );
            if authority.authority.epoch == previous.authority.epoch {
                ensure!(
                    authority == *previous,
                    "conflicting authority at recorded epoch"
                );
            }
        }
        let mut next = self.state.clone();
        next.authority = Some(authority);
        self.persist(next)
    }

    pub(super) fn pending(&self) -> Option<&SignedResult> {
        self.state.pending.as_ref()
    }

    pub(super) fn remember_pending(&mut self, result: SignedResult) -> Result<()> {
        self.validate_result(&result)?;
        if let Some(previous) = &self.state.pending {
            ensure!(*previous == result, "a different result is still pending");
        }
        let mut next = self.state.clone();
        next.pending = Some(result);
        self.persist(next)
    }

    pub(super) fn clear_pending(&mut self) -> Result<()> {
        let mut next = self.state.clone();
        next.pending = None;
        self.persist(next)
    }

    fn persist(&mut self, next: State) -> Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(&self.directory)
            .context("create worker state temporary file")?;
        serde_json::to_writer(&mut temp, &next).context("encode worker state")?;
        temp.flush().context("flush worker state")?;
        temp.as_file().sync_all().context("sync worker state")?;
        temp.persist(&self.path).context("replace worker state")?;
        // Once rename succeeds, the in-memory view must reflect the file even
        // if syncing the directory fails. A retry will sync it again.
        self.state = next;
        self.sync()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hydra_protocol::{ArtifactRef, Digest, SigningKey, TaskResult, authority::Authority};

    fn key(n: u8) -> SigningKey {
        SigningKey::from_bytes(&[n; 32])
    }
    fn authority(epoch: u64, active: u8) -> SignedAuthority {
        SignedAuthority::sign(
            Authority {
                project: (&key(1)).into(),
                generation: 0,
                epoch,
                active: (&key(active)).into(),
                standby: None,
            },
            &key(1),
        )
        .unwrap()
    }
    fn result(task: u64) -> SignedResult {
        SignedResult::sign(
            TaskResult {
                project: (&key(1)).into(),
                generation: 0,
                task,
                attempt: 1,
                output: ArtifactRef {
                    digest: Digest([3; 32]),
                    size: 7,
                },
            },
            &key(2),
        )
    }
    fn open(root: &Path) -> Result<WorkerState> {
        WorkerState::open(root, (&key(1)).into(), 0, (&key(2)).into())
    }

    #[test]
    fn restart_replay_and_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = open(dir.path()).unwrap();
        state.remember_authority(authority(1, 3)).unwrap();
        state.remember_pending(result(4)).unwrap();
        assert!(open(dir.path()).is_err());
        drop(state);
        let mut state = open(dir.path()).unwrap();
        assert_eq!(state.authority(), Some(&authority(1, 3)));
        assert_eq!(state.pending(), Some(&result(4)));
        assert!(state.remember_authority(authority(1, 4)).is_err());
        state.remember_authority(authority(4, 4)).unwrap();
        assert!(state.remember_authority(authority(1, 3)).is_err());
        assert!(state.remember_pending(result(5)).is_err());
        state.remember_pending(result(4)).unwrap();
        state.clear_pending().unwrap();
        drop(state);
        let state = open(dir.path()).unwrap();
        assert_eq!(state.authority(), Some(&authority(4, 4)));
        assert_eq!(state.pending(), None);
    }

    #[test]
    fn corrupted_or_wrong_scope_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = open(dir.path()).unwrap();
        let mut bad = result(1);
        bad.result.task += 1;
        assert!(state.remember_pending(bad).is_err());
        let mut bad = result(1);
        bad.result.generation = 1;
        bad = SignedResult::sign(bad.result, &key(2));
        assert!(state.remember_pending(bad).is_err());
        state.remember_pending(result(1)).unwrap();
        let path = state.path.clone();
        drop(state);
        fs::write(path, b"{broken").unwrap();
        assert!(open(dir.path()).is_err());
    }

    #[test]
    fn directory_sync_can_be_retried_after_obstruction() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("new").join("nested");
        let mut state = open(&root).unwrap();
        state.remember_pending(result(1)).unwrap();
        let displaced = root.join("displaced");
        fs::rename(&state.directory, &displaced).unwrap();
        fs::write(&state.directory, b"obstruction").unwrap();
        assert!(state.sync().is_err());
        assert!(state.sync().is_err());
        fs::remove_file(&state.directory).unwrap();
        fs::rename(displaced, &state.directory).unwrap();
        state.sync().unwrap();
        drop(state);
        assert_eq!(open(&root).unwrap().pending(), Some(&result(1)));
    }
}
