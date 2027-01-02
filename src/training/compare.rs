//! Compare two exported Phase 4 PEFT adapter directories deterministically.
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

use anyhow::{Context, Result, anyhow, ensure};
use hydra_protocol::Sha256;
use serde::Serialize;

use super::{
    adapter::{self, ValidatedAdapter},
    sha256,
};

pub(super) const VERSION: u32 = 1;
const CONFIG_NAME: &str = "adapter_config.json";
const WEIGHTS_NAME: &str = "adapter_model.safetensors";

// Struct fields are declared in alphabetical order so serde_json emits canonical sorted keys.
#[derive(Debug, PartialEq, Serialize)]
struct FileSummary {
    sha256: Sha256,
    size: u64,
}

#[derive(Debug, PartialEq, Serialize)]
pub(super) struct Comparison {
    a: FileSummary,
    b: FileSummary,
    differing_tensors: u64,
    element_count: u64,
    max_abs_diff: f64,
    max_abs_diff_tensor: Option<String>,
    /// `norm(A - B) / norm(A)`, or `null` when `norm(A) == 0`.
    relative_l2: Option<f64>,
    rmse: f64,
    tensor_count: u64,
    version: u32,
}

impl Comparison {
    fn canonical(&self) -> Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

pub(super) fn run(a: &Path, b: &Path) -> Result<()> {
    let comparison = compare_dirs(a, b)?;
    let mut out = io::stdout().lock();
    out.write_all(&comparison.canonical()?)?;
    Ok(())
}

pub(super) fn compare_dirs(a: &Path, b: &Path) -> Result<Comparison> {
    let (config_a, weights_a) = read_adapter_dir(a)?;
    let (config_b, weights_b) = read_adapter_dir(b)?;
    // Validation pins every config field and accepts either order of the target set.
    let adapter_a = adapter::parse_validated(&config_a, &weights_a)
        .with_context(|| format!("validate adapter {}", a.display()))?;
    let adapter_b = adapter::parse_validated(&config_b, &weights_b)
        .with_context(|| format!("validate adapter {}", b.display()))?;
    let file_a = FileSummary {
        sha256: sha256(&weights_a),
        size: weights_a.len() as u64,
    };
    let file_b = FileSummary {
        sha256: sha256(&weights_b),
        size: weights_b.len() as u64,
    };
    compare_validated(file_a, file_b, &adapter_a, &adapter_b)
}

fn compare_validated(
    a: FileSummary,
    b: FileSummary,
    adapter_a: &ValidatedAdapter<'_>,
    adapter_b: &ValidatedAdapter<'_>,
) -> Result<Comparison> {
    ensure!(
        adapter_a.tensors.len() == adapter_b.tensors.len(),
        "tensor count mismatch: {} vs {}",
        adapter_a.tensors.len(),
        adapter_b.tensors.len()
    );
    let mut element_count = 0u64;
    let mut differing_tensors = 0u64;
    let mut max_abs_diff = 0.0f64;
    let mut max_abs_diff_tensor = None;
    let mut sum_sq_diff = 0.0f64;
    let mut sum_sq_a = 0.0f64;

    // BTreeMap guarantees deterministic lexicographic tensor-name order.
    for (name, ta) in &adapter_a.tensors {
        let tb = adapter_b
            .tensors
            .get(name)
            .with_context(|| format!("missing tensor in adapter B: {name}"))?;
        ensure!(
            ta.shape == tb.shape,
            "tensor shape mismatch for {name}: {:?} vs {:?}",
            ta.shape,
            tb.shape
        );
        ensure!(
            ta.data.len() == tb.data.len() && ta.data.len() % 4 == 0,
            "tensor byte length mismatch for {name}"
        );
        let mut differs = false;
        for (ca, cb) in ta.data.chunks_exact(4).zip(tb.data.chunks_exact(4)) {
            let va = f64::from(f32::from_le_bytes(ca.try_into().unwrap()));
            let vb = f64::from(f32::from_le_bytes(cb.try_into().unwrap()));
            let diff = va - vb;
            let abs_diff = diff.abs();
            if diff != 0.0 {
                differs = true;
            }
            if abs_diff > max_abs_diff {
                max_abs_diff = abs_diff;
                max_abs_diff_tensor = Some(name.clone());
            }
            sum_sq_diff += diff * diff;
            sum_sq_a += va * va;
            element_count += 1;
        }
        if differs {
            differing_tensors += 1;
        }
    }

    ensure!(element_count > 0, "adapter contains no elements");
    let rmse = (sum_sq_diff / element_count as f64).sqrt();
    let norm_a = sum_sq_a.sqrt();
    let norm_diff = sum_sq_diff.sqrt();
    let relative_l2 = if norm_a == 0.0 {
        None
    } else {
        let ratio = norm_diff / norm_a;
        ensure!(ratio.is_finite(), "relative L2 is not finite");
        Some(ratio)
    };
    ensure!(
        max_abs_diff.is_finite() && rmse.is_finite(),
        "comparison metric is not finite"
    );

    Ok(Comparison {
        a,
        b,
        differing_tensors,
        element_count,
        max_abs_diff,
        max_abs_diff_tensor,
        relative_l2,
        rmse,
        tensor_count: adapter_a.tensors.len() as u64,
        version: VERSION,
    })
}

fn read_adapter_dir(dir: &Path) -> Result<(Vec<u8>, Vec<u8>)> {
    let meta = fs::symlink_metadata(dir)
        .with_context(|| format!("inspect adapter directory {}", dir.display()))?;
    ensure!(
        !meta.file_type().is_symlink() && meta.is_dir(),
        "adapter path must be a directory: {}",
        dir.display()
    );
    let mut entries = BTreeMap::new();
    for entry in
        fs::read_dir(dir).with_context(|| format!("read adapter directory {}", dir.display()))?
    {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow!("non-UTF-8 entry in adapter directory {}", dir.display()))?;
        let ft = entry.file_type()?;
        ensure!(
            ft.is_file(),
            "adapter directory entry must be a regular file: {name}"
        );
        entries.insert(name, entry.path());
    }
    ensure!(
        entries.len() == 2
            && entries.contains_key(CONFIG_NAME)
            && entries.contains_key(WEIGHTS_NAME),
        "adapter directory {} must contain only {CONFIG_NAME} and {WEIGHTS_NAME}",
        dir.display()
    );
    let config = read_bounded(
        &entries[CONFIG_NAME],
        adapter::MAX_CONFIG_BYTES,
        CONFIG_NAME,
    )?;
    let weights = read_bounded(
        &entries[WEIGHTS_NAME],
        adapter::MAX_WEIGHTS_BYTES,
        WEIGHTS_NAME,
    )?;
    Ok((config, weights))
}

