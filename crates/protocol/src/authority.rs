//! Project-signed coordinator authority records.
//!
//! Canonical v1 bytes are `hydra/authority`, NUL, version as big-endian u16,
//! then the project key, generation and epoch as big-endian u64, active key,
//! and a one-byte standby discriminator (0 absent, 1 present), followed by
//! the standby key when present. Keys are raw 32-byte Ed25519 public keys.

use crate::{ProtocolError, PublicKey, SigningKey, prefix, u64_bytes, verify};
use ed25519_dalek::{Signer, VerifyingKey};
use serde::{Deserialize, Serialize};

const VERSION: u16 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Authority {
    pub project: PublicKey,
    pub generation: u64,
    pub epoch: u64,
    pub active: PublicKey,
    pub standby: Option<PublicKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedAuthority {
    pub version: u16,
    pub authority: Authority,
    pub signature: String,
}

impl Authority {
    fn validate(&self) -> Result<(), ProtocolError> {
        if self.epoch == 0 {
            return Err(ProtocolError::InvalidAuthority("epoch must be positive"));
        }
        for key in [Some(self.project), Some(self.active), self.standby]
            .into_iter()
            .flatten()
        {
            let key = VerifyingKey::from_bytes(&key.0)
                .map_err(|_| ProtocolError::InvalidAuthority("invalid public key"))?;
            if key.is_weak() {
                return Err(ProtocolError::InvalidAuthority("weak public key"));
            }
        }
        if self.active == self.project || self.standby == Some(self.project) {
            return Err(ProtocolError::InvalidAuthority(
                "project signing key must differ from coordinator keys",
            ));
        }
        if self.standby == Some(self.active) {
            return Err(ProtocolError::InvalidAuthority(
                "active and standby must differ",
            ));
        }
        Ok(())
    }

    /// Canonical v1 signing bytes, including domain and version.
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut out = prefix(b"hydra/authority", VERSION);
        out.extend_from_slice(&self.project.0);
        u64_bytes(&mut out, self.generation);
        u64_bytes(&mut out, self.epoch);
        out.extend_from_slice(&self.active.0);
        match self.standby {
            None => out.push(0),
            Some(key) => {
                out.push(1);
                out.extend_from_slice(&key.0);
            }
        }
        out
    }
}

impl SignedAuthority {
    pub fn sign(authority: Authority, key: &SigningKey) -> Result<Self, ProtocolError> {
        if authority.project != key.into() {
            return Err(ProtocolError::WrongProject);
        }
        authority.validate()?;
        let signature = hex::encode(key.sign(&authority.signing_bytes()).to_bytes());
        Ok(Self {
            version: VERSION,
            authority,
            signature,
        })
    }

    pub fn verify(&self, trusted_project: PublicKey) -> Result<(), ProtocolError> {
        if self.version != VERSION {
            return Err(ProtocolError::UnsupportedVersion);
        }
        if self.authority.project != trusted_project {
            return Err(ProtocolError::WrongProject);
        }
        self.authority.validate()?;
        verify(
            trusted_project,
            &self.signature,
            &self.authority.signing_bytes(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(n: u8) -> SigningKey {
        SigningKey::from_bytes(&[n; 32])
    }
    fn authority() -> Authority {
        Authority {
            project: (&key(1)).into(),
            generation: 2,
            epoch: 1,
            active: (&key(2)).into(),
            standby: Some((&key(3)).into()),
        }
    }
    #[test]
    fn canonical_vector() {
        let a = Authority {
            project: PublicKey([1; 32]),
            generation: 2,
            epoch: 3,
            active: PublicKey([4; 32]),
            standby: Some(PublicKey([5; 32])),
        };
        assert_eq!(
            hex::encode(a.signing_bytes()),
            concat!(
                "68796472612f617574686f72697479000001",
                "0101010101010101010101010101010101010101010101010101010101010101",
                "0000000000000002",
                "0000000000000003",
                "0404040404040404040404040404040404040404040404040404040404040404",
                "01",
                "0505050505050505050505050505050505050505050505050505050505050505"
            )
        );
        let mut single = a;
        single.standby = None;
        assert_eq!(single.signing_bytes().last(), Some(&0));
    }
    #[test]
    fn signed_authority_validates_and_binds_fields() {
        let signed = SignedAuthority::sign(authority(), &key(1)).unwrap();
        let trusted = (&key(1)).into();
        signed.verify(trusted).unwrap();
        assert!(signed.verify((&key(4)).into()).is_err());
        assert!(SignedAuthority::sign(authority(), &key(4)).is_err());
        for index in 0..6 {
            let mut changed = signed.clone();
            match index {
                0 => changed.authority.project = (&key(4)).into(),
                1 => changed.authority.generation += 1,
                2 => changed.authority.epoch += 1,
                3 => changed.authority.active = (&key(4)).into(),
                4 => changed.authority.standby = None,
                _ => changed.version += 1,
            }
            assert!(changed.verify(trusted).is_err());
        }
        let mut single = authority();
        single.standby = None;
        SignedAuthority::sign(single, &key(1))
            .unwrap()
            .verify(trusted)
            .unwrap();
        let mut json = serde_json::to_value(&signed).unwrap();
        json["authority"]["extra"] = true.into();
        assert!(serde_json::from_value::<SignedAuthority>(json).is_err());
        let mut altered = signed;
        altered.signature = altered.signature.to_uppercase();
        assert!(altered.verify(trusted).is_err());
    }
    #[test]
    fn rejects_invalid_authority() {
        let mut a = authority();
        a.epoch = 0;
        assert!(SignedAuthority::sign(a, &key(1)).is_err());
        let mut a = authority();
        a.standby = Some(a.active);
        assert!(SignedAuthority::sign(a, &key(1)).is_err());
        let mut a = authority();
        a.active = a.project;
        assert!(SignedAuthority::sign(a, &key(1)).is_err());
        let mut a = authority();
        a.standby = Some(a.project);
        assert!(SignedAuthority::sign(a, &key(1)).is_err());
        for standby in [false, true] {
            let mut a = authority();
            if standby {
                a.standby = Some(PublicKey([0; 32]));
            } else {
                a.active = PublicKey([0; 32]);
            }
            assert!(SignedAuthority::sign(a, &key(1)).is_err());
        }
    }
}
