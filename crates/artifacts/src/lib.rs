//! Local content-addressed artifact storage.
//!
//! Callers of `copy_verified` must only publish the output after it succeeds.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use hydra_protocol::{ArtifactRef, Digest, Sha256};
use sha2::{Digest as _, Sha256 as Sha256Hasher};
use tempfile::NamedTempFile;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CacheError {
    #[error("cache I/O: {0}")]
    Io(#[from] io::Error),
    #[error("artifact size or digest does not match its reference")]
    Integrity,
    #[error("artifact is too large")]
    SizeOverflow,
    #[error("partial artifact is in use by another handle")]
    Busy,
}

#[derive(Debug, Clone)]
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    /// The caller must sync newly created directory entries in the parent tree
    /// before relying on the cache after a crash.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, CacheError> {
        fs::create_dir_all(root.as_ref())?;
        Ok(Self {
            root: root.as_ref().to_path_buf(),
        })
    }

    fn path(&self, artifact: &ArtifactRef) -> PathBuf {
        self.root.join(artifact.digest.to_string())
    }

    /// Resolve the local pathname for a subprocess that needs the artifact as
    /// a file. The returned path supplies neither a size nor an integrity check.
    pub fn artifact_path(&self, artifact: &ArtifactRef) -> PathBuf {
        self.path(artifact)
    }

    /// Stream an artifact into the cache and return its reference.
    pub fn insert(&self, input: impl Read) -> Result<ArtifactRef, CacheError> {
        let mut temp = NamedTempFile::new_in(&self.root)?;
        let artifact = hash_copy(input, &mut temp, None)?;
        self.publish(temp, &artifact, None)?;
        Ok(artifact)
    }

    /// Import no more than the declared size plus one byte, rejecting mismatches.
    pub fn import(&self, expected: ArtifactRef, input: impl Read) -> Result<(), CacheError> {
        let mut temp = NamedTempFile::new_in(&self.root)?;
        let actual = hash_copy(input, &mut temp, Some(expected.size))?;
        if actual != expected {
            return Err(CacheError::Integrity);
        }
        self.publish(temp, &expected, None)
    }

    /// Stage a locally supplied artifact after verifying its size and both hashes.
    pub fn import_pinned(
        &self,
        expected: ArtifactRef,
        expected_sha256: Sha256,
        input: impl Read,
    ) -> Result<(), CacheError> {
        let mut temp = NamedTempFile::new_in(&self.root)?;
        let actual = hash_copy_pinned(input, &mut temp, expected.size, expected_sha256)?;
        if actual != expected {
            return Err(CacheError::Integrity);
        }
        self.publish(temp, &expected, Some(expected_sha256))
    }

    /// Verify both hashes and size on a regular file, then rewind that handle.
    pub fn open_pinned(
        &self,
        artifact: ArtifactRef,
        expected_sha256: Sha256,
    ) -> Result<File, CacheError> {
        let path = self.path(&artifact);
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(CacheError::Integrity);
        }
        let mut file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != artifact.size {
            return Err(CacheError::Integrity);
        }
        let actual = hash_copy_pinned(&mut file, io::sink(), artifact.size, expected_sha256)?;
        if actual != artifact {
            return Err(CacheError::Integrity);
        }
        file.seek(SeekFrom::Start(0))?;
        Ok(file)
    }

    fn publish(
        &self,
        temp: NamedTempFile,
        artifact: &ArtifactRef,
        sha256: Option<Sha256>,
    ) -> Result<(), CacheError> {
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(self.path(artifact)) {
            Ok(_) => self.sync_directory(),
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {
                if let Some(sha256) = sha256 {
                    self.open_pinned(*artifact, sha256)?.sync_all()?;
                    self.sync_directory()
                } else {
                    self.verify_durable(artifact)
                }
            }
            Err(err) => Err(err.error.into()),
        }
    }

    fn sync_directory(&self) -> Result<(), CacheError> {
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    /// Verify and sync an existing artifact and its containing directory.
    pub fn verify_durable(&self, artifact: &ArtifactRef) -> Result<(), CacheError> {
        let mut input = File::open(self.path(artifact))?;
        let actual = hash_copy(&mut input, io::sink(), Some(artifact.size))?;
        if &actual != artifact {
            return Err(CacheError::Integrity);
        }
        input.sync_all()?;
        self.sync_directory()
    }

    fn verify_ref(&self, artifact: &ArtifactRef) -> Result<(), CacheError> {
        let input = File::open(self.path(artifact))?;
        let actual = hash_copy(input, io::sink(), Some(artifact.size))?;
        if &actual != artifact {
            return Err(CacheError::Integrity);
        }
        Ok(())
    }

    pub fn verify(&self, artifact: ArtifactRef) -> Result<(), CacheError> {
        self.verify_ref(&artifact)
    }

    /// Open the cached file for `artifact` for reading.
    ///
    /// The file length must equal `artifact.size`; the content is not rehashed.
    /// The receiver must verify the complete artifact before publishing it.
    pub fn open_reader(&self, artifact: ArtifactRef) -> Result<File, CacheError> {
        let file = File::open(self.path(&artifact))?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != artifact.size {
            return Err(CacheError::Integrity);
        }
        Ok(file)
    }

    /// Copy to an unpublished output, returning success only after verification.
    pub fn copy_verified(
        &self,
        artifact: ArtifactRef,
        output: impl Write,
    ) -> Result<(), CacheError> {
        let input = File::open(self.path(&artifact))?;
        let actual = hash_copy(input, output, Some(artifact.size))?;
        if actual != artifact {
            return Err(CacheError::Integrity);
        }
        Ok(())
    }

    /// Open or create resumable staging for `artifact`.
    ///
    /// Staged bytes live in `<root>/partial/<digest>` and are never visible as
    /// cache entries until `Partial::finish` verifies them. An exclusive
    /// advisory lock on `<digest>.lock` is held for the `Partial`'s lifetime;
    /// a second live handle gets `CacheError::Busy`. The lock file is a
    /// zero-length file that is deliberately never deleted: removing it while
    /// another opener may hold it would let two handles lock different inodes.
    /// It costs one empty directory entry per artifact that was ever staged.
    ///
    /// A staged file longer than `artifact.size` is corrupt and is reset to 0.
    pub fn partial(&self, artifact: ArtifactRef) -> Result<Partial, CacheError> {
        let dir = self.root.join("partial");
        fs::create_dir_all(&dir)?;
        let name = artifact.digest.to_string();
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(format!("{name}.lock")))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(CacheError::Busy),
            Err(TryLockError::Error(err)) => return Err(err.into()),
        }
        let path = dir.join(&name);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        let mut offset = file.metadata()?.len();
        if offset > artifact.size {
            file.set_len(0)?;
            offset = 0;
        }
        file.seek(SeekFrom::Start(offset))?;
        Ok(Partial {
            cache: self.clone(),
            artifact,
            path,
            file,
            offset,
            _lock: lock,
        })
    }

    /// Transfer a verified artifact without buffering it in memory.
    pub fn transfer_to(&self, destination: &Self, artifact: ArtifactRef) -> Result<(), CacheError> {
        match destination.verify_durable(&artifact) {
            Ok(()) => return Ok(()),
            Err(CacheError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        let input = File::open(self.path(&artifact))?;
        destination.import(artifact, input)
    }
}

/// Resumable, locked staging for one artifact. See `Cache::partial`.
///
/// Crash semantics: only bytes covered by a completed `sync` are guaranteed to
/// survive a crash. Unsynced appended bytes may be lost or, on some
/// filesystems, be replaced by garbage. That is safe because `finish` verifies
/// the full size and BLAKE3 digest of the staged file before publishing, and
/// deletes it on mismatch so the next attempt restarts at offset 0.
#[derive(Debug)]
pub struct Partial {
    cache: Cache,
    artifact: ArtifactRef,
    path: PathBuf,
    file: File,
    offset: u64,
    // Held (never read) so the advisory lock lasts as long as this handle.
    _lock: File,
}

impl Partial {
    pub fn artifact(&self) -> ArtifactRef {
        self.artifact
    }

    /// Bytes retained so far (where to resume).
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Append at `offset()`. Fails with `Integrity`, leaving the staged file
    /// unchanged, if the bytes would exceed `artifact.size`.
    pub fn append(&mut self, bytes: &[u8]) -> Result<(), CacheError> {
        let end = self
            .offset
            .checked_add(bytes.len() as u64)
            .ok_or(CacheError::SizeOverflow)?;
        if end > self.artifact.size {
            return Err(CacheError::Integrity);
        }
        if let Err(err) = self.file.write_all(bytes) {
            // Roll back a short write so offset() stays truthful.
            let _ = self.file.set_len(self.offset);
            let _ = self.file.seek(SeekFrom::Start(self.offset));
            return Err(err.into());
        }
        self.offset = end;
        Ok(())
    }

    /// Fsync retained data so `offset()` survives a crash.
    pub fn sync(&mut self) -> Result<(), CacheError> {
        self.file.sync_all()?;
        File::open(self.cache.root.join("partial"))?.sync_all()?;
        self.cache.sync_directory()?;
        Ok(())
    }

    /// Verify and publish. Requires `offset() == artifact.size`, otherwise
    /// returns `Integrity` and keeps the staged bytes. On digest mismatch the
    /// staged file is deleted and `Integrity` is returned. Publication has the
    /// same durability and no-clobber semantics as `Cache::import`; an existing
    /// valid entry is accepted.
    pub fn finish(self) -> Result<(), CacheError> {
        self.finish_inner(None)
    }

    /// Verify size, BLAKE3 and SHA-256 before publishing resumable bytes.
    /// Incomplete staging is retained; complete staging that fails verification
    /// is discarded. An existing entry must pass the same pinned checks.
    pub fn finish_pinned(self, expected_sha256: Sha256) -> Result<(), CacheError> {
        self.finish_inner(Some(expected_sha256))
    }

    fn finish_inner(self, sha256: Option<Sha256>) -> Result<(), CacheError> {
        if self.offset != self.artifact.size {
            return Err(CacheError::Integrity);
        }
        self.file.sync_all()?;
        let input = File::open(&self.path)?;
        let actual = match sha256 {
            Some(sha256) => hash_copy_pinned(input, io::sink(), self.artifact.size, sha256),
            None => hash_copy(input, io::sink(), Some(self.artifact.size)),
        };
        if matches!(actual, Err(CacheError::Integrity))
            || matches!(&actual, Ok(actual) if *actual != self.artifact)
        {
            fs::remove_file(&self.path)?;
            return Err(CacheError::Integrity);
        }
        actual?;
        let target = self.cache.path(&self.artifact);
        match fs::hard_link(&self.path, &target) {
            Ok(()) => self.cache.sync_directory()?,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                if let Some(sha256) = sha256 {
                    self.cache.open_pinned(self.artifact, sha256)?.sync_all()?;
                    self.cache.sync_directory()?;
                } else {
                    self.cache.verify_durable(&self.artifact)?;
                }
            }
            Err(err) => return Err(err.into()),
        }
        fs::remove_file(&self.path)?;
        Ok(())
    }

    /// Delete the staged bytes.
    pub fn discard(self) -> Result<(), CacheError> {
        fs::remove_file(&self.path)?;
        Ok(())
    }
}

