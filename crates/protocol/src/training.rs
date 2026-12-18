//! Bounded, transport-independent Phase 4 training artifact schemas.
//!
//! A signed catalog binds the serialized binding through `Task::input`. A signed
//! result binds the serialized descriptor through `TaskResult::output`. Callers
//! must verify the referenced bytes' digest and size before parsing and call
//! `validate`; validation alone does not establish artifact integrity or trust.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::{ArtifactRef, ProtocolError, Sha256};

pub const VERSION: u16 = 1;
pub const MAX_BINDING_BYTES: u64 = 64 * 1024;
pub const MAX_INPUT_PACKAGE_BYTES: u64 =
    MAX_BINDING_BYTES + MAX_SHARDS as u64 * crate::dataset::MAX_SHARD_BYTES + 4;
pub const MAX_CONFIG_BYTES: u64 = 16 * 1024;
pub const MAX_OUTPUT_PACKAGE_BYTES: u64 =
    MAX_DESCRIPTOR_BYTES + MAX_CONFIG_BYTES + MAX_ADAPTER_BYTES + 4;
pub const MAX_DESCRIPTOR_BYTES: u64 = 16 * 1024;
pub const MAX_RECIPE_BYTES: u64 = 64 * 1024;
pub const MAX_DATASET_MANIFEST_BYTES: u64 = 1024 * 1024;
pub const MAX_SHARDS: usize = 32;
pub const MAX_ADAPTER_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_ATTEMPTS: u64 = 2;
pub const SEEDS: [u64; 2] = [42, 43];

fn valid_ref(value: ArtifactRef, max: u64) -> bool {
    (1..=max).contains(&value.size)
}

/// CUDA compute capability required by the locally approved runner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CudaCapability {
    pub major: u16,
    pub minor: u16,
    pub min_memory_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrainingBinding {
    pub version: u16,
    pub recipe: ArtifactRef,
    pub dataset: ArtifactRef,
    pub parent_manifest_sha256: Sha256,
    pub runner_bundle_sha256: Sha256,
    /// Training shards in the exact order required by the recipe.
    pub shards: Vec<ArtifactRef>,
    pub seed: u64,
    pub cuda: CudaCapability,
}

impl TrainingBinding {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        let invalid = || ProtocolError::InvalidTraining("invalid training binding");
        if self.version != VERSION {
            return Err(ProtocolError::UnsupportedVersion);
        }
        if !valid_ref(self.recipe, MAX_RECIPE_BYTES)
            || !valid_ref(self.dataset, MAX_DATASET_MANIFEST_BYTES)
            || self.shards.is_empty()
            || self.shards.len() > MAX_SHARDS
            || !SEEDS.contains(&self.seed)
            || self.cuda.major == 0
            || self.cuda.major > 99
            || self.cuda.minor > 99
            || self.cuda.min_memory_bytes == 0
        {
            return Err(invalid());
        }
        let mut shards = BTreeSet::new();
        for shard in &self.shards {
            if !valid_ref(*shard, crate::dataset::MAX_SHARD_BYTES) || !shards.insert(shard.digest) {
                return Err(invalid());
            }
        }
        Ok(())
    }
}

/// Recorded environment identifiers, each printable ASCII and at most 256 bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrainingRuntime {
    pub platform: String,
    pub python: String,
    pub cuda_runtime: String,
    pub accelerator: String,
    pub torch: String,
    pub transformers: String,
    pub peft: String,
    pub accelerate: String,
    pub safetensors: String,
}
impl TrainingRuntime {
    fn valid(&self) -> bool {
        [
            &self.platform,
            &self.python,
            &self.cuda_runtime,
            &self.accelerator,
            &self.torch,
            &self.transformers,
            &self.peft,
            &self.accelerate,
            &self.safetensors,
        ]
        .iter()
        .all(|value| {
            !value.is_empty()
                && value.len() <= 256
                && value.bytes().all(|b| (0x20..=0x7e).contains(&b))
        })
    }
}

