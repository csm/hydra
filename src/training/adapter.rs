//! Independent validation of the approved Phase 4 PEFT adapter files.
use anyhow::{Context, Result, bail, ensure};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value, json};
use std::{collections::BTreeMap, fmt};

// serde_json::Value normally accepts duplicate keys. Reject them at every depth.
struct Unique(Value);
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Unique;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("JSON without duplicate keys")
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Unique, E> {
                Ok(Unique(Value::Bool(v)))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Unique, E> {
                Ok(Unique(Value::from(v)))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Unique, E> {
                Ok(Unique(Value::from(v)))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Unique, E> {
                Ok(Unique(Value::Number(
                    Number::from_f64(v).ok_or_else(|| E::custom("non-finite number"))?,
                )))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Unique, E> {
                Ok(Unique(Value::String(v.into())))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Unique, E> {
                Ok(Unique(Value::String(v)))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
                let mut v = Vec::new();
                while let Some(x) = a.next_element::<Unique>()? {
                    v.push(x.0);
                }
                Ok(Unique(Value::Array(v)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
                let mut m = Map::new();
                while let Some((k, v)) = a.next_entry::<String, Unique>()? {
                    if m.insert(k, v.0).is_some() {
                        return Err(serde::de::Error::custom("duplicate key"));
                    }
                }
                Ok(Unique(Value::Object(m)))
            }
        }
        d.deserialize_any(V)
    }
}
fn parse(bytes: &[u8]) -> Result<Value> {
    Ok(serde_json::from_slice::<Unique>(bytes)?.0)
}

pub(super) const MAX_CONFIG_BYTES: usize = 16 * 1024;
pub(super) const MAX_WEIGHTS_BYTES: usize = 8 * 1024 * 1024;

pub(super) struct TensorView<'a> {
    pub(super) shape: [usize; 2],
    pub(super) data: &'a [u8],
}

pub(super) struct ValidatedAdapter<'a> {
    pub(super) tensors: BTreeMap<String, TensorView<'a>>,
}

pub(super) fn validate(config: &[u8], weights: &[u8]) -> Result<()> {
    parse_validated(config, weights)?;
    Ok(())
}

pub(super) fn parse_validated<'a>(
    config: &[u8],
    weights: &'a [u8],
) -> Result<ValidatedAdapter<'a>> {
    ensure!(
        !config.is_empty() && config.len() <= MAX_CONFIG_BYTES,
        "invalid adapter config size"
    );
    ensure!(
        weights.len() >= 8 && weights.len() <= MAX_WEIGHTS_BYTES,
        "invalid adapter size"
    );
    let mut actual = parse(config)
        .context("invalid adapter config JSON")?
        .as_object()
        .cloned()
        .context("adapter config must be object")?;
    let base = actual
        .remove("base_model_name_or_path")
        .context("missing base model path")?;
    ensure!(
        base.as_str() == Some("HuggingFaceTB/SmolLM2-1.7B-Instruct"),
        "unexpected adapter parent identifier"
    );
    let targets = actual.remove("target_modules").context("missing targets")?;
    ensure!(
        targets == json!(["q_proj", "v_proj"]) || targets == json!(["v_proj", "q_proj"]),
        "invalid targets"
    );
    let expected = json!({
        "peft_type":"LORA", "task_type":"CAUSAL_LM", "r":4, "lora_alpha":8,
        "lora_dropout":0.0, "bias":"none", "alpha_pattern":{}, "auto_mapping":null,
        "corda_config":null, "eva_config":null, "exclude_modules":null,
        "fan_in_fan_out":false, "inference_mode":true, "init_lora_weights":true,
        "layer_replication":null, "layers_pattern":null, "layers_to_transform":null,
        "loftq_config":{}, "lora_bias":false, "megatron_config":null,
        "megatron_core":"megatron.core", "modules_to_save":null, "qalora_group_size":16,
        "rank_pattern":{}, "revision":null, "trainable_token_indices":null,
        "use_dora":false, "use_qalora":false, "use_rslora":false
    });
    ensure!(
        Value::Object(actual) == expected,
        "adapter config differs from approved PEFT configuration"
    );

    let header_len = u64::from_le_bytes(weights[..8].try_into().unwrap());
    ensure!(
        header_len > 0 && header_len <= 128 * 1024,
        "invalid safetensors header size"
    );
    let end = 8usize
        .checked_add(header_len as usize)
        .context("header overflow")?;
    ensure!(
        end <= weights.len() && weights.get(8) == Some(&b'{'),
        "invalid safetensors header"
    );
    let header = parse(&weights[8..end]).context("invalid safetensors header")?;
    let mut entries = header
        .as_object()
        .cloned()
        .context("header must be object")?;
    ensure!(
        entries.remove("__metadata__") == Some(json!({"format":"pt"})),
        "invalid metadata"
    );
    let mut expected_names = BTreeMap::new();
    for layer in 0..24 {
        for target in ["q_proj", "v_proj"] {
            for (matrix, shape) in [("A", [4, 2048]), ("B", [2048, 4])] {
                expected_names.insert(format!("base_model.model.model.layers.{layer}.self_attn.{target}.lora_{matrix}.weight"), (shape, matrix == "B"));
            }
        }
    }
    ensure!(
        entries.len() == expected_names.len(),
        "incorrect tensor count"
    );
    let mut ranges = Vec::new();
    let mut tensors = BTreeMap::new();
    let mut nonzero_b = false;
    for (name, value) in entries {
        let (shape, is_b) = expected_names
            .remove(&name)
            .context("unexpected tensor name")?;
        let obj = value.as_object().context("tensor entry must be object")?;
        ensure!(
            obj.len() == 3
                && obj.get("dtype") == Some(&json!("F32"))
                && obj.get("shape") == Some(&json!(shape)),
            "invalid tensor schema"
        );
        let offsets = obj
            .get("data_offsets")
            .and_then(Value::as_array)
            .context("missing offsets")?;
        ensure!(offsets.len() == 2, "invalid offsets");
        let start = offsets[0].as_u64().context("invalid start")?;
        let stop = offsets[1].as_u64().context("invalid stop")?;
        ensure!(
            stop.checked_sub(start) == Some(4 * 2048 * 4) && stop <= (weights.len() - end) as u64,
            "invalid tensor range"
        );
        let data = &weights[end + start as usize..end + stop as usize];
        for chunk in data.chunks_exact(4) {
            let value = f32::from_le_bytes(chunk.try_into().unwrap());
            ensure!(value.is_finite(), "non-finite adapter weight");
            nonzero_b |= is_b && value != 0.0;
        }
        tensors.insert(name, TensorView { shape, data });
        ranges.push((start, stop));
    }
    ensure!(
        expected_names.is_empty() && nonzero_b,
        "missing or zero adapter update"
    );
    ranges.sort_unstable();
    let mut cursor = 0;
    for (start, stop) in ranges {
        if start != cursor {
            bail!("overlapping or non-contiguous tensors");
        }
        cursor = stop;
    }
    ensure!(
        cursor == (weights.len() - end) as u64,
        "trailing tensor bytes"
    );
    Ok(ValidatedAdapter { tensors })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub(crate) fn fixture() -> (Vec<u8>, Vec<u8>) {
        let config = json!({
            "base_model_name_or_path":"HuggingFaceTB/SmolLM2-1.7B-Instruct", "target_modules":["q_proj", "v_proj"],
            "peft_type":"LORA", "task_type":"CAUSAL_LM", "r":4, "lora_alpha":8,
            "lora_dropout":0.0, "bias":"none", "alpha_pattern":{}, "auto_mapping":null,
            "corda_config":null, "eva_config":null, "exclude_modules":null,
            "fan_in_fan_out":false, "inference_mode":true, "init_lora_weights":true,
            "layer_replication":null, "layers_pattern":null, "layers_to_transform":null,
            "loftq_config":{}, "lora_bias":false, "megatron_config":null,
            "megatron_core":"megatron.core", "modules_to_save":null, "qalora_group_size":16,
            "rank_pattern":{}, "revision":null, "trainable_token_indices":null,
            "use_dora":false, "use_qalora":false, "use_rslora":false
        });
        let mut header = Map::new();
        header.insert("__metadata__".into(), json!({"format":"pt"}));
        let mut offset = 0;
        for layer in 0..24 {
            for target in ["q_proj", "v_proj"] {
                for (matrix, shape) in [("A", [4, 2048]), ("B", [2048, 4])] {
                    header.insert(format!("base_model.model.model.layers.{layer}.self_attn.{target}.lora_{matrix}.weight"), json!({"dtype":"F32", "shape":shape, "data_offsets":[offset, offset + 32768]}));
                    offset += 32768;
                }
            }
        }
        let header = serde_json::to_vec(&header).unwrap();
        let mut weights = (header.len() as u64).to_le_bytes().to_vec();
        weights.extend_from_slice(&header);
        weights.resize(weights.len() + offset, 0);
        // First B begins after the first A.
        let b_offset = 8 + header.len() + 32768;
        weights[b_offset..b_offset + 4].copy_from_slice(&1f32.to_le_bytes());
        (serde_json::to_vec(&config).unwrap(), weights)
    }
    #[test]
    fn verifies_and_rejects_corruption() {
        let (config, weights) = fixture();
        validate(&config, &weights).unwrap();
        let mut trailing = weights.clone();
        trailing.push(0);
        assert!(validate(&config, &trailing).is_err());
        let mut nan = weights.clone();
        let end = nan.len();
        nan[end - 4..].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(validate(&config, &nan).is_err());
        let mut changed: Value = serde_json::from_slice(&config).unwrap();
        changed["use_dora"] = true.into();
        assert!(validate(&serde_json::to_vec(&changed).unwrap(), &weights).is_err());
        assert!(parse(br#"{"x":1,"x":2}"#).is_err());
    }
}