fn hash_copy(
    input: impl Read,
    output: impl Write,
    limit: Option<u64>,
) -> Result<ArtifactRef, CacheError> {
    hash_copy_inner(input, output, limit, None)
}

fn hash_copy_pinned(
    input: impl Read,
    output: impl Write,
    expected_size: u64,
    expected_sha256: Sha256,
) -> Result<ArtifactRef, CacheError> {
    let mut sha256 = Sha256Hasher::new();
    let artifact = hash_copy_inner(input, output, Some(expected_size), Some(&mut sha256))?;
    if artifact.size != expected_size || Sha256(sha256.finalize().into()) != expected_sha256 {
        return Err(CacheError::Integrity);
    }
    Ok(artifact)
}

fn hash_copy_inner(
    mut input: impl Read,
    mut output: impl Write,
    limit: Option<u64>,
    mut sha256: Option<&mut Sha256Hasher>,
) -> Result<ArtifactRef, CacheError> {
    let mut hasher = blake3::Hasher::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        // Read one byte beyond the declared size to detect an overlong stream.
        let max = match limit {
            Some(limit) => usize::try_from(limit.saturating_sub(size).saturating_add(1))
                .unwrap_or(usize::MAX)
                .min(buffer.len()),
            None => buffer.len(),
        };
        let count = match input.read(&mut buffer[..max]) {
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            other => other?,
        };
        if count == 0 {
            break;
        }
        size = size
            .checked_add(count as u64)
            .ok_or(CacheError::SizeOverflow)?;
        if limit.is_some_and(|limit| size > limit) {
            return Err(CacheError::Integrity);
        }
        hasher.update(&buffer[..count]);
        if let Some(sha256) = &mut sha256 {
            sha256.update(&buffer[..count]);
        }
        output.write_all(&buffer[..count])?;
    }
    Ok(ArtifactRef {
        digest: Digest(*hasher.finalize().as_bytes()),
        size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    fn cache() -> (tempfile::TempDir, Cache) {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        (dir, cache)
    }

    fn sha(data: &[u8]) -> Sha256 {
        Sha256(Sha256Hasher::digest(data).into())
    }

    fn reference(data: &[u8]) -> ArtifactRef {
        ArtifactRef {
            digest: Digest(*blake3::hash(data).as_bytes()),
            size: data.len() as u64,
        }
    }

    #[test]
    fn pinned_staging_checks_bounds_and_sha256() {
        let (dir, cache) = cache();
        let data = b"hello";
        let artifact = reference(data);
        assert!(matches!(
            cache.import_pinned(artifact, sha(b"wrong"), &data[..]),
            Err(CacheError::Integrity)
        ));
        assert!(matches!(
            cache.import_pinned(reference(b"wrong"), sha(data), &data[..]),
            Err(CacheError::Integrity)
        ));
        let mut wrong_size = artifact;
        wrong_size.size += 1;
        assert!(matches!(
            cache.import_pinned(wrong_size, sha(data), &data[..]),
            Err(CacheError::Integrity)
        ));
        let mut long = &b"hello extra"[..];
        assert!(matches!(
            cache.import_pinned(artifact, sha(data), &mut long),
            Err(CacheError::Integrity)
        ));
        assert_eq!(long, b"extra");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        let empty = reference(b"");
        cache.import_pinned(empty, sha(b""), &b""[..]).unwrap();
        cache.open_pinned(empty, sha(b"")).unwrap();
    }

    #[test]
    fn pinned_reopen_and_retry_detect_corruption() {
        let (_dir, cache) = cache();
        let data = b"hello";
        let artifact = reference(data);
        cache.import_pinned(artifact, sha(data), &data[..]).unwrap();
        cache.import_pinned(artifact, sha(data), &data[..]).unwrap();
        let mut file = cache.open_pinned(artifact, sha(data)).unwrap();
        let mut read = Vec::new();
        file.read_to_end(&mut read).unwrap();
        assert_eq!(read, data);
        assert!(matches!(
            cache.open_pinned(artifact, sha(b"wrong")),
            Err(CacheError::Integrity)
        ));
        let mut wrong_ref = artifact;
        wrong_ref.size += 1;
        assert!(matches!(
            cache.open_pinned(wrong_ref, sha(data)),
            Err(CacheError::Integrity)
        ));
        fs::write(cache.path(&artifact), b"wrong").unwrap();
        assert!(matches!(
            cache.open_pinned(artifact, sha(b"wrong")),
            Err(CacheError::Integrity)
        ));
        assert!(matches!(
            cache.import_pinned(artifact, sha(data), &data[..]),
            Err(CacheError::Integrity)
        ));
    }

    #[test]
    fn pinned_stream_crosses_buffer_boundaries() {
        let (_dir, cache) = cache();
        let data: Vec<u8> = (0..150_000).map(|i| (i % 251) as u8).collect();
        let artifact = reference(&data);
        cache
            .import_pinned(artifact, sha(&data), &data[..])
            .unwrap();
        let mut file = cache.open_pinned(artifact, sha(&data)).unwrap();
        let mut actual = Vec::new();
        file.read_to_end(&mut actual).unwrap();
        assert_eq!(actual, data);
    }

    #[test]
    fn concurrent_pinned_staging_is_idempotent() {
        let (dir, cache) = cache();
        let cache = Arc::new(cache);
        let barrier = Arc::new(Barrier::new(8));
        let artifact = reference(b"hello");
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let cache = cache.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    cache
                        .import_pinned(artifact, sha(b"hello"), &b"hello"[..])
                        .unwrap()
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        cache.open_pinned(artifact, sha(b"hello")).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn reuse_and_corruption_are_checked() {
        let (dir, cache) = cache();
        let artifact = cache.insert(&b"hello"[..]).unwrap();
        let reopened = Cache::open(dir.path()).unwrap();
        let mut output = Vec::new();
        reopened.copy_verified(artifact, &mut output).unwrap();
        assert_eq!(output, b"hello");
        assert_eq!(reopened.insert(&b"hello"[..]).unwrap(), artifact);
        fs::write(cache.path(&artifact), b"wrong").unwrap();
        assert!(matches!(cache.verify(artifact), Err(CacheError::Integrity)));
        assert!(matches!(
            cache.insert(&b"hello"[..]),
            Err(CacheError::Integrity)
        ));
        assert!(matches!(
            cache.copy_verified(artifact, Vec::new()),
            Err(CacheError::Integrity)
        ));
    }

    #[test]
    fn failed_import_does_not_publish_and_reads_are_bounded() {
        let (_source_dir, source) = cache();
        let artifact = source.insert(&b"hello"[..]).unwrap();
        let (dir, dest) = cache();
        assert!(matches!(
            dest.import(artifact, &b"wrong"[..]),
            Err(CacheError::Integrity)
        ));
        let mut long = &b"hello extra bytes"[..];
        assert!(matches!(
            dest.import(artifact, &mut long),
            Err(CacheError::Integrity)
        ));
        assert_eq!(long, b"extra bytes");
        assert!(matches!(
            dest.import(artifact, &b"hi"[..]),
            Err(CacheError::Integrity)
        ));
        assert!(!dest.path(&artifact).exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn open_reader_checks_file_length() {
        let (_dir, cache) = cache();
        let artifact = cache.insert(&b"hello"[..]).unwrap();
        let mut bytes = Vec::new();
        cache
            .open_reader(artifact)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, b"hello");
        fs::write(cache.path(&artifact), b"hi").unwrap();
        assert!(matches!(
            cache.open_reader(artifact),
            Err(CacheError::Integrity)
        ));
        fs::write(cache.path(&artifact), b"hello extra").unwrap();
        assert!(matches!(
            cache.open_reader(artifact),
            Err(CacheError::Integrity)
        ));
        fs::remove_file(cache.path(&artifact)).unwrap();
        assert!(matches!(
            cache.open_reader(artifact),
            Err(CacheError::Io(_))
        ));
    }

    #[test]
    fn concurrent_writers_publish_one_valid_blob() {
        let (dir, cache) = cache();
        let cache = Arc::new(cache);
        let barrier = Arc::new(Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let cache = cache.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    cache.insert(&b"shared artifact"[..]).unwrap()
                })
            })
            .collect();
        let artifacts: Vec<_> = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect();
        assert!(artifacts.iter().all(|a| a == &artifacts[0]));
        cache.verify(artifacts[0]).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn transfer_copies_missing_and_reuses_verified_destination() {
        let (_source_dir, source) = cache();
        let (_dest_dir, dest) = cache();
        let artifact = source.insert(&b"transfer"[..]).unwrap();
        source.transfer_to(&dest, artifact).unwrap();
        fs::remove_file(source.path(&artifact)).unwrap();
        source.transfer_to(&dest, artifact).unwrap();
        fs::write(dest.path(&artifact), b"corrupt!").unwrap();
        assert!(matches!(
            source.transfer_to(&dest, artifact),
            Err(CacheError::Integrity)
        ));
    }

    fn blob(len: usize) -> (Vec<u8>, ArtifactRef) {
        let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        let artifact = cache().1.insert(&data[..]).unwrap();
        (data, artifact)
    }

    fn staged(dir: &tempfile::TempDir, artifact: &ArtifactRef) -> PathBuf {
        dir.path().join("partial").join(artifact.digest.to_string())
    }

    #[test]
    fn partial_resumes_and_finish_publishes() {
        let (dir, cache) = cache();
        let (data, artifact) = blob(1000);
        let mut partial = cache.partial(artifact).unwrap();
        assert_eq!(partial.offset(), 0);
        partial.append(&data[..400]).unwrap();
        partial.sync().unwrap();
        drop(partial);

        let mut partial = cache.partial(artifact).unwrap();
        assert_eq!(partial.artifact(), artifact);
        assert_eq!(partial.offset(), 400);
        partial.append(&data[400..]).unwrap();
        assert_eq!(partial.offset(), 1000);
        partial.finish().unwrap();
        cache.verify(artifact).unwrap();
        assert!(!staged(&dir, &artifact).exists());
    }

    #[test]
    fn pinned_partial_resumes_and_checks_both_hashes() {
        let (dir, cache) = cache();
        let (data, artifact) = blob(1000);
        let mut partial = cache.partial(artifact).unwrap();
        partial.append(&data[..400]).unwrap();
        partial.sync().unwrap();
        assert!(matches!(
            partial.finish_pinned(sha(&data)),
            Err(CacheError::Integrity)
        ));
        let mut partial = cache.partial(artifact).unwrap();
        assert_eq!(partial.offset(), 400);
        partial.append(&data[400..]).unwrap();
        assert!(matches!(
            partial.finish_pinned(sha(b"wrong")),
            Err(CacheError::Integrity)
        ));
        assert!(!staged(&dir, &artifact).exists());
        assert!(!cache.path(&artifact).exists());

        let mut partial = cache.partial(artifact).unwrap();
        partial.append(&data).unwrap();
        partial.finish_pinned(sha(&data)).unwrap();
        cache.open_pinned(artifact, sha(&data)).unwrap();
    }

    #[test]
    fn pinned_partial_checks_existing_target_before_accepting_race() {
        let (dir, cache) = cache();
        let (data, artifact) = blob(100);
        let mut partial = cache.partial(artifact).unwrap();
        partial.append(&data).unwrap();
        // Another publisher wins after staging is complete.
        fs::write(cache.path(&artifact), vec![0; data.len()]).unwrap();
        assert!(matches!(
            partial.finish_pinned(sha(&data)),
            Err(CacheError::Integrity)
        ));
        assert_eq!(
            fs::read(cache.path(&artifact)).unwrap(),
            vec![0; data.len()]
        );
        assert!(staged(&dir, &artifact).exists());
        fs::remove_file(cache.path(&artifact)).unwrap();
        cache
            .partial(artifact)
            .unwrap()
            .finish_pinned(sha(&data))
            .unwrap();

        let mut partial = cache.partial(artifact).unwrap();
        partial.append(&data).unwrap();
        partial.finish_pinned(sha(&data)).unwrap();
        assert!(!staged(&dir, &artifact).exists());
    }

    #[test]
    fn partial_corruption_is_discarded_on_finish() {
        let (dir, cache) = cache();
        let (data, artifact) = blob(100);
        let mut partial = cache.partial(artifact).unwrap();
        let mut bad = data.clone();
        bad[50] ^= 1;
        partial.append(&bad).unwrap();
        assert!(matches!(partial.finish(), Err(CacheError::Integrity)));
        assert!(!staged(&dir, &artifact).exists());
        assert!(cache.verify(artifact).is_err());
        assert_eq!(cache.partial(artifact).unwrap().offset(), 0);
    }

    #[test]
    fn partial_rejects_overlong_append_and_early_finish() {
        let (dir, cache) = cache();
        let (data, artifact) = blob(10);
        let mut partial = cache.partial(artifact).unwrap();
        partial.append(&data[..6]).unwrap();
        assert!(matches!(
            partial.append(&data[..5]),
            Err(CacheError::Integrity)
        ));
        assert_eq!(partial.offset(), 6);
        assert_eq!(fs::metadata(staged(&dir, &artifact)).unwrap().len(), 6);
        assert!(matches!(partial.finish(), Err(CacheError::Integrity)));
        assert_eq!(fs::metadata(staged(&dir, &artifact)).unwrap().len(), 6);
        assert_eq!(cache.partial(artifact).unwrap().offset(), 6);
    }

    #[test]
    fn partial_is_exclusive_while_open() {
        let (_dir, cache) = cache();
        let (_, artifact) = blob(10);
        let first = cache.partial(artifact).unwrap();
        assert!(matches!(cache.partial(artifact), Err(CacheError::Busy)));
        drop(first);
        cache.partial(artifact).unwrap();
    }

    #[test]
    fn partial_overlong_staged_file_resets() {
        let (dir, cache) = cache();
        let (_, artifact) = blob(10);
        drop(cache.partial(artifact).unwrap());
        fs::write(staged(&dir, &artifact), [7u8; 30]).unwrap();
        let partial = cache.partial(artifact).unwrap();
        assert_eq!(partial.offset(), 0);
        assert_eq!(fs::metadata(staged(&dir, &artifact)).unwrap().len(), 0);
    }

    #[test]
    fn partial_zero_size_and_discard() {
        let (dir, cache) = cache();
        let (_, empty) = blob(0);
        cache.partial(empty).unwrap().finish().unwrap();
        cache.verify(empty).unwrap();

        let (data, artifact) = blob(5);
        let mut partial = cache.partial(artifact).unwrap();
        partial.append(&data[..2]).unwrap();
        partial.discard().unwrap();
        assert!(!staged(&dir, &artifact).exists());
        assert_eq!(cache.partial(artifact).unwrap().offset(), 0);
    }
}