/// Actual execution evidence. Versions are bounded plain text, not commands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrainingResultDescriptor {
    pub version: u16,
    pub adapter: ArtifactRef,
    pub adapter_config: ArtifactRef,
    pub binding: ArtifactRef,
    pub recipe: ArtifactRef,
    pub seed: u64,
    pub attempt: u64,
    pub steps: u64,
    pub tokens: u64,
    pub runtime_ms: u64,
    pub peak_memory_bytes: u64,
    pub peak_cuda_reserved_bytes: u64,
    pub output_file_bytes: u64,
    pub runtime: TrainingRuntime,
}

impl TrainingResultDescriptor {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.version != VERSION {
            return Err(ProtocolError::UnsupportedVersion);
        }
        if !valid_ref(self.adapter, MAX_ADAPTER_BYTES)
            || !valid_ref(self.adapter_config, MAX_CONFIG_BYTES)
            || !valid_ref(self.binding, MAX_INPUT_PACKAGE_BYTES)
            || !valid_ref(self.recipe, MAX_RECIPE_BYTES)
            || !SEEDS.contains(&self.seed)
            || self.attempt == 0
            || self.steps == 0
            || self.tokens == 0
            || self.runtime_ms == 0
            || self.peak_memory_bytes == 0
            || self.peak_cuda_reserved_bytes == 0
            || self.adapter.size.checked_add(self.adapter_config.size)
                != Some(self.output_file_bytes)
            || !self.runtime.valid()
        {
            return Err(ProtocolError::InvalidTraining(
                "invalid training result descriptor",
            ));
        }
        Ok(())
    }

    /// Check cross-artifact identity after verifying the binding bytes.
    pub fn validate_binding(
        &self,
        binding_ref: ArtifactRef,
        binding: &TrainingBinding,
        attempt: u64,
    ) -> Result<(), ProtocolError> {
        self.validate()?;
        binding.validate()?;
        if self.binding != binding_ref
            || self.recipe != binding.recipe
            || self.seed != binding.seed
            || self.attempt != attempt
        {
            return Err(ProtocolError::InvalidTraining(
                "training result does not match binding",
            ));
        }
        Ok(())
    }
}

