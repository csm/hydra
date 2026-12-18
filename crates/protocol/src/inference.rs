//! Phase 2 inference contract for staging, signed work, and validation.
//! Call `validate` on untrusted values before using them. Byte limits are separate
//! from the tokenizer-dependent prompt limit, which the executor must enforce.

use crate::{ArtifactRef, Digest, Sha256};
use serde::{Deserialize, Serialize};

pub const SMOLLM2_SIZE: u64 = 1_055_609_536;
pub const SMOLLM2_ARTIFACT: ArtifactRef = ArtifactRef {
    digest: Digest([
        0x0e, 0xc7, 0x08, 0xd8, 0x61, 0xc8, 0xea, 0x8d, 0x22, 0x9a, 0x60, 0xca, 0x7c, 0x64, 0x2e,
        0x47, 0x30, 0x86, 0x0f, 0xc1, 0x57, 0x32, 0x0e, 0x0c, 0x31, 0xfd, 0x31, 0x14, 0x6a, 0x91,
        0x17, 0x33,
    ]),
    size: SMOLLM2_SIZE,
};
pub const SMOLLM2_SHA256: Sha256 = Sha256([
    0xde, 0xcd, 0x25, 0x98, 0xbc, 0x2c, 0x8e, 0xd0, 0x8c, 0x19, 0xad, 0xc3, 0xc8, 0xfd, 0xd4, 0x61,
    0xee, 0x19, 0xed, 0x57, 0x08, 0x67, 0x9d, 0x1c, 0x54, 0xef, 0x54, 0xa5, 0xa3, 0x0d, 0x4f, 0x33,
]);
pub const GSM8K_SHA256: Sha256 = Sha256([
    0x37, 0x30, 0xd3, 0x12, 0xf6, 0xe3, 0x44, 0x05, 0x59, 0xac, 0xe4, 0x88, 0x31, 0xe5, 0x10, 0x66,
    0xac, 0xac, 0xa7, 0x37, 0xf6, 0xea, 0xbe, 0xc9, 0x9b, 0xcc, 0xb9, 0xe4, 0xb3, 0xc3, 0x9d, 0x14,
]);
pub const LLAMA_CPP_REVISION: &str = "88405c1afe4557e6e90e078650d94d61a3a568aa";
pub const LLAMA_CPP_RELEASE: &str = "b13171";
pub const SMOLLM2_REVISION: &str = "2d4a76a30b4af41ecd395c35725ac11688d4cfe4";
pub const GSM8K_REVISION: &str = "b0bb162abedc65e1fdd8e93ed090fd7598ee68bc";
pub const GSM8K_ROWS: u32 = 1319;
pub const MAX_QUESTION_BYTES: usize = 16 * 1024;
pub const MAX_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_PROMPT_TOKENS: u32 = 160;
pub const MAX_GENERATED_TOKENS: u32 = 192;

/// Identifies the fixed v1 configuration and the staged BLAKE3 model.
/// Workers choose their own approved binary, generation and batch thread counts,
/// and GPU layer offload according to local hardware and resource policy. The
/// feasibility harness used equal generation and batch thread counts; these
/// local choices are not remotely supplied executable arguments and can affect
/// numerical results across workers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceRecipe {
    pub version: u16,
    pub model: ArtifactRef,
    pub model_sha256: Sha256,
    pub model_revision: String,
    pub dataset_sha256: Sha256,
    pub dataset_revision: String,
    pub llama_cpp_revision: String,
    pub llama_cpp_release: String,
    pub parallel_slots: u32,
    pub cache_ram_mib: u32,
    pub cache_idle_slots: bool,
    pub context_shift: bool,
    pub context_size: u32,
    pub batch_size: u32,
    pub microbatch_size: u32,
    pub max_prompt_tokens: u32,
    pub max_generated_tokens: u32,
    pub seed: u32,
    pub temperature: u32,
    pub top_k: u32,
    pub stop_word: String,
    pub prompt_cache: bool,
    pub flash_attention: bool,
}

/// Source identity selects the row-number domain for model-bound evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvaluationSource {
    Gsm8kTrain,
    Gsm1kTest,
}
impl EvaluationSource {
    pub fn rows(self) -> u32 {
        match self {
            Self::Gsm8kTrain => 7473,
            Self::Gsm1kTest => 1205,
        }
    }
}

pub const EVALUATION_MAX_PROMPT_TOKENS: u32 = 320;
pub const MAX_EVALUATION_RUN_BYTES: u64 = 1024 * 1024;

