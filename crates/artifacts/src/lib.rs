//! Local content-addressed artifact storage.
//!
//! Callers of `copy_verified` must only publish the output after it succeeds.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use hydra_protocol::{ArtifactRef, Digest};
use tempfile::NamedTempFile;
use thiserror::Error;

/// Maximum allocation and response size for a single artifact chunk.
pub const MAX_CHUNK_BYTES: usize = 1024 * 1024;

#[derive(Debug, Error)]
pub enum CacheError {
    #[error("cache I/O: {0}")]
    Io(#[from] io::Error),
    #[error("artifact size or digest does not match its reference")]
    Integrity,
    #[error("artifact is too large")]
    SizeOverflow,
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

    /// Stream an artifact into the cache and return its reference.
    pub fn insert(&self, input: impl Read) -> Result<ArtifactRef, CacheError> {
        let mut temp = NamedTempFile::new_in(&self.root)?;
        let artifact = hash_copy(input, &mut temp, None)?;
        self.publish(temp, &artifact)?;
        Ok(artifact)
    }

    /// Import no more than the declared size plus one byte, rejecting mismatches.
    pub fn import(&self, expected: ArtifactRef, input: impl Read) -> Result<(), CacheError> {
        let mut temp = NamedTempFile::new_in(&self.root)?;
        let actual = hash_copy(input, &mut temp, Some(expected.size))?;
        if actual != expected {
            return Err(CacheError::Integrity);
        }
        self.publish(temp, &expected)
    }

    fn publish(&self, temp: NamedTempFile, artifact: &ArtifactRef) -> Result<(), CacheError> {
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(self.path(artifact)) {
            Ok(_) => self.sync_directory(),
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {
                self.verify_durable(artifact)
            }
            Err(err) => Err(err.error.into()),
        }
    }

    fn sync_directory(&self) -> Result<(), CacheError> {
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    fn verify_durable(&self, artifact: &ArtifactRef) -> Result<(), CacheError> {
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

    /// Read a bounded range from a cached artifact without rehashing it.
    ///
    /// The returned bytes are not independently verified. A receiver must import
    /// the complete artifact through `Cache::import` before publishing it.
    pub fn read_chunk(
        &self,
        artifact: ArtifactRef,
        offset: u64,
        max_bytes: usize,
    ) -> Result<Vec<u8>, CacheError> {
        if max_bytes > MAX_CHUNK_BYTES {
            return Err(CacheError::SizeOverflow);
        }
        if offset > artifact.size {
            return Err(CacheError::Integrity);
        }
        let mut input = File::open(self.path(&artifact))?;
        if input.metadata()?.len() != artifact.size {
            return Err(CacheError::Integrity);
        }
        let count = usize::try_from((artifact.size - offset).min(max_bytes as u64))
            .map_err(|_| CacheError::SizeOverflow)?;
        let mut bytes = vec![0; count];
        input.seek(SeekFrom::Start(offset))?;
        match input.read_exact(&mut bytes) {
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(CacheError::Integrity);
            }
            result => result?,
        }
        if input.metadata()?.len() != artifact.size {
            return Err(CacheError::Integrity);
        }
        Ok(bytes)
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

fn hash_copy(
    mut input: impl Read,
    mut output: impl Write,
    limit: Option<u64>,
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
    fn chunk_reads_are_bounded_and_check_file_size() {
        let (_dir, cache) = cache();
        let artifact = cache.insert(&b"hello"[..]).unwrap();
        assert_eq!(cache.read_chunk(artifact, 0, 2).unwrap(), b"he");
        assert_eq!(
            cache.read_chunk(artifact, 3, MAX_CHUNK_BYTES).unwrap(),
            b"lo"
        );
        assert!(cache.read_chunk(artifact, 5, 10).unwrap().is_empty());
        assert!(cache.read_chunk(artifact, 0, 0).unwrap().is_empty());
        assert!(matches!(
            cache.read_chunk(artifact, 6, 1),
            Err(CacheError::Integrity)
        ));
        assert!(matches!(
            cache.read_chunk(artifact, 0, usize::MAX),
            Err(CacheError::SizeOverflow)
        ));
        fs::write(cache.path(&artifact), b"hi").unwrap();
        assert!(matches!(
            cache.read_chunk(artifact, 0, 1),
            Err(CacheError::Integrity)
        ));
        fs::write(cache.path(&artifact), b"hello extra").unwrap();
        assert!(matches!(
            cache.read_chunk(artifact, 5, 1),
            Err(CacheError::Integrity)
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
}