fn read_bounded(path: &Path, max_bytes: usize, label: &str) -> Result<Vec<u8>> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(path).with_context(|| format!("open {label}"))?;
    let meta = file
        .metadata()
        .with_context(|| format!("inspect {label}"))?;
    ensure!(meta.is_file(), "{label} must be a regular file");
    ensure!(
        meta.len() <= max_bytes as u64,
        "{label} exceeds maximum size ({max_bytes} bytes)"
    );
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("read {label}"))?;
    ensure!(
        bytes.len() <= max_bytes,
        "{label} exceeds maximum size ({max_bytes} bytes)"
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use adapter::TensorView;
    use serde_json::{Value, json};

    fn write_adapter(dir: &Path, config: &[u8], weights: &[u8]) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(CONFIG_NAME), config).unwrap();
        fs::write(dir.join(WEIGHTS_NAME), weights).unwrap();
    }

    fn tensor_data_range(weights: &[u8], name: &str) -> (usize, usize) {
        let header_len = u64::from_le_bytes(weights[..8].try_into().unwrap()) as usize;
        let end = 8 + header_len;
        let header: Value = serde_json::from_slice(&weights[8..end]).unwrap();
        let offsets = header[name]["data_offsets"].as_array().unwrap();
        let start = end + offsets[0].as_u64().unwrap() as usize;
        let stop = end + offsets[1].as_u64().unwrap() as usize;
        (start, stop)
    }

    #[test]
    fn identical_adapters_give_zeros() {
        let (config, weights) = adapter::tests::fixture();
        let tmp = tempfile::tempdir().unwrap();
        let dir_a = tmp.path().join("a");
        let dir_b = tmp.path().join("b");
        write_adapter(&dir_a, &config, &weights);
        write_adapter(&dir_b, &config, &weights);

        let cmp = compare_dirs(&dir_a, &dir_b).unwrap();
        assert_eq!(cmp.version, 1);
        assert_eq!(cmp.a.sha256, cmp.b.sha256);
        assert_eq!(cmp.a.size, weights.len() as u64);
        assert_eq!(cmp.b.size, weights.len() as u64);
        assert_eq!(cmp.tensor_count, 96);
        assert_eq!(cmp.element_count, 96 * 4 * 2048);
        assert_eq!(cmp.differing_tensors, 0);
        assert_eq!(cmp.max_abs_diff, 0.0);
        assert_eq!(cmp.max_abs_diff_tensor, None);
        assert_eq!(cmp.rmse, 0.0);
        assert_eq!(cmp.relative_l2, Some(0.0));
        // Confirm keys are serialized in canonical alphabetical order.
        let json_text = String::from_utf8(cmp.canonical().unwrap()).unwrap();
        assert!(json_text.ends_with('\n'));
        let parsed: Value = serde_json::from_str(&json_text).unwrap();
        let keys: Vec<&str> = parsed
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        assert_eq!(keys, sorted);
    }

    #[test]
    fn known_perturbation_matches_hand_computed_metrics() {
        let (config, weights_a) = adapter::tests::fixture();
        let mut weights_b = weights_a.clone();
        let target_a = "base_model.model.model.layers.0.self_attn.q_proj.lora_B.weight";
        let target_b = "base_model.model.model.layers.5.self_attn.v_proj.lora_A.weight";
        let (start_a, _) = tensor_data_range(&weights_b, target_a);
        let (start_b, _) = tensor_data_range(&weights_b, target_b);
        // Fixture has a single 1.0 in target_a[0]; all other entries are 0.0.
        // Change target_a[0] from 1.0 to 4.0 (diff = -3.0) and target_b[0] from 0.0 to 4.0 (diff = -4.0).
        weights_b[start_a..start_a + 4].copy_from_slice(&4f32.to_le_bytes());
        weights_b[start_b..start_b + 4].copy_from_slice(&4f32.to_le_bytes());

        let tmp = tempfile::tempdir().unwrap();
        let dir_a = tmp.path().join("a");
        let dir_b = tmp.path().join("b");
        write_adapter(&dir_a, &config, &weights_a);
        write_adapter(&dir_b, &config, &weights_b);

        let cmp = compare_dirs(&dir_a, &dir_b).unwrap();
        let expected_elements = 96u64 * 4 * 2048;
        let expected_rmse = (25.0f64 / expected_elements as f64).sqrt();
        assert_eq!(cmp.differing_tensors, 2);
        assert_eq!(cmp.element_count, expected_elements);
        assert_eq!(cmp.max_abs_diff, 4.0);
        assert_eq!(cmp.max_abs_diff_tensor.as_deref(), Some(target_b));
        assert!((cmp.rmse - expected_rmse).abs() < 1e-15);
        // norm(A - B) = sqrt(3^2 + 4^2) = 5.0; norm(A) = 1.0 => relative_l2 = 5.0
        assert_eq!(cmp.relative_l2, Some(5.0));
    }

    #[test]
    fn zero_norm_reference_returns_null_relative_l2() {
        let zero = [0f32; 4];
        let other = [0f32, 0.0, 3.0, 4.0];
        let zero_bytes: Vec<u8> = zero.iter().flat_map(|v| v.to_le_bytes()).collect();
        let other_bytes: Vec<u8> = other.iter().flat_map(|v| v.to_le_bytes()).collect();
        fn mk(data: &[u8]) -> ValidatedAdapter<'_> {
            let mut tensors = BTreeMap::new();
            tensors.insert(
                "t".to_string(),
                TensorView {
                    shape: [2, 2],
                    data,
                },
            );
            ValidatedAdapter { tensors }
        }
        let summary = FileSummary {
            sha256: sha256(&zero_bytes),
            size: zero_bytes.len() as u64,
        };
        let cmp = compare_validated(
            FileSummary {
                sha256: summary.sha256,
                size: summary.size,
            },
            summary,
            &mk(&zero_bytes),
            &mk(&other_bytes),
        )
        .unwrap();
        assert_eq!(cmp.relative_l2, None);
        assert_eq!(cmp.max_abs_diff, 4.0);
        assert_eq!(cmp.rmse, (25.0f64 / 4.0).sqrt());
    }

    #[test]
    fn rejects_mismatched_shape_non_finite_and_differing_config() {
        let (config, weights) = adapter::tests::fixture();
        let tmp = tempfile::tempdir().unwrap();
        let dir_a = tmp.path().join("a");
        write_adapter(&dir_a, &config, &weights);

        // Mismatched shape via compare_dirs (caught by adapter::validate).
        let header_len = u64::from_le_bytes(weights[..8].try_into().unwrap()) as usize;
        let mut header: Value = serde_json::from_slice(&weights[8..8 + header_len]).unwrap();
        let first_name = "base_model.model.model.layers.0.self_attn.q_proj.lora_A.weight";
        header[first_name]["shape"] = json!([8, 1024]);
        let mut bad_header = serde_json::to_vec(&header).unwrap();
        assert_eq!(bad_header.len(), header_len);
        let mut bad_shape_weights = (bad_header.len() as u64).to_le_bytes().to_vec();
        bad_shape_weights.append(&mut bad_header);
        bad_shape_weights.extend_from_slice(&weights[8 + header_len..]);
        let dir_shape = tmp.path().join("bad-shape");
        write_adapter(&dir_shape, &config, &bad_shape_weights);
        let err = compare_dirs(&dir_a, &dir_shape).unwrap_err();
        assert!(
            format!("{err:#}").contains("invalid tensor schema"),
            "{err:#}"
        );

        // Mismatched shape via compare_validated directly.
        let bytes = [0u8; 16];
        let mut ta = BTreeMap::new();
        ta.insert(
            "t".to_string(),
            TensorView {
                shape: [2, 2],
                data: &bytes,
            },
        );
        let mut tb = BTreeMap::new();
        tb.insert(
            "t".to_string(),
            TensorView {
                shape: [1, 4],
                data: &bytes,
            },
        );
        let s = FileSummary {
            sha256: sha256(&bytes),
            size: bytes.len() as u64,
        };
        let err = compare_validated(
            FileSummary {
                sha256: s.sha256,
                size: s.size,
            },
            s,
            &ValidatedAdapter { tensors: ta },
            &ValidatedAdapter { tensors: tb },
        )
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("tensor shape mismatch for t"),
            "{err:#}"
        );

        // Non-finite weight.
        let mut nan_weights = weights.clone();
        let end = nan_weights.len();
        nan_weights[end - 4..].copy_from_slice(&f32::NAN.to_le_bytes());
        let dir_nan = tmp.path().join("nan");
        write_adapter(&dir_nan, &config, &nan_weights);
        let err = compare_dirs(&dir_a, &dir_nan).unwrap_err();
        assert!(
            format!("{err:#}").contains("non-finite adapter weight"),
            "{err:#}"
        );

        // PEFT serializes target_modules from a set, so its order varies between runs.
        let mut config_b: Value = serde_json::from_slice(&config).unwrap();
        config_b["target_modules"] = json!(["v_proj", "q_proj"]);
        let dir_cfg = tmp.path().join("cfg");
        write_adapter(&dir_cfg, &serde_json::to_vec(&config_b).unwrap(), &weights);
        assert_eq!(compare_dirs(&dir_a, &dir_cfg).unwrap().max_abs_diff, 0.0);

        config_b["r"] = json!(8);
        let dir_rank = tmp.path().join("rank");
        write_adapter(&dir_rank, &serde_json::to_vec(&config_b).unwrap(), &weights);
        let err = compare_dirs(&dir_a, &dir_rank).unwrap_err();
        assert!(
            format!("{err:#}").contains("adapter config differs from approved PEFT configuration"),
            "{err:#}"
        );

        // Extra file in adapter directory.
        let dir_extra = tmp.path().join("extra");
        write_adapter(&dir_extra, &config, &weights);
        fs::write(dir_extra.join("notes.txt"), b"x").unwrap();
        let err = compare_dirs(&dir_a, &dir_extra).unwrap_err();
        assert!(
            format!("{err:#}")
                .contains("must contain only adapter_config.json and adapter_model.safetensors"),
            "{err:#}"
        );
    }
}
