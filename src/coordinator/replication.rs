use std::collections::BTreeSet;
use std::io::{ErrorKind, Read, Seek, SeekFrom};

use hydra_artifacts::CacheError;
use hydra_protocol::{Sha256, authority::SignedAuthority};

use super::*;

const ARTIFACT_SYNC_INTERVAL: u64 = 8 * 1024 * 1024;

impl Coordinator {
    pub fn promote_standby(
        root: &Path,
        project: PublicKey,
        authority: SignedAuthority,
    ) -> Result<()> {
        authority.verify(project)?;
        let coordinator = Self::at(root, project)?;
        let _lock = coordinator.lock()?;
        let head = Head::load(root, project)?;
        if head.authority == authority {
            ensure!(
                authority.authority.standby.is_none(),
                "authority is not a promotion"
            );
            coordinator.verify_snapshot(&head.state)?;
            return Head::sync(root);
        }
        let old = &head.authority.authority;
        let new = &authority.authority;
        ensure!(
            old.standby == Some(new.active)
                && new.standby.is_none()
                && old.project == new.project
                && old.generation == new.generation
                && old.epoch.checked_add(1) == Some(new.epoch),
            "invalid promotion authority"
        );
        coordinator.verify_snapshot(&head.state)?;
        let mut state = head.state;
        state.leases.clear();
        for replicas in state.replicas.values_mut() {
            replicas.clear_leases();
        }
        let candidate = Head::new(
            authority,
            head.revision.checked_add(1).context("revision overflow")?,
            state,
        )?;
        candidate.publish(root, false)
    }

    /// Freeze the standalone directory and seed a second, independently stored copy.
    pub fn bootstrap_standby(
        active: &Path,
        standby: &Path,
        project: PublicKey,
        authority: SignedAuthority,
    ) -> Result<()> {
        authority.verify(project)?;
        ensure!(
            authority.authority.epoch == 1
                && authority.authority.generation > 0
                && authority.authority.standby.is_some(),
            "bootstrap requires a positive generation, epoch 1, and a designated standby"
        );
        let active = active.canonicalize().context("open active directory")?;
        let parent = standby
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()
            .context("open standby parent directory")?;
        let standby = parent.join(
            standby
                .file_name()
                .context("missing standby directory name")?,
        );
        let standby_path = if standby.try_exists()? {
            standby.canonicalize()?
        } else {
            standby
        };
        ensure!(
            !active.starts_with(&standby_path) && !standby_path.starts_with(&active),
            "active and standby need separate coordinator directories"
        );
        let active = Self::at(&active, project)?;
        let standby = Self::at(&standby_path, project)?;
        File::open(parent)?.sync_all()?;

        // Bootstrap is retryable and excludes standalone writers for the entire copy.
        let (first, second) = if active.root < standby.root {
            (&active, &standby)
        } else {
            (&standby, &active)
        };
        let (_first, _second) = (first.lock()?, second.lock()?);
        ensure!(
            !standby.state_path().try_exists()?,
            "standby directory already contains standalone state"
        );
        let is_frozen = revision::exists(&active.root)?;
        let head = if is_frozen {
            let head = Head::load(&active.root, project)?;
            ensure!(
                head.revision == 1 && head.authority == authority,
                "active directory already has a different replicated head"
            );
            head
        } else {
            Head::new(authority, 1, active.load_standalone()?)?
        };
        active.verify_snapshot(&head.state)?;

        let standby_exists = revision::exists(&standby.root)?;
        if standby_exists {
            let seeded = Head::load(&standby.root, project)?;
            ensure!(
                seeded.revision == head.revision
                    && seeded.digest == head.digest
                    && seeded.authority == head.authority,
                "standby directory already has a different replicated head"
            );
        }
        if is_frozen {
            Head::sync(&active.root)?;
        } else {
            // Freeze first. After an interrupted copy the original CLI cannot advance state.
            head.publish(&active.root, true)?;
        }
        active.copy_recovery_set(&standby, &head.state)?;
        standby.verify_snapshot(&head.state)?;
        if standby_exists {
            Head::sync(&standby.root)?;
        } else {
            head.publish(&standby.root, true)?;
        }
        Ok(())
    }

