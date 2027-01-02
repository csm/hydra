//! Verification of committed adapters and the recorded merge/conversion chain.
//!
//! The conversion records are operator-produced observations, not a proof that the
//! conversion was executed correctly. The coordinator is required on every verification.
use anyhow::{Context, Result, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::{ArtifactRef, PublicKey, Sha256};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

use super::super::{Model, bounded, sha};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::inference::evaluation) struct SeedLineage {
    pub(in crate::inference::evaluation) seed: u64,
    pub(in crate::inference::evaluation) training_input: ArtifactRef,
    pub(in crate::inference::evaluation) training_output: ArtifactRef,
    pub(in crate::inference::evaluation) merge_record_sha256: Sha256,
    pub(in crate::inference::evaluation) conversion_record_sha256: Sha256,
    pub(in crate::inference::evaluation) model_sha256: Sha256,
    pub(in crate::inference::evaluation) parent_sha256: Sha256,
    pub(in crate::inference::evaluation) parent_size: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::inference::evaluation) struct Lineage {
    version: u32,
    pub(in crate::inference::evaluation) dataset: ArtifactRef,
    pub(in crate::inference::evaluation) seeds: [SeedLineage; 2],
}

impl Lineage {
    pub(super) fn validate(&self, dataset: ArtifactRef, models: [Model; 2]) -> Result<()> {
        ensure!(
            self.version == 1 && self.dataset == dataset,
            "lineage dataset or version mismatch"
        );
        ensure!(
            self.seeds[0].seed == 42
                && self.seeds[1].seed == 43
                && self.seeds[0].model_sha256 == models[0].sha256
                && self.seeds[1].model_sha256 == models[1].sha256
                && self.seeds[0].parent_sha256 == self.seeds[1].parent_sha256
                && self.seeds[0].parent_size == self.seeds[1].parent_size
                && self.seeds[0].parent_size > 0,
            "lineage models or parent mismatch"
        );
        Ok(())
    }
    pub(in crate::inference::evaluation) fn parent(&self) -> (Sha256, u64) {
        (self.seeds[0].parent_sha256, self.seeds[0].parent_size)
    }
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a Value> {
    v.get(key)
        .with_context(|| format!("missing lineage field {key}"))
}
fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    field(v, key)?
        .as_str()
        .with_context(|| format!("invalid lineage field {key}"))
}
fn file(v: &Value, name: &str, bytes: &[u8]) -> Result<()> {
    let item = field(v, name)?;
    ensure!(
        string(item, "sha256")? == sha(bytes).to_string()
            && field(item, "bytes")?.as_u64() == Some(bytes.len() as u64),
        "adapter component differs from committed result"
    );
    Ok(())
}