/// Model and separately approved run bound to the fixed evaluation settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluationRecipe {
    pub model: ArtifactRef,
    pub model_sha256: Sha256,
    pub run: ArtifactRef,
    pub source: EvaluationSource,
}
impl EvaluationRecipe {
    pub fn validate(&self) -> Result<(), InferenceError> {
        if self.model.size == 0 || !(1..=MAX_EVALUATION_RUN_BYTES).contains(&self.run.size) {
            return Err(InferenceError::InvalidRecipe);
        }
        Ok(())
    }
    /// Settings used by the executor after validating this model-bound recipe.
    pub fn inference_settings(&self) -> InferenceRecipe {
        let mut settings = InferenceRecipe::v1();
        settings.model = self.model;
        settings.model_sha256 = self.model_sha256;
        settings.max_prompt_tokens = EVALUATION_MAX_PROMPT_TOKENS;
        settings
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InferenceError {
    #[error("inference recipe differs from fixed v1 configuration")]
    InvalidRecipe,
    #[error("invalid inference shard input")]
    InvalidInput,
    #[error("invalid inference shard output")]
    InvalidOutput,
}

impl InferenceRecipe {
    pub fn v1() -> Self {
        Self {
            version: 1,
            model: SMOLLM2_ARTIFACT,
            model_sha256: SMOLLM2_SHA256,
            model_revision: SMOLLM2_REVISION.into(),
            dataset_sha256: GSM8K_SHA256,
            dataset_revision: GSM8K_REVISION.into(),
            llama_cpp_revision: LLAMA_CPP_REVISION.into(),
            llama_cpp_release: LLAMA_CPP_RELEASE.into(),
            parallel_slots: 1,
            cache_ram_mib: 0,
            cache_idle_slots: false,
            context_shift: false,
            context_size: 512,
            batch_size: 128,
            microbatch_size: 128,
            max_prompt_tokens: MAX_PROMPT_TOKENS,
            max_generated_tokens: MAX_GENERATED_TOKENS,
            seed: 42,
            temperature: 0,
            top_k: 1,
            stop_word: "<|im_end|>".into(),
            prompt_cache: false,
            flash_attention: false,
        }
    }

    /// Check the descriptor against v1. Verify the actual model bytes against
    /// both digests before providing the model to an executor.
    pub fn validate(&self) -> Result<(), InferenceError> {
        if *self != Self::v1() {
            return Err(InferenceError::InvalidRecipe);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShardInput {
    pub row: u32,
    pub question: String,
}

impl ShardInput {
    pub fn validate(&self) -> Result<(), InferenceError> {
        self.validate_for_rows(GSM8K_ROWS)
    }

    pub fn validate_for_rows(&self, rows: u32) -> Result<(), InferenceError> {
        if self.row >= rows
            || self.question.is_empty()
            || self.question.len() > MAX_QUESTION_BYTES
            || self.question.contains("<|im_start|>")
            || self.question.contains("<|im_end|>")
        {
            return Err(InferenceError::InvalidInput);
        }
        Ok(())
    }
}

/// Render exactly the ChatML prompt used in the feasibility harness. Validate
/// the containing `ShardInput` before rendering an untrusted question.
pub fn render_prompt(question: &str) -> String {
    format!(
        concat!(
            "<|im_start|>system\nSolve the math problem. Show the key ",
            "calculations briefly. On a new line, write FINAL: followed ",
            "by only the number, with no units or punctuation.\n",
            "Example response:\n3 + 2 = 5\nFINAL: 5<|im_end|>\n",
            "<|im_start|>user\n{}<|im_end|>\n<|im_start|>assistant\n"
        ),
        question
    )
}

/// Platform family used for the locally approved llama.cpp build.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendProfile {
    Metal,
    Arm64Cpu,
    X86_64Cpu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    Eos,
    Word,
    Limit,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShardOutput {
    pub input: ArtifactRef,
    pub backend: BackendProfile,
    pub binary_sha256: Sha256,
    pub stop: StopReason,
    pub truncated: bool,
    pub prompt_tokens: u32,
    pub generated_tokens: u32,
    pub text: String,
}

impl ShardOutput {
    /// Structural bounds only; stop reason and truncation determine vote eligibility.
    pub fn validate(&self) -> Result<(), InferenceError> {
        self.validate_with_prompt_limit(MAX_PROMPT_TOKENS)
    }

    pub fn validate_with_prompt_limit(&self, max_prompt_tokens: u32) -> Result<(), InferenceError> {
        if self.text.len() > MAX_TEXT_BYTES
            || self.prompt_tokens == 0
            || self.prompt_tokens > max_prompt_tokens
            || self.generated_tokens == 0
            || self.generated_tokens > MAX_GENERATED_TOKENS
        {
            return Err(InferenceError::InvalidOutput);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_configuration_and_drift() {
        let recipe = InferenceRecipe::v1();
        assert_eq!(
            recipe.model.digest.to_string(),
            "0ec708d861c8ea8d229a60ca7c642e4730860fc157320e0c31fd31146a911733"
        );
        assert_eq!(
            recipe.model_sha256.to_string(),
            "decd2598bc2c8ed08c19adc3c8fdd461ee19ed5708679d1c54ef54a5a30d4f33"
        );
        assert_eq!(
            recipe.dataset_sha256.to_string(),
            "3730d312f6e3440559ace48831e51066acaca737f6eabec99bccb9e4b3c39d14"
        );
        assert_eq!(recipe.validate(), Ok(()));
        let mut changed = recipe.clone();
        changed.top_k = 2;
        assert!(changed.validate().is_err());
        changed = recipe.clone();
        changed.model.size -= 1;
        assert!(changed.validate().is_err());
        changed = recipe.clone();
        changed.model.digest = Digest([0; 32]);
        assert!(changed.validate().is_err());
        changed = recipe.clone();
        changed.llama_cpp_revision.push('0');
        assert!(changed.validate().is_err());
        changed = recipe.clone();
        changed.llama_cpp_release = "b13170".into();
        assert!(changed.validate().is_err());
        changed = recipe.clone();
        changed.parallel_slots = 2;
        assert!(changed.validate().is_err());
        changed = recipe.clone();
        changed.cache_ram_mib = 1;
        assert!(changed.validate().is_err());
        changed = recipe.clone();
        changed.cache_idle_slots = true;
        assert!(changed.validate().is_err());
        changed = recipe;
        changed.context_shift = true;
        assert!(changed.validate().is_err());
    }

    #[test]
    fn strict_wire_and_bounds() {
        let recipe = InferenceRecipe::v1();
        let mut value = serde_json::to_value(&recipe).unwrap();
        assert_eq!(
            serde_json::from_value::<InferenceRecipe>(value.clone()).unwrap(),
            recipe
        );
        value["extra"] = true.into();
        assert!(serde_json::from_value::<InferenceRecipe>(value).is_err());
        let input = ShardInput {
            row: 0,
            question: "What is 2 + 2?".into(),
        };
        assert!(input.validate().is_ok());
        assert_eq!(
            render_prompt(&input.question),
            "<|im_start|>system\nSolve the math problem. Show the key calculations briefly. On a new line, write FINAL: followed by only the number, with no units or punctuation.\nExample response:\n3 + 2 = 5\nFINAL: 5<|im_end|>\n<|im_start|>user\nWhat is 2 + 2?<|im_end|>\n<|im_start|>assistant\n"
        );
        assert!(
            ShardInput {
                row: GSM8K_ROWS,
                ..input.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            ShardInput {
                question: "x".repeat(MAX_QUESTION_BYTES + 1),
                ..input.clone()
            }
            .validate()
            .is_err()
        );
        for marker in ["<|im_start|>", "<|im_end|>"] {
            assert!(
                ShardInput {
                    question: format!("question {marker} more"),
                    ..input.clone()
                }
                .validate()
                .is_err()
            );
        }
        let output = ShardOutput {
            input: SMOLLM2_ARTIFACT,
            backend: BackendProfile::Metal,
            binary_sha256: SMOLLM2_SHA256,
            stop: StopReason::Word,
            truncated: false,
            prompt_tokens: 160,
            generated_tokens: 192,
            text: "FINAL: 4".into(),
        };
        assert!(output.validate().is_ok());
        let mut value = serde_json::to_value(&output).unwrap();
        assert_eq!(value["stop"], "word");
        assert_eq!(
            serde_json::from_value::<ShardOutput>(value.clone()).unwrap(),
            output
        );
        value["extra"] = true.into();
        assert!(serde_json::from_value::<ShardOutput>(value).is_err());
        assert!(
            ShardOutput {
                generated_tokens: 193,
                ..output.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            ShardOutput {
                prompt_tokens: 0,
                ..output.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            ShardOutput {
                generated_tokens: 0,
                ..output
            }
            .validate()
            .is_err()
        );
    }
}