    fn copy_recovery_set(&self, standby: &Self, state: &State) -> Result<()> {
        let mut copied = BTreeSet::new();
        let mut models = BTreeSet::new();
        for task in &state.project.project.tasks {
            if copied.insert(task.input.digest) {
                self.copy_bootstrap_artifact(standby, task.input, None)?;
            }
            if let Recipe::Gsm8k(recipe) = &task.recipe
                && models.insert(recipe.model.digest)
            {
                self.copy_bootstrap_artifact(standby, recipe.model, Some(recipe.model_sha256))?;
            }
        }
        for output in state.outputs() {
            if copied.insert(output.digest) {
                self.copy_bootstrap_artifact(standby, output, None)?;
            }
        }
        Ok(())
    }

    fn copy_bootstrap_artifact(
        &self,
        standby: &Self,
        artifact: ArtifactRef,
        pin: Option<Sha256>,
    ) -> Result<()> {
        let present = match pin {
            Some(pin) => standby.cache.open_pinned(artifact, pin).and_then(|file| {
                file.sync_all()?;
                File::open(standby.root.join("artifacts"))?.sync_all()?;
                Ok(())
            }),
            None => standby.cache.verify_durable(&artifact),
        };
        match present {
            Ok(()) => return Ok(()),
            Err(CacheError::Io(error)) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("verify existing standby artifact"),
        }
        let mut input = self.cache.open_reader(artifact)?;
        let mut partial = standby.cache.partial(artifact)?;
        input.seek(SeekFrom::Start(partial.offset()))?;
        let mut last_sync = partial.offset();
        let mut buffer = vec![0; 256 * 1024];
        loop {
            let count = input.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            partial.append(&buffer[..count])?;
            if partial.offset() - last_sync >= ARTIFACT_SYNC_INTERVAL {
                partial.sync()?;
                last_sync = partial.offset();
            }
        }
        match pin {
            Some(pin) => partial.finish_pinned(pin)?,
            None => partial.finish()?,
        }
        Ok(())
    }
}

impl State {
    fn outputs(&self) -> impl Iterator<Item = ArtifactRef> + '_ {
        self.accepted
            .values()
            .chain(
                self.replicas
                    .values()
                    .flat_map(|replicas| replicas.finalized().map(|(_, slot)| &slot.evidence)),
            )
            .map(|evidence| evidence.result.output)
    }
}

#[cfg(feature = "network")]
mod network {
    use hydra_artifacts::Partial;
    use hydra_network::bulk::UploadSink;

    use super::*;
    use crate::replication::{Link, Scope};

    impl Coordinator {
        pub fn open_for_serving(
            root: &Path,
            project: PublicKey,
            endpoint: PublicKey,
            as_standby: bool,
        ) -> Result<(Self, SignedProject, Option<SignedAuthority>)> {
            ensure!(
                root.join("artifacts").is_dir(),
                "coordinator cache is missing"
            );
            let mut coordinator = Self::at(root, project)?;
            coordinator.serving_endpoint = Some(endpoint);
            let _lock = coordinator.lock()?;
            if !revision::exists(root)? {
                ensure!(!as_standby, "standby has not been bootstrapped");
                let catalog = coordinator.load_standalone()?.project;
                return Ok((coordinator, catalog, None));
            }
            let head = Head::load(root, project)?;
            let authority = &head.authority.authority;
            ensure!(
                if as_standby {
                    authority.standby == Some(endpoint)
                } else {
                    authority.active == endpoint
                },
                "endpoint is not authorized for this coordinator role"
            );
            coordinator.verify_snapshot(&head.state)?;
            Head::sync(root)?;
            Ok((coordinator, head.state.project, Some(head.authority)))
        }

        pub fn attach_standby(&mut self, standby: Link) {
            self.standby = Some(standby);
        }

        pub(in crate::coordinator) fn reconcile(&self, standby: &Link) -> Result<Head> {
            let local = Head::load(&self.root, self.trusted_project)?;
            ensure!(
                self.serving_endpoint == Some(local.authority.authority.active)
                    && local.authority.authority.standby.is_some()
                    && standby.matches(&local.authority.authority),
                "local endpoint is not the paired active"
            );
            let remote = standby.head().context("confirm current standby head")?;
            remote.verify(self.trusted_project)?;
            ensure!(
                remote.authority == local.authority,
                "standby authority changed"
            );
            ensure!(
                remote.revision >= local.revision,
                "standby revision moved backwards"
            );
            if remote.revision == local.revision {
                ensure!(
                    remote.digest == local.digest,
                    "standby head digest disagrees"
                );
                Head::sync(&self.root)?;
                return Ok(local);
            }
            remote.state.verify_successor(&local.state)?;
            self.verify_snapshot(&remote.state)?;
            remote.publish(&self.root, false)?;
            Ok(remote)
        }

