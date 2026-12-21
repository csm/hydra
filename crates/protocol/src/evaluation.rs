//! The fixed, signed Phase 4 evaluation protocol.
//!
//! The protocol is data only. The caller computes the canonical JSON bytes, binds them with an
//! `ArtifactRef`, and signs that reference with the project key.

use ed25519_dalek::Signer;
use serde::{Deserialize, Serialize};

use crate::{
    ArtifactRef, ProtocolError, PublicKey, SigningKey, artifact,
    inference::{
        EVALUATION_MAX_PROMPT_TOKENS, LLAMA_CPP_RELEASE, LLAMA_CPP_REVISION, MAX_GENERATED_TOKENS,
    },
    prefix, verify,
};

const VERSION: u16 = 1;
const DOMAIN: &[u8] = b"hydra/evaluation-protocol";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub seeds: Vec<u32>,
    pub development_rows: u32,
    pub test_rows: u32,
    pub reference_rows: u32,
    pub rule: String,
    pub test_after_selection_locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rendering {
    pub render_id: String,
    pub stop_word: String,
    pub add_special: bool,
    pub parse_special: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenLimits {
    pub context_tokens: u32,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Generation {
    pub runner_release: String,
    pub runner_revision: String,
    pub temperature: u32,
    pub top_k: u32,
    pub seed: u32,
    pub parallel: u32,
    pub stream: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scoring {
    pub stop_reasons: Vec<String>,
    pub require_untruncated: bool,
    pub final_marker: String,
    pub matching_votes: u32,
    pub distinct_enrolled_workers: bool,
    pub third_worker_tiebreak: bool,
    pub comparison: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reporting {
    pub denominator_rows: u32,
    pub bootstrap_resamples: u32,
    pub bootstrap_seed: u64,
    pub interval_percent: u32,
    pub min_paired_consensus_rows: u32,
    pub improvement_requires_positive_lower_bound: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluationProtocol {
    pub version: u16,
    pub dataset: ArtifactRef,
    pub selection: Selection,
    pub rendering: Rendering,
    pub limits: TokenLimits,
    pub generation: Generation,
    pub scoring: Scoring,
    pub reporting: Reporting,
}

impl EvaluationProtocol {
    /// The only supported protocol, bound to one sealed dataset.
    pub fn v1(dataset: ArtifactRef) -> Self {
        Self {
            version: VERSION,
            dataset,
            selection: Selection {
                seeds: vec![42, 43],
                development_rows: 64,
                test_rows: 96,
                reference_rows: 12,
                rule: "highest-development-exact-match-ties-to-lower-seed".into(),
                test_after_selection_locked: true,
            },
            rendering: Rendering {
                render_id: "hydra-phase2-chatml-v1".into(),
                stop_word: "<|im_end|>".into(),
                add_special: false,
                parse_special: true,
            },
            limits: TokenLimits {
                context_tokens: 512,
                prompt_tokens: EVALUATION_MAX_PROMPT_TOKENS,
                completion_tokens: MAX_GENERATED_TOKENS,
            },
            generation: Generation {
                runner_release: LLAMA_CPP_RELEASE.into(),
                runner_revision: LLAMA_CPP_REVISION.into(),
                temperature: 0,
                top_k: 1,
                seed: 42,
                parallel: 1,
                stream: false,
            },
            scoring: Scoring {
                stop_reasons: vec!["eos".into(), "word".into()],
                require_untruncated: true,
                final_marker: "FINAL:".into(),
                matching_votes: 2,
                distinct_enrolled_workers: true,
                third_worker_tiebreak: true,
                comparison: "exact-equality-with-canonical-integer-label".into(),
            },
            reporting: Reporting {
                denominator_rows: 96,
                bootstrap_resamples: 10_000,
                bootstrap_seed: 42,
                interval_percent: 95,
                min_paired_consensus_rows: 90,
                improvement_requires_positive_lower_bound: true,
            },
        }
    }

    /// Accept only the fixed v1 protocol for this dataset.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.version != VERSION {
            return Err(ProtocolError::UnsupportedVersion);
        }
        if *self != Self::v1(self.dataset) {
            return Err(ProtocolError::InvalidEvaluation(
                "protocol differs from the supported v1 values",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedEvaluationProtocol {
    pub version: u16,
    pub body: ArtifactRef,
    pub signer: PublicKey,
    pub signature: String,
}

impl SignedEvaluationProtocol {
    /// `body` is the digest and length of the protocol's canonical JSON bytes.
    pub fn sign(body: ArtifactRef, key: &SigningKey) -> Self {
        Self {
            version: VERSION,
            body,
            signer: key.into(),
            signature: hex::encode(key.sign(&signing_bytes(body)).to_bytes()),
        }
    }

    /// The caller must compare `body` to the digest and length of the canonical body.
    pub fn verify(&self, trusted_project: PublicKey) -> Result<(), ProtocolError> {
        if self.version != VERSION {
            return Err(ProtocolError::UnsupportedVersion);
        }
        if self.signer != trusted_project {
            return Err(ProtocolError::WrongProject);
        }
        verify(self.signer, &self.signature, &signing_bytes(self.body))
    }
}

fn signing_bytes(body: ArtifactRef) -> Vec<u8> {
    let mut bytes = prefix(DOMAIN, VERSION);
    artifact(&mut bytes, body);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Digest;

    fn body(n: u8) -> ArtifactRef {
        ArtifactRef {
            digest: Digest([n; 32]),
            size: 5,
        }
    }

    #[test]
    fn signs_and_verifies_one_project_and_body() {
        let key = SigningKey::from_bytes(&[19; 32]);
        let other = SigningKey::from_bytes(&[20; 32]);
        let mut signed = SignedEvaluationProtocol::sign(body(7), &key);
        signed.verify((&key).into()).unwrap();
        assert!(matches!(
            signed.verify((&other).into()),
            Err(ProtocolError::WrongProject)
        ));
        signed.body.size += 1;
        assert!(matches!(
            signed.verify((&key).into()),
            Err(ProtocolError::InvalidSignature)
        ));
        signed.body.size -= 1;
        signed.version = 2;
        assert!(matches!(
            signed.verify((&key).into()),
            Err(ProtocolError::UnsupportedVersion)
        ));
    }

    #[test]
    fn dataset_signature_does_not_verify_as_protocol() {
        let key = SigningKey::from_bytes(&[19; 32]);
        let dataset = crate::dataset::SignedDataset::sign(body(7), &key);
        let forged = SignedEvaluationProtocol {
            version: 1,
            body: dataset.body,
            signer: dataset.signer,
            signature: dataset.signature,
        };
        assert!(forged.verify((&key).into()).is_err());
    }

    #[test]
    fn validates_only_the_fixed_v1_values() {
        let mut protocol = EvaluationProtocol::v1(body(1));
        protocol.validate().unwrap();
        protocol.reporting.bootstrap_resamples = 1;
        assert!(protocol.validate().is_err());
        let mut protocol = EvaluationProtocol::v1(body(1));
        protocol.version = 2;
        assert!(matches!(
            protocol.validate(),
            Err(ProtocolError::UnsupportedVersion)
        ));
        let mut protocol = EvaluationProtocol::v1(body(1));
        protocol.selection.seeds.push(44);
        assert!(protocol.validate().is_err());
    }
}