/// Frame metadata followed by raw parts. The application verifies every digest.
fn encode_package(
    metadata: &[u8],
    parts: &[&[u8]],
    max_metadata: u64,
    max_total: u64,
) -> Result<Vec<u8>, ProtocolError> {
    if metadata.is_empty() || metadata.len() as u64 > max_metadata {
        return Err(ProtocolError::InvalidTraining(
            "invalid package metadata length",
        ));
    }
    let total = parts
        .iter()
        .try_fold(4usize + metadata.len(), |n, part| n.checked_add(part.len()))
        .ok_or(ProtocolError::InvalidTraining("package too large"))?;
    if total as u64 > max_total {
        return Err(ProtocolError::InvalidTraining("package too large"));
    }
    let mut bytes = Vec::with_capacity(total);
    bytes.extend_from_slice(&(metadata.len() as u32).to_be_bytes());
    bytes.extend_from_slice(metadata);
    for part in parts {
        bytes.extend_from_slice(part);
    }
    Ok(bytes)
}
fn decode_package(
    bytes: &[u8],
    max_metadata: u64,
    max_total: u64,
) -> Result<(&[u8], &[u8]), ProtocolError> {
    if bytes.len() < 4 || bytes.len() as u64 > max_total {
        return Err(ProtocolError::InvalidTraining("invalid package length"));
    }
    let len = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
    if len == 0 || len as u64 > max_metadata || len > bytes.len() - 4 {
        return Err(ProtocolError::InvalidTraining(
            "invalid package metadata length",
        ));
    }
    Ok((&bytes[4..4 + len], &bytes[4 + len..]))
}
pub fn encode_input_package(metadata: &[u8], shards: &[&[u8]]) -> Result<Vec<u8>, ProtocolError> {
    encode_package(metadata, shards, MAX_BINDING_BYTES, MAX_INPUT_PACKAGE_BYTES)
}
pub fn decode_input_package(bytes: &[u8]) -> Result<(&[u8], &[u8]), ProtocolError> {
    decode_package(bytes, MAX_BINDING_BYTES, MAX_INPUT_PACKAGE_BYTES)
}
pub fn encode_output_package(
    metadata: &[u8],
    config: &[u8],
    adapter: &[u8],
) -> Result<Vec<u8>, ProtocolError> {
    if config.is_empty()
        || config.len() as u64 > MAX_CONFIG_BYTES
        || adapter.is_empty()
        || adapter.len() as u64 > MAX_ADAPTER_BYTES
    {
        return Err(ProtocolError::InvalidTraining("invalid adapter length"));
    }
    encode_package(
        metadata,
        &[config, adapter],
        MAX_DESCRIPTOR_BYTES,
        MAX_OUTPUT_PACKAGE_BYTES,
    )
}
pub fn decode_output_package(bytes: &[u8]) -> Result<(&[u8], &[u8]), ProtocolError> {
    decode_package(bytes, MAX_DESCRIPTOR_BYTES, MAX_OUTPUT_PACKAGE_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Digest;
    fn reference(n: u8, size: u64) -> ArtifactRef {
        ArtifactRef {
            digest: Digest([n; 32]),
            size,
        }
    }
    fn binding() -> TrainingBinding {
        TrainingBinding {
            version: VERSION,
            recipe: reference(1, 1),
            dataset: reference(2, 1),
            parent_manifest_sha256: Sha256([3; 32]),
            runner_bundle_sha256: Sha256([9; 32]),
            shards: vec![reference(4, 1)],
            seed: 42,
            cuda: CudaCapability {
                major: 8,
                minor: 0,
                min_memory_bytes: 1,
            },
        }
    }
    #[test]
    fn strict_bindings_and_package_bounds() {
        let b = binding();
        b.validate().unwrap();
        let mut bad = b.clone();
        bad.shards.push(b.shards[0]);
        assert!(bad.validate().is_err());
        bad = b.clone();
        bad.seed = 44;
        assert!(bad.validate().is_err());
        let wire = encode_input_package(b"{}", &[b"abc"]).unwrap();
        assert_eq!(
            decode_input_package(&wire).unwrap(),
            (&b"{}"[..], &b"abc"[..])
        );
        assert!(decode_input_package(&[0, 0, 0, 3, b'{']).is_err());
        assert!(encode_output_package(b"{}", &[], b"adapter").is_err());
        let mut value = serde_json::to_value(&b).unwrap();
        value["unknown"] = true.into();
        assert!(serde_json::from_value::<TrainingBinding>(value).is_err());
    }
    #[test]
    fn descriptor_cross_checks() {
        let b = binding();
        let r = reference(5, 100);
        let mut d = TrainingResultDescriptor {
            version: VERSION,
            adapter: reference(6, 1),
            adapter_config: reference(7, 1),
            binding: r,
            recipe: b.recipe,
            seed: 42,
            attempt: 1,
            steps: 1,
            tokens: 1,
            runtime_ms: 1,
            peak_memory_bytes: 1,
            peak_cuda_reserved_bytes: 1,
            output_file_bytes: 2,
            runtime: TrainingRuntime {
                platform: "linux".into(),
                python: "3".into(),
                cuda_runtime: "12".into(),
                accelerator: "gpu".into(),
                torch: "2".into(),
                transformers: "4".into(),
                peft: "1".into(),
                accelerate: "1".into(),
                safetensors: "1".into(),
            },
        };
        d.validate_binding(r, &b, 1).unwrap();
        d.adapter.size = MAX_ADAPTER_BYTES + 1;
        assert!(d.validate().is_err());
        d.adapter.size = 1;
        d.runtime.python = "non-ascii λ".into();
        assert!(d.validate().is_err());
        d.runtime.python = "3".into();
        d.attempt = 0;
        assert!(d.validate().is_err());
        d.attempt = 2;
        assert!(d.validate_binding(r, &b, 1).is_err());
    }
}