        pub(in crate::coordinator) fn replicate(
            &self,
            standby: &Link,
            state: &State,
        ) -> Result<()> {
            let head = Head::load(&self.root, self.trusted_project)?;
            let revision = head.revision.checked_add(1).context("revision overflow")?;
            let candidate = Head::new(head.authority, revision, state.clone())?;
            let staged = candidate.stage(&self.root)?;
            for artifact in new_outputs(&head.state, state) {
                standby.transfer(artifact, self.cache.open_reader(artifact)?)?;
            }
            let now = now_ms()?;
            for result in state.new_evidence(&head.state) {
                head.state.submission(result, now)?;
            }
            // A failed call may have committed. The next locked operation first
            // reconciles against the standby rather than deriving another mutation.
            standby.commit(head.revision, head.digest, &candidate)?;
            Head::publish_staged(&self.root, staged)
        }

        fn load_as_standby(&self, local: PublicKey, peer: PublicKey, scope: Scope) -> Result<Head> {
            let head = Head::load(&self.root, self.trusted_project)?;
            let authority = &head.authority.authority;
            ensure!(
                authority.standby == Some(local) && authority.active == peer,
                "replication requires the authorized active and standby identities"
            );
            ensure!(
                scope.project == authority.project
                    && scope.generation == authority.generation
                    && scope.epoch == authority.epoch,
                "replication project, generation, or epoch is not current"
            );
            Ok(head)
        }

        pub fn standby_head(
            &self,
            local: PublicKey,
            peer: PublicKey,
            scope: Scope,
        ) -> Result<Head> {
            let _lock = self.lock()?;
            let head = self.load_as_standby(local, peer, scope)?;
            Head::sync(&self.root)?;
            Ok(head)
        }

        pub fn standby_commit(
            &self,
            local: PublicKey,
            peer: PublicKey,
            scope: Scope,
            predecessor: u64,
            predecessor_digest: Digest,
            candidate: Head,
        ) -> Result<()> {
            let _lock = self.lock()?;
            let head = self.load_as_standby(local, peer, scope)?;
            candidate.verify(self.trusted_project)?;
            ensure!(
                candidate.authority == head.authority,
                "candidate authority changed"
            );
            ensure!(
                predecessor.checked_add(1) == Some(candidate.revision),
                "candidate revision does not follow its predecessor"
            );
            if candidate.revision == head.revision && candidate.digest == head.digest {
                self.check_recovery_inputs_present(&head.state)?;
                self.verify_snapshot_with_inputs(&head.state, false)?;
                return Head::sync(&self.root);
            }
            ensure!(
                predecessor == head.revision && predecessor_digest == head.digest,
                "standby predecessor does not match the committed head"
            );
            candidate.state.verify_successor(&head.state)?;
            for artifact in new_outputs(&head.state, &candidate.state) {
                self.cache.verify_durable(&artifact)?;
            }
            // Catalog inputs and pinned models were synced and verified at
            // bootstrap and startup. The successor must keep the same catalog.
            self.check_recovery_inputs_present(&candidate.state)?;
            self.verify_snapshot_with_inputs(&candidate.state, false)?;
            candidate.publish(&self.root, false)
        }

        fn check_recovery_inputs_present(&self, state: &State) -> Result<()> {
            let mut checked = BTreeSet::new();
            for task in &state.project.project.tasks {
                let model = match &task.recipe {
                    Recipe::Gsm8k(recipe) => Some(recipe.model),
                    _ => None,
                };
                for artifact in std::iter::once(task.input).chain(model) {
                    if checked.insert((artifact.digest, artifact.size)) {
                        self.cache.open_reader(artifact)?;
                    }
                }
            }
            Ok(())
        }

