//! The Phase 4 candidate manifest and its signature envelope.
//!
//! The manifest is data only. The caller derives it from verified evidence, computes its
//! canonical JSON bytes, binds them with an `ArtifactRef`, and signs that reference with the
//! project key. It holds references and digests, never prompts, labels, or row outcomes.

use ed25519_dalek::Signer;
use serde::{Deserialize, Serialize};

use crate::{ArtifactRef, ProtocolError, PublicKey, Sha256, SigningKey, artifact, prefix, verify};

const VERSION: u16 = 1;
const DOMAIN: &[u8] = b"hydra/candidate";

/// One GGUF file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelFile {
    pub sha256: Sha256,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateParent {
    pub model: String,
    pub revision: String,
    pub manifest_sha256: Sha256,
    /// The matched conversion of the untouched parent.
    pub gguf: ModelFile,
}

/// The accepted training run and conversion for one seed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateSeed {
    pub seed: u64,
    pub task: u64,
    pub input: ArtifactRef,
    pub recipe: ArtifactRef,
    pub runner_bundle_sha256: Sha256,
    pub worker: PublicKey,
    pub accepted_attempt: u64,
    pub attempts_used: u64,
    /// The JSON bytes of the accepted signed result.
    pub result: ArtifactRef,
    pub output: ArtifactRef,
    pub adapter_config: ArtifactRef,
    pub adapter: ArtifactRef,
    pub merge_record_sha256: Sha256,
    pub conversion_record_sha256: Sha256,
    pub gguf: ModelFile,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct License {
    pub subject: String,
    pub license: String,
    pub basis: String,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub version: u16,
    pub dataset: ArtifactRef,
    pub tokenizer_sha256: Sha256,
    pub parent: CandidateParent,
    /// In seed order.
    pub seeds: Vec<CandidateSeed>,
    pub selected_seed: u64,
    pub development_run: ArtifactRef,
    pub selection: ArtifactRef,
    pub protocol: ArtifactRef,
    pub test_run: ArtifactRef,
    pub report: ArtifactRef,
    pub licenses: Vec<License>,
    /// Sorted shortfalls of the evidence. Signing the body acknowledges each one.
    pub gaps: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedCandidate {
    pub version: u16,
    pub body: ArtifactRef,
    pub signer: PublicKey,
    pub signature: String,
}

impl SignedCandidate {
    /// `body` is the digest and length of the manifest's canonical JSON bytes.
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

    #[test]
    fn signs_one_project_and_body_in_its_own_domain() {
        let key = SigningKey::from_bytes(&[19; 32]);
        let other = SigningKey::from_bytes(&[20; 32]);
        let body = ArtifactRef {
            digest: Digest([7; 32]),
            size: 5,
        };
        let mut signed = SignedCandidate::sign(body, &key);
        signed.verify((&key).into()).unwrap();
        assert!(matches!(
            signed.verify((&other).into()),
            Err(ProtocolError::WrongProject)
        ));
        let dataset = crate::dataset::SignedDataset::sign(body, &key);
        let forged = SignedCandidate {
            signature: dataset.signature,
            ..signed.clone()
        };
        assert!(matches!(
            forged.verify((&key).into()),
            Err(ProtocolError::InvalidSignature)
        ));
        signed.body.size += 1;
        assert!(matches!(
            signed.verify((&key).into()),
            Err(ProtocolError::InvalidSignature)
        ));
        signed.version = 2;
        assert!(matches!(
            signed.verify((&key).into()),
            Err(ProtocolError::UnsupportedVersion)
        ));
    }
}
