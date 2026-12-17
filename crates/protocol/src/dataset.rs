//! Signature envelope for a canonical dataset manifest body.

use ed25519_dalek::Signer;
use serde::{Deserialize, Serialize};

use crate::{ArtifactRef, ProtocolError, PublicKey, SigningKey, artifact, prefix, verify};

const VERSION: u16 = 1;
pub const MAX_SHARD_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedDataset {
    pub version: u16,
    pub body: ArtifactRef,
    pub signer: PublicKey,
    pub signature: String,
}

impl SignedDataset {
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
    let mut bytes = prefix(b"hydra/dataset", VERSION);
    artifact(&mut bytes, body);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Digest;

    #[test]
    fn pins_project_and_manifest_body() {
        let key = SigningKey::from_bytes(&[19; 32]);
        let other = SigningKey::from_bytes(&[20; 32]);
        let mut signed = SignedDataset::sign(
            ArtifactRef {
                digest: Digest([7; 32]),
                size: 5,
            },
            &key,
        );
        signed.verify((&key).into()).unwrap();
        assert!(signed.verify((&other).into()).is_err());
        signed.body.size += 1;
        assert!(signed.verify((&key).into()).is_err());
    }
}