        pub fn standby_artifact_offset(
            &self,
            local: PublicKey,
            peer: PublicKey,
            scope: Scope,
            artifact: ArtifactRef,
        ) -> Result<Option<u64>> {
            let _lock = self.lock()?;
            self.load_as_standby(local, peer, scope)?;
            self.check_replica_artifact_size(artifact)?;
            match self.cache.verify_durable(&artifact) {
                Ok(()) => Ok(None),
                Err(CacheError::Io(error)) if error.kind() == ErrorKind::NotFound => {
                    Ok(Some(self.cache.partial(artifact)?.offset()))
                }
                Err(error) => Err(error.into()),
            }
        }

        pub fn standby_artifact_upload(
            &self,
            local: PublicKey,
            peer: PublicKey,
            scope: Scope,
            artifact: ArtifactRef,
            offset: u64,
            size: u64,
        ) -> Result<Box<dyn UploadSink>> {
            let _lock = self.lock()?;
            self.load_as_standby(local, peer, scope)?;
            self.check_replica_artifact_size(artifact)?;
            ensure!(
                artifact.size.checked_sub(offset) == Some(size),
                "replica upload size does not match the artifact suffix"
            );
            let permit = UploadPermit::acquire(&self.active_uploads)?;
            let partial = self.cache.partial(artifact)?;
            ensure!(partial.offset() == offset, "replica upload offset changed");
            Ok(Box::new(ArtifactUpload {
                partial,
                last_sync: offset,
                _permit: permit,
            }))
        }

        fn check_replica_artifact_size(&self, artifact: ArtifactRef) -> Result<()> {
            ensure!(
                artifact.size <= self.max_output_bytes,
                "replica artifact exceeds the standby upload limit"
            );
            Ok(())
        }
    }

    fn new_outputs(old: &State, new: &State) -> Vec<ArtifactRef> {
        let mut known: BTreeSet<_> = old.outputs().map(|artifact| artifact.digest).collect();
        new.outputs()
            .filter(|artifact| known.insert(artifact.digest))
            .collect()
    }

    impl State {
        pub(in crate::coordinator) fn new_evidence<'a>(
            &'a self,
            predecessor: &'a Self,
        ) -> impl Iterator<Item = &'a SignedResult> {
            let legacy = self.accepted.iter().filter_map(move |(task, result)| {
                (!predecessor.accepted.contains_key(task)).then_some(result)
            });
            let inference = self.replicas.iter().flat_map(move |(task, replicas)| {
                replicas.finalized().filter_map(move |(slot, result)| {
                    predecessor
                        .replicas
                        .get(task)
                        .is_none_or(|previous| previous.slot(slot).accepted.is_none())
                        .then_some(&result.evidence)
                })
            });
            legacy.chain(inference)
        }

        fn verify_successor(&self, predecessor: &Self) -> Result<()> {
            self.verify_shape()?;
            ensure!(
                self.project == predecessor.project
                    && self.lease_seconds == predecessor.lease_seconds
                    && self.last_attempt >= predecessor.last_attempt,
                "candidate changed immutable catalog settings or rolled back attempts"
            );
            ensure!(
                predecessor
                    .accepted
                    .iter()
                    .all(|(task, result)| { self.accepted.get(task) == Some(result) })
                    && predecessor.replicas.iter().all(|(task, replicas)| {
                        replicas.finalized().all(|(slot, result)| {
                            self.replicas[task]
                                .slot(slot)
                                .accepted
                                .as_ref()
                                .is_some_and(|accepted| {
                                    accepted.evidence == result.evidence
                                        && accepted.answer == result.answer
                                })
                        })
                    }),
                "candidate changed or removed accepted evidence"
            );
            Ok(())
        }
    }

    struct ArtifactUpload {
        partial: Partial,
        last_sync: u64,
        _permit: UploadPermit,
    }

    impl UploadSink for ArtifactUpload {
        fn write_chunk(&mut self, chunk: &[u8]) -> Result<()> {
            self.partial.append(chunk)?;
            let offset = self.partial.offset();
            if offset - self.last_sync >= ARTIFACT_SYNC_INTERVAL {
                self.partial.sync()?;
                self.last_sync = offset;
            }
            Ok(())
        }

        fn finish(self: Box<Self>) -> Result<()> {
            self.partial.finish()?;
            Ok(())
        }
    }
}
