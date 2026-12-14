//! Atomic, versioned coordinator heads. The caller holds the coordinator lock.
//!
//! A marker directory without a head is damaged and must not be treated as
//! standalone state. An ambiguous initial publication is resolved by loading it.
//! A failed publication after rename is ambiguous: reload and sync the head
//! before deciding whether it committed.

use std::fs::{self, File};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use hydra_protocol::authority::SignedAuthority;
use hydra_protocol::{Digest, PublicKey};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use super::State;

const DIRECTORY: &str = "replicated-v1";
const HEAD: &str = "head.json";
const FORMAT_VERSION: u32 = 1;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Head {
    format_version: u32,
    pub(crate) authority: SignedAuthority,
    pub(crate) revision: u64,
    pub(crate) digest: Digest,
    pub(super) state: State,
}

impl Head {
    pub(super) fn new(authority: SignedAuthority, revision: u64, state: State) -> Result<Self> {
        let digest = snapshot_digest(FORMAT_VERSION, &authority, revision, &state)?;
        let head = Self {
            format_version: FORMAT_VERSION,
            authority,
            revision,
            digest,
            state,
        };
        head.verify(head.authority.authority.project)?;
        Ok(head)
    }

    pub(crate) fn verify(&self, trusted_project: PublicKey) -> Result<()> {
        ensure!(
            self.format_version == FORMAT_VERSION,
            "unsupported replicated head format"
        );
        self.authority
            .verify(trusted_project)
            .context("verify coordinator authority")?;
        self.state
            .project
            .verify(trusted_project)
            .context("verify coordinator catalog")?;
        ensure!(
            self.authority.authority.generation == self.state.project.project.generation,
            "authority generation does not match catalog"
        );
        ensure!(self.revision > 0, "replicated revision must be positive");
        ensure!(
            self.digest
                == snapshot_digest(
                    self.format_version,
                    &self.authority,
                    self.revision,
                    &self.state
                )?,
            "replicated snapshot digest mismatch"
        );
        Ok(())
    }

    pub(super) fn load(root: &Path, trusted_project: PublicKey) -> Result<Self> {
        validate_directory(root)?;
        let file = File::open(root.join(DIRECTORY).join(HEAD)).context("open replicated head")?;
        let head: Self = serde_json::from_reader(file).context("read replicated head")?;
        head.verify(trusted_project)?;
        Ok(head)
    }

    pub(super) fn publish(&self, root: &Path, initial: bool) -> Result<()> {
        if initial {
            ensure!(self.revision == 1, "initial replicated revision must be 1");
            self.publish_seed(root)
        } else {
            let temp = self.stage(root)?;
            Self::publish_staged(root, temp)
        }
    }

    /// Seed an empty replica from an already committed head at any revision.
    pub(super) fn publish_seed(&self, root: &Path) -> Result<()> {
        self.verify(self.authority.authority.project)?;
        let directory = root.join(DIRECTORY);
        ensure!(!exists(root)?, "replicated state marker already exists");
        let staged_dir = tempfile::Builder::new()
            .prefix(".replicated-bootstrap-")
            .tempdir_in(root)
            .context("create temporary replicated state directory")?;
        let temp = self.write_temp(staged_dir.path())?;
        temp.persist_noclobber(staged_dir.path().join(HEAD))
            .context("stage initial replicated head")?;
        File::open(staged_dir.path())?
            .sync_all()
            .context("sync initial replicated state directory")?;
        // The common coordinator lock excludes concurrent initial publishers.
        fs::rename(staged_dir.path(), &directory).context("publish initial replicated state")?;
        File::open(root)?
            .sync_all()
            .context("sync coordinator root")?;
        Ok(())
    }

    /// Durably write the candidate before sending it to the standby.
    pub(super) fn stage(&self, root: &Path) -> Result<NamedTempFile> {
        self.verify(self.authority.authority.project)?;
        validate_directory(root)?;
        ensure!(has_head(root)?, "replicated head is missing");
        self.write_temp(&root.join(DIRECTORY))
    }

    fn write_temp(&self, directory: &Path) -> Result<NamedTempFile> {
        let mut temp =
            NamedTempFile::new_in(directory).context("create temporary replicated head")?;
        serde_json::to_writer(temp.as_file_mut(), self).context("write replicated head")?;
        temp.as_file().sync_all().context("sync replicated head")?;
        // The staged name must survive a crash if it is to be a durable precommit.
        File::open(directory)?
            .sync_all()
            .context("sync staged head directory")?;
        Ok(temp)
    }

    /// Publish a previously staged candidate after the standby confirms it.
    pub(super) fn publish_staged(root: &Path, temp: NamedTempFile) -> Result<()> {
        validate_directory(root)?;
        ensure!(has_head(root)?, "replicated head is missing");
        let directory = root.join(DIRECTORY);
        ensure!(
            temp.path()
                .parent()
                .context("staged head has no parent")?
                .canonicalize()?
                == directory.canonicalize()?,
            "staged head is outside replicated state directory"
        );
        temp.persist(directory.join(HEAD))
            .context("publish replicated head")?;
        File::open(directory)?
            .sync_all()
            .context("sync replicated state directory")?;
        Ok(())
    }

    pub(super) fn sync(root: &Path) -> Result<()> {
        let directory = root.join(DIRECTORY);
        File::open(directory.join(HEAD))?.sync_all()?;
        File::open(directory)?.sync_all()?;
        File::open(root)?.sync_all()?;
        Ok(())
    }
}

pub(super) fn exists(root: &Path) -> Result<bool> {
    match fs::symlink_metadata(root.join(DIRECTORY)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn has_head(root: &Path) -> Result<bool> {
    if !exists(root)? {
        return Ok(false);
    }
    validate_directory(root)?;
    match fs::symlink_metadata(root.join(DIRECTORY).join(HEAD)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn validate_directory(root: &Path) -> Result<()> {
    let metadata =
        fs::symlink_metadata(root.join(DIRECTORY)).context("stat replicated state directory")?;
    ensure!(
        metadata.file_type().is_dir(),
        "replicated state marker is not a directory"
    );
    Ok(())
}

// Struct field order and BTreeMap ordering make this encoding deterministic.
fn snapshot_digest(
    version: u32,
    authority: &SignedAuthority,
    revision: u64,
    state: &State,
) -> Result<Digest> {
    let encoded =
        serde_json::to_vec(&("hydra/replicated-head", version, authority, revision, state))?;
    Ok(Digest(*blake3::hash(&encoded).as_bytes()))
}