/// Verify against the current committed coordinator snapshot. The returned summary
/// is meaningful only when reproduced with the same inputs and compared byte-for-byte.
pub(super) fn verify(
    coordinator: &Path,
    project: PublicKey,
    dataset: ArtifactRef,
    models: [Model; 2],
    merge_paths: [&Path; 2],
    conversion_paths: [&Path; 2],
) -> Result<Lineage> {
    ensure!(
        coordinator.join("artifacts").is_dir(),
        "training coordinator artifact cache is missing"
    );
    let cache = Cache::open(coordinator.join("artifacts"))?;
    let approved_parent: Value = serde_json::from_slice(include_bytes!(
        "../../../../spikes/phase4-compatibility/parent.json"
    ))?;
    let mut records = Vec::new();
    let mut settings = Vec::new();
    for (i, seed) in [42_u64, 43].into_iter().enumerate() {
        let (task, result) = crate::Coordinator::training_result(coordinator, project, seed)?;
        let (binding, _) = crate::training::read_input(
            &cache,
            &task,
            crate::training::BundlePolicy::IncludeFrozenPilot,
        )?;
        ensure!(
            binding.dataset == dataset && binding.seed == seed,
            "training dataset or seed differs from development run"
        );
        let package = crate::training::read_artifact(
            &cache,
            result.result.output,
            crate::training::MAX_OUTPUT_BYTES,
        )?;
        let (_, config, adapter) = crate::training::validate_output(
            &cache,
            &task,
            &result,
            &package,
            crate::training::BundlePolicy::IncludeFrozenPilot,
        )?;
        let merge_bytes = bounded(merge_paths[i], 1024 * 1024)?;
        let conversion_bytes = bounded(conversion_paths[i], 1024 * 1024)?;
        let merge: Value = serde_json::from_slice(&merge_bytes)?;
        let conversion: Value = serde_json::from_slice(&conversion_bytes)?;
        ensure!(
            string(&merge, "mode")? == "merge-exported-adapter"
                && field(&merge, "adapter_source_unchanged")?.as_bool() == Some(true)
                && string(&merge, "device")? == "cpu",
            "invalid adapter merge record"
        );
        ensure!(
            string(&merge, "parent_manifest_sha256")? == binding.parent_manifest_sha256.to_string(),
            "merge parent differs from training parent"
        );
        ensure!(
            field(&merge, "adapter_tensor_count")?.as_u64() == Some(96)
                && field(&merge, "merge_checked_layers")?.as_u64() == Some(24)
                && field(&merge, "merge_checked_targets_per_layer")?
                    == &serde_json::json!(["q_proj", "v_proj"])
                && field(&merge, "lora")?
                    == &serde_json::json!({"rank": 4, "alpha": 8, "targets": ["q_proj", "v_proj"]}),
            "merge checks differ from pilot recipe"
        );
        let adapters = field(&merge, "adapter_files")?;
        ensure!(
            adapters.as_object().is_some_and(|o| o.len() == 2),
            "unexpected adapter inventory"
        );
        file(adapters, "adapter_config.json", config)?;
        file(adapters, "adapter_model.safetensors", adapter)?;
        ensure!(
            field(&conversion, "schema")?.as_u64() == Some(1)
                && string(&conversion, "commit")? == "88405c1afe4557e6e90e078650d94d61a3a568aa",
            "unsupported conversion record"
        );
        ensure!(
            string(field(&conversion, "source")?, "archive_sha256")?
                == "6d0d668d61d3fd223a78890ed6685cd412f3c118df8092ec5f45b9fea9c11759",
            "conversion source archive mismatch"
        );
        ensure!(
            string(&conversion, "training_evidence_sha256")? == sha(&merge_bytes).to_string(),
            "conversion refers to a different merge record"
        );
        let inputs = field(&conversion, "inputs")?;
        ensure!(
            field(inputs, "parent")? == field(&approved_parent, "files")?,
            "conversion parent inventory differs from pinned parent"
        );
        ensure!(
            field(inputs, "merged")? == field(&merge, "merged_files")?,
            "conversion merged inventory differs from merge record"
        );
        let converted = field(&conversion, "models")?;
        let merged = field(converted, "merged")?;
        let parent = field(converted, "parent")?;
        ensure!(
            string(merged, "q4_k_m_sha256")? == models[i].sha256.to_string()
                && field(merged, "q4_k_m_bytes")?.as_u64() == Some(models[i].artifact.size),
            "conversion output differs from staged model"
        );
        let parent_sha: Sha256 = string(parent, "q4_k_m_sha256")?.parse()?;
        let command = field(merged, "convert_command")?
            .as_array()
            .context("invalid conversion command")?;
        let quant = field(merged, "quantize_command")?
            .as_array()
            .context("invalid quantization command")?;
        ensure!(
            command.len() == 7
                && command[3] == "--outfile"
                && command[5] == "--outtype"
                && command[6] == "f16"
                && quant.len() == 5
                && quant[3] == "Q4_K_M"
                && quant[4]
                    .as_str()
                    .is_some_and(|s| s.parse::<u32>().is_ok_and(|n| n > 0)),
            "unexpected conversion settings"
        );
        let parent_command = field(parent, "convert_command")?
            .as_array()
            .context("invalid parent conversion command")?;
        let parent_quant = field(parent, "quantize_command")?
            .as_array()
            .context("invalid parent quantization command")?;
        ensure!(
            parent_command.len() == 7
                && parent_quant.len() == 5
                && parent_command[3] == command[3]
                && parent_command[5..] == command[5..]
                && parent_command[4] == parent_quant[1]
                && command[4] == quant[1]
                && parent_quant[3..] == quant[3..],
            "parent conversion settings differ from candidate"
        );
        settings.push((
            field(&conversion, "source")?.clone(),
            field(&conversion, "tools")?.clone(),
            quant[4].clone(),
        ));
        records.push(SeedLineage {
            seed,
            training_input: task.input,
            training_output: result.result.output,
            merge_record_sha256: sha(&merge_bytes),
            conversion_record_sha256: sha(&conversion_bytes),
            model_sha256: models[i].sha256,
            parent_sha256: parent_sha,
            parent_size: field(parent, "q4_k_m_bytes")?
                .as_u64()
                .context("invalid parent size")?,
        });
    }
    // Tool paths may differ between hosts. Compare pinned executable content rather than paths.
    ensure!(
        settings[0].0 == settings[1].0 && settings[0].2 == settings[1].2,
        "seed conversion source or settings differ"
    );
    for name in ["converter", "quantize", "server"] {
        ensure!(
            string(field(&settings[0].1, name)?, "sha256")?
                == string(field(&settings[1].1, name)?, "sha256")?,
            "seed conversion tools differ"
        );
    }
    let lineage = Lineage {
        version: 1,
        dataset,
        seeds: records
            .try_into()
            .map_err(|_| anyhow::anyhow!("wrong seed count"))?,
    };
    lineage.validate(dataset, models)?;
    Ok(lineage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::evaluation::ref_bytes;

    #[test]
    fn rejects_swapped_models_and_missing_coordinator_without_creating_it() {
        let dataset = ref_bytes(b"dataset");
        let models = [
            Model {
                artifact: ref_bytes(b"42"),
                sha256: sha(b"42"),
            },
            Model {
                artifact: ref_bytes(b"43"),
                sha256: sha(b"43"),
            },
        ];
        let seed = |number, model| SeedLineage {
            seed: number,
            training_input: dataset,
            training_output: dataset,
            merge_record_sha256: sha(b"merge"),
            conversion_record_sha256: sha(b"conversion"),
            model_sha256: model,
            parent_sha256: sha(b"parent"),
            parent_size: 6,
        };
        let lineage = Lineage {
            version: 1,
            dataset,
            seeds: [seed(42, models[0].sha256), seed(43, models[1].sha256)],
        };
        lineage.validate(dataset, models).unwrap();
        assert!(lineage.validate(dataset, [models[1], models[0]]).is_err());
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing");
        assert!(
            verify(
                &missing,
                (&hydra_protocol::SigningKey::from_bytes(&[1; 32])).into(),
                dataset,
                models,
                [&missing, &missing],
                [&missing, &missing]
            )
            .is_err()
        );
        assert!(!missing.exists());
    }
}
