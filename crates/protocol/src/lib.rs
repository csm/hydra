//! Transport-independent Hydra v1 signed messages.
//!
//! Signing bytes are independent of serde: ASCII `hydra/project` or
//! `hydra/result`, followed by a NUL byte, a big-endian u16 version, then
//! fields in declaration order. Integers are big-endian u64, keys and digests
//! are raw 32 bytes, and vectors begin with a big-endian u64 count. A task's
//! recipe starts with a discriminator (1 = BLAKE3, 2 = Copy, 3 = GSM8K,
//! 4 = dataset preprocessing v1, 5 = training v1, 6 = model-bound evaluation v1).
//! GSM8K adds a big-endian u16 identifying the exact fixed inference recipe
//! validated for that version. An artifact is digest then size. The
//! signer and signature are not part of the signed payload; the verification
//! key itself binds the signer. Vector order is significant.

pub mod authority;
pub mod candidate;
pub mod dataset;
pub mod evaluation;
pub mod inference;
pub mod training;
pub mod work;

pub use ed25519_dalek::SigningKey;
use ed25519_dalek::{Signature, Signer, VerifyingKey};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{collections::BTreeSet, fmt, str::FromStr};

pub const VERSION: u16 = 1;
const ELASTIC_PROJECT_VERSION: u16 = 2;

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("unsupported protocol version")]
    UnsupportedVersion,
    #[error("invalid catalog: {0}")]
    InvalidCatalog(&'static str),
    #[error("invalid training: {0}")]
    InvalidTraining(&'static str),
    #[error("invalid evaluation protocol: {0}")]
    InvalidEvaluation(&'static str),
    #[error("invalid authority: {0}")]
    InvalidAuthority(&'static str),
    #[error("project signer does not match trusted project key")]
    WrongProject,
    #[error("invalid signature or public key")]
    InvalidSignature,
    #[error("invalid hexadecimal value")]
    InvalidHex,
}

macro_rules! bytes32 {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub [u8; 32]);
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&hex::encode(self.0))
            }
        }
        impl FromStr for $name {
            type Err = ProtocolError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                let mut value = [0; 32];
                hex::decode_to_slice(s, &mut value).map_err(|_| ProtocolError::InvalidHex)?;
                Ok(Self(value))
            }
        }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&self.to_string())
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                String::deserialize(d)?
                    .parse()
                    .map_err(serde::de::Error::custom)
            }
        }
    };
}
bytes32!(PublicKey);
bytes32!(Digest);
bytes32!(Sha256);
impl From<&SigningKey> for PublicKey {
    fn from(key: &SigningKey) -> Self {
        Self(key.verifying_key().to_bytes())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactRef {
    pub digest: Digest,
    pub size: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Recipe {
    Blake3,
    /// Produce the verified input bytes unchanged.
    Copy,
    /// Execute the exact fixed inference recipe on a single GSM8K row.
    Gsm8k(Box<inference::InferenceRecipe>),
    /// Model-bound Phase 4 evaluation with fixed generation settings.
    ModelBoundEvalV1(Box<inference::EvaluationRecipe>),
    /// Canonical Phase 4 dataset preprocessing, pinned to tokenizer.json SHA-256
    /// 9ca9acddb6525a194ec8ac7a87f24fbba7232a9a15ffa1af0c1224fcd888e47c.
    DatasetPreprocessV1,
    /// Independent training using a verified TrainingBinding input.
    TrainingV1 {
        worker: PublicKey,
        seed: u64,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub id: u64,
    pub input: ArtifactRef,
    pub recipe: Recipe,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub generation: u64,
    pub workers: Vec<PublicKey>,
    pub tasks: Vec<Task>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedProject {
    pub version: u16,
    pub project: Project,
    pub signer: PublicKey,
    pub signature: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskResult {
    pub project: PublicKey,
    pub generation: u64,
    pub task: u64,
    pub attempt: u64,
    pub output: ArtifactRef,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedResult {
    pub version: u16,
    pub result: TaskResult,
    pub signer: PublicKey,
    pub signature: String,
}

fn u64_bytes(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_be_bytes());
}
fn artifact(out: &mut Vec<u8>, value: ArtifactRef) {
    out.extend_from_slice(&value.digest.0);
    u64_bytes(out, value.size);
}
fn prefix(domain: &[u8], version: u16) -> Vec<u8> {
    let mut out = domain.to_vec();
    out.push(0);
    out.extend_from_slice(&version.to_be_bytes());
    out
}
impl Project {
    fn validate(&self, version: u16) -> Result<(), ProtocolError> {
        if !self.tasks.is_empty() && self.workers.is_empty() {
            return Err(ProtocolError::InvalidCatalog(
                "tasks require authorized workers",
            ));
        }
        let mut workers = BTreeSet::new();
        for worker in &self.workers {
            let key = VerifyingKey::from_bytes(&worker.0)
                .map_err(|_| ProtocolError::InvalidCatalog("invalid worker key"))?;
            if key.is_weak() {
                return Err(ProtocolError::InvalidCatalog("weak worker key"));
            }
            if !workers.insert(worker) {
                return Err(ProtocolError::InvalidCatalog("duplicate worker key"));
            }
        }
        let mut tasks = BTreeSet::new();
        let has_inference = self.tasks.iter().any(|task| task.recipe.is_inference());
        if has_inference && self.generation == 0 {
            return Err(ProtocolError::InvalidCatalog(
                "inference generation must be positive",
            ));
        }
        if has_inference && self.tasks.iter().any(|task| !task.recipe.is_inference()) {
            return Err(ProtocolError::InvalidCatalog(
                "GSM8K catalogs require only inference tasks",
            ));
        }
        let evaluations: Vec<_> = self
            .tasks
            .iter()
            .filter_map(|task| match &task.recipe {
                Recipe::ModelBoundEvalV1(recipe) => Some(recipe.as_ref()),
                _ => None,
            })
            .collect();
        if !evaluations.is_empty()
            && (version != ELASTIC_PROJECT_VERSION
                || evaluations.len() != self.tasks.len()
                || evaluations.len() > 32
                || evaluations.iter().any(|recipe| *recipe != evaluations[0]))
        {
            return Err(ProtocolError::InvalidCatalog(
                "invalid model-bound evaluation catalog",
            ));
        }
        match version {
            VERSION if has_inference && self.workers.len() != 3 => {
                return Err(ProtocolError::InvalidCatalog(
                    "v1 GSM8K catalogs require three workers",
                ));
            }
            ELASTIC_PROJECT_VERSION if !has_inference || self.workers.len() < 3 => {
                return Err(ProtocolError::InvalidCatalog(
                    "elastic catalogs require GSM8K tasks and at least three workers",
                ));
            }
            VERSION | ELASTIC_PROJECT_VERSION => {}
            _ => return Err(ProtocolError::UnsupportedVersion),
        }
        let training_tasks: Vec<_> = self
            .tasks
            .iter()
            .filter_map(|task| match task.recipe {
                Recipe::TrainingV1 { worker, seed } => Some((worker, seed)),
                _ => None,
            })
            .collect();
        if !training_tasks.is_empty()
            && (version != VERSION
                || self.generation == 0
                || self.tasks.len() != 2
                || training_tasks.len() != 2
                || training_tasks[0].0 == training_tasks[1].0
                || !training::SEEDS
                    .iter()
                    .all(|seed| training_tasks.iter().any(|(_, s)| s == seed))
                || training_tasks
                    .iter()
                    .any(|(worker, _)| !self.workers.contains(worker)))
        {
            return Err(ProtocolError::InvalidCatalog("invalid training catalog"));
        }
        for task in &self.tasks {
            if !tasks.insert(task.id) {
                return Err(ProtocolError::InvalidCatalog("duplicate task id"));
            }
            if matches!(task.recipe, Recipe::DatasetPreprocessV1)
                && !(1..=dataset::MAX_SHARD_BYTES).contains(&task.input.size)
            {
                return Err(ProtocolError::InvalidCatalog("invalid dataset shard size"));
            }
            if matches!(task.recipe, Recipe::TrainingV1 { .. })
                && !(1..=training::MAX_INPUT_PACKAGE_BYTES).contains(&task.input.size)
            {
                return Err(ProtocolError::InvalidCatalog(
                    "invalid training binding size",
                ));
            }
            if let Recipe::ModelBoundEvalV1(recipe) = &task.recipe {
                recipe
                    .validate()
                    .map_err(|_| ProtocolError::InvalidCatalog("invalid evaluation recipe"))?;
                if task.id >= u64::from(recipe.source.rows()) {
                    return Err(ProtocolError::InvalidCatalog("unknown evaluation row"));
                }
            }
            if let Recipe::Gsm8k(recipe) = &task.recipe {
                if task.id >= u64::from(inference::GSM8K_ROWS) {
                    return Err(ProtocolError::InvalidCatalog("unknown GSM8K row"));
                }
                recipe
                    .validate()
                    .map_err(|_| ProtocolError::InvalidCatalog("invalid GSM8K inference recipe"))?;
            }
        }
        Ok(())
    }
    /// Canonical v1 signing bytes, including the domain and version.
    pub fn signing_bytes(&self) -> Vec<u8> {
        self.signing_bytes_for(VERSION)
    }

    fn signing_bytes_for(&self, version: u16) -> Vec<u8> {
        let mut out = prefix(b"hydra/project", version);
        u64_bytes(&mut out, self.generation);
        u64_bytes(&mut out, self.workers.len() as u64);
        for worker in &self.workers {
            out.extend_from_slice(&worker.0);
        }
        u64_bytes(&mut out, self.tasks.len() as u64);
        for task in &self.tasks {
            u64_bytes(&mut out, task.id);
            artifact(&mut out, task.input);
            match &task.recipe {
                Recipe::Blake3 => out.push(1),
                Recipe::Copy => out.push(2),
                Recipe::DatasetPreprocessV1 => out.push(4),
                Recipe::TrainingV1 { worker, seed } => {
                    out.push(5);
                    out.extend_from_slice(&worker.0);
                    u64_bytes(&mut out, *seed);
                }
                Recipe::ModelBoundEvalV1(recipe) => {
                    out.push(6);
                    artifact(&mut out, recipe.model);
                    out.extend_from_slice(&recipe.model_sha256.0);
                    artifact(&mut out, recipe.run);
                    out.push(match recipe.source {
                        inference::EvaluationSource::Gsm8kTrain => 1,
                        inference::EvaluationSource::Gsm1kTest => 2,
                    });
                }
                Recipe::Gsm8k(recipe) => {
                    out.push(3);
                    out.extend_from_slice(&recipe.version.to_be_bytes());
                }
            }
        }
        out
    }
}
impl Recipe {
    pub fn training_assignment(&self) -> Option<(PublicKey, u64)> {
        match self {
            Self::TrainingV1 { worker, seed } => Some((*worker, *seed)),
            _ => None,
        }
    }
    pub fn inference_model(&self) -> Option<(ArtifactRef, Sha256)> {
        match self {
            Self::Gsm8k(recipe) => Some((recipe.model, recipe.model_sha256)),
            Self::ModelBoundEvalV1(recipe) => Some((recipe.model, recipe.model_sha256)),
            _ => None,
        }
    }
    pub fn is_inference(&self) -> bool {
        matches!(self, Self::Gsm8k(_) | Self::ModelBoundEvalV1(_))
    }
}
impl TaskResult {
    /// Canonical v1 signing bytes, including the domain and version.
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut out = prefix(b"hydra/result", VERSION);
        out.extend_from_slice(&self.project.0);
        u64_bytes(&mut out, self.generation);
        u64_bytes(&mut out, self.task);
        u64_bytes(&mut out, self.attempt);
        artifact(&mut out, self.output);
        out
    }
}
fn verify(key: PublicKey, signature: &str, bytes: &[u8]) -> Result<(), ProtocolError> {
    if signature.len() != 128
        || !signature
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(ProtocolError::InvalidSignature);
    }
    let key = VerifyingKey::from_bytes(&key.0).map_err(|_| ProtocolError::InvalidSignature)?;
    let mut raw = [0; 64];
    hex::decode_to_slice(signature, &mut raw).map_err(|_| ProtocolError::InvalidSignature)?;
    key.verify_strict(bytes, &Signature::from_bytes(&raw))
        .map_err(|_| ProtocolError::InvalidSignature)
}
impl SignedProject {
    pub fn sign(project: Project, key: &SigningKey) -> Result<Self, ProtocolError> {
        Self::sign_version(project, key, VERSION)
    }

    pub fn sign_elastic(project: Project, key: &SigningKey) -> Result<Self, ProtocolError> {
        Self::sign_version(project, key, ELASTIC_PROJECT_VERSION)
    }

    fn sign_version(
        project: Project,
        key: &SigningKey,
        version: u16,
    ) -> Result<Self, ProtocolError> {
        project.validate(version)?;
        let signature = hex::encode(key.sign(&project.signing_bytes_for(version)).to_bytes());
        Ok(Self {
            version,
            project,
            signer: key.into(),
            signature,
        })
    }

    pub fn uses_elastic_replicas(&self) -> bool {
        self.version == ELASTIC_PROJECT_VERSION
    }

    /// Canonical catalog bytes for this envelope's version.
    pub fn signing_bytes(&self) -> Vec<u8> {
        self.project.signing_bytes_for(self.version)
    }

    pub fn verify(&self, trusted_project: PublicKey) -> Result<(), ProtocolError> {
        if !matches!(self.version, VERSION | ELASTIC_PROJECT_VERSION) {
            return Err(ProtocolError::UnsupportedVersion);
        }
        if self.signer != trusted_project {
            return Err(ProtocolError::WrongProject);
        }
        self.project.validate(self.version)?;
        verify(self.signer, &self.signature, &self.signing_bytes())
    }
}
impl SignedResult {
    pub fn sign(result: TaskResult, key: &SigningKey) -> Self {
        let signature = hex::encode(key.sign(&result.signing_bytes()).to_bytes());
        Self {
            version: VERSION,
            result,
            signer: key.into(),
            signature,
        }
    }
    pub fn verify(&self) -> Result<(), ProtocolError> {
        if self.version != VERSION {
            return Err(ProtocolError::UnsupportedVersion);
        }
        verify(self.signer, &self.signature, &self.result.signing_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(n: u8) -> SigningKey {
        SigningKey::from_bytes(&[n; 32])
    }
    fn project() -> Project {
        Project {
            generation: 1,
            workers: vec![PublicKey::from(&key(2))],
            tasks: vec![Task {
                id: 3,
                input: ArtifactRef {
                    digest: Digest([4; 32]),
                    size: 5,
                },
                recipe: Recipe::Blake3,
            }],
        }
    }
    #[test]
    fn canonical_vector() {
        let p = Project {
            generation: 1,
            workers: vec![],
            tasks: vec![],
        };
        assert_eq!(
            hex::encode(p.signing_bytes()),
            "68796472612f70726f6a656374000001000000000000000100000000000000000000000000000000"
        );
    }
    #[test]
    fn populated_canonical_vector() {
        let p = Project {
            generation: 1,
            workers: vec![PublicKey([2; 32])],
            tasks: vec![Task {
                id: 3,
                input: ArtifactRef {
                    digest: Digest([4; 32]),
                    size: 5,
                },
                recipe: Recipe::Blake3,
            }],
        };
        assert_eq!(
            hex::encode(p.signing_bytes()),
            concat!(
                "68796472612f70726f6a656374000001",
                "0000000000000001",
                "0000000000000001",
                "0202020202020202020202020202020202020202020202020202020202020202",
                "0000000000000001",
                "0000000000000003",
                "0404040404040404040404040404040404040404040404040404040404040404",
                "0000000000000005",
                "01"
            )
        );
    }
    #[test]
    fn copy_recipe_has_distinct_canonical_discriminator() {
        let signer = key(1);
        let blake = project();
        let mut copy = blake.clone();
        copy.tasks[0].recipe = Recipe::Copy;
        let mut expected = blake.signing_bytes();
        assert_eq!(expected.pop(), Some(1));
        expected.push(2);
        assert_eq!(copy.signing_bytes(), expected);
        let signed = SignedProject::sign(copy, &signer).unwrap();
        assert_eq!(signed.version, 1);
        signed.verify((&signer).into()).unwrap();
        let mut tampered = signed;
        tampered.project.tasks[0].recipe = Recipe::Blake3;
        assert!(tampered.verify((&signer).into()).is_err());
    }

    #[test]
    fn inference_catalog_binds_pinned_configuration_and_replica_order() {
        let signer = key(1);
        let pin = (&signer).into();
        let mut project = project();
        project
            .workers
            .extend([3, 4].map(|id| PublicKey::from(&key(id))));
        project.tasks[0].recipe = Recipe::Gsm8k(Box::new(inference::InferenceRecipe::v1()));
        let mut next = project.tasks[0].clone();
        next.id += 1;
        project.tasks.push(next);
        assert!(project.signing_bytes().ends_with(&[3, 0, 1]));

        let signed = SignedProject::sign(project, &signer).unwrap();
        signed.verify(pin).unwrap();
        let mut tampered = signed.clone();
        tampered.project.workers.swap(0, 1);
        assert!(tampered.verify(pin).is_err());
        let mut tampered = signed.clone();
        tampered.project.tasks.swap(0, 1);
        assert!(tampered.verify(pin).is_err());
        let mut tampered = signed.clone();
        let Recipe::Gsm8k(recipe) = &mut tampered.project.tasks[0].recipe else {
            panic!("expected inference recipe");
        };
        recipe.seed += 1;
        assert!(tampered.verify(pin).is_err());
        let mut mixed = signed.project;
        mixed.tasks[0].recipe = Recipe::Blake3;
        assert!(SignedProject::sign(mixed, &signer).is_err());
    }

    #[test]
    fn elastic_catalog_has_versioned_signing_and_admission() {
        let signer = key(1);
        let pin = (&signer).into();
        let mut catalog = project();
        catalog
            .workers
            .extend([3, 4].map(|id| PublicKey::from(&key(id))));
        assert!(SignedProject::sign_elastic(catalog.clone(), &signer).is_err());
        catalog.tasks[0].recipe = Recipe::Gsm8k(Box::new(inference::InferenceRecipe::v1()));
        let v1 = SignedProject::sign(catalog.clone(), &signer).unwrap();
        let mut v2 = SignedProject::sign_elastic(catalog.clone(), &signer).unwrap();
        assert_ne!(v1.signing_bytes(), v2.signing_bytes());
        v2.verify(pin).unwrap();
        v2.version = v1.version;
        assert!(v2.verify(pin).is_err());

        catalog.workers.push(PublicKey::from(&key(5)));
        assert!(SignedProject::sign(catalog.clone(), &signer).is_err());
        let mut v2 = SignedProject::sign_elastic(catalog.clone(), &signer).unwrap();
        assert!(v2.uses_elastic_replicas());
        v2.verify(pin).unwrap();
        v2.project.workers.reverse();
        assert!(v2.verify(pin).is_err());

        catalog.workers.truncate(2);
        assert!(SignedProject::sign_elastic(catalog, &signer).is_err());
    }
    #[test]
    fn rejects_noncanonical_signature_and_unknown_fields() {
        let signer = key(1);
        let signed = SignedProject::sign(project(), &signer).unwrap();
        let mut altered = signed.clone();
        altered.signature = altered.signature.to_uppercase();
        assert!(altered.verify((&signer).into()).is_err());
        let mut json = serde_json::to_value(&signed).unwrap();
        json["project"]["extra"] = serde_json::json!(true);
        assert!(serde_json::from_value::<SignedProject>(json).is_err());
        let mut json = serde_json::to_value(&signed).unwrap();
        json["extra"] = serde_json::json!(true);
        assert!(serde_json::from_value::<SignedProject>(json).is_err());
        let mut p = project();
        p.workers.clear();
        assert!(SignedProject::sign(p, &signer).is_err());
    }
    #[test]
    fn project_trust_and_tampering() {
        let signer = key(1);
        let signed = SignedProject::sign(project(), &signer).unwrap();
        assert!(signed.verify((&signer).into()).is_ok());
        assert!(signed.verify((&key(3)).into()).is_err());
        let mut changed = signed.clone();
        changed.project.tasks[0].input.size += 1;
        assert!(changed.verify((&signer).into()).is_err());
        changed = signed.clone();
        changed.version += 1;
        assert!(changed.verify((&signer).into()).is_err());
        let json = serde_json::to_string(&signed).unwrap();
        assert_eq!(
            serde_json::from_str::<SignedProject>(&json).unwrap(),
            signed
        );
    }
    #[test]
    fn catalog_rejects_duplicates_and_invalid_keys() {
        let mut p = project();
        p.tasks.push(p.tasks[0].clone());
        assert!(SignedProject::sign(p, &key(1)).is_err());
        let mut p = project();
        p.workers.push(p.workers[0]);
        assert!(SignedProject::sign(p, &key(1)).is_err());
        let mut p = project();
        p.workers.push(PublicKey([0; 32]));
        assert!(SignedProject::sign(p, &key(1)).is_err());
    }
    #[test]
    fn model_bound_catalog_is_strict_and_signed() {
        use inference::{EvaluationRecipe, EvaluationSource};
        let signer = key(1);
        let mut p = project();
        p.workers.extend([3, 4].map(|n| PublicKey::from(&key(n))));
        let eval = EvaluationRecipe {
            model: ArtifactRef {
                digest: Digest([9; 32]),
                size: 100,
            },
            model_sha256: Sha256([8; 32]),
            run: ArtifactRef {
                digest: Digest([7; 32]),
                size: 50,
            },
            source: EvaluationSource::Gsm1kTest,
        };
        p.tasks[0].recipe = Recipe::ModelBoundEvalV1(Box::new(eval.clone()));
        assert!(SignedProject::sign(p.clone(), &signer).is_err());
        let signed = SignedProject::sign_elastic(p.clone(), &signer).unwrap();
        signed.verify((&signer).into()).unwrap();
        let mut changed = signed.clone();
        if let Recipe::ModelBoundEvalV1(recipe) = &mut changed.project.tasks[0].recipe {
            recipe.model_sha256.0[0] ^= 1;
        }
        assert!(changed.verify((&signer).into()).is_err());
        let mut changed = signed.clone();
        if let Recipe::ModelBoundEvalV1(recipe) = &mut changed.project.tasks[0].recipe {
            recipe.source = EvaluationSource::Gsm8kTrain;
        }
        assert!(changed.verify((&signer).into()).is_err());
        let mut changed = signed.clone();
        if let Recipe::ModelBoundEvalV1(recipe) = &mut changed.project.tasks[0].recipe {
            recipe.run.digest.0[0] ^= 1;
        }
        assert!(changed.verify((&signer).into()).is_err());
        p.tasks[0].id = 1205;
        assert!(SignedProject::sign_elastic(p.clone(), &signer).is_err());
        p.tasks[0].id = 0;
        let mut next = p.tasks[0].clone();
        next.id = 1;
        next.recipe = Recipe::Gsm8k(Box::new(inference::InferenceRecipe::v1()));
        p.tasks.push(next);
        assert!(SignedProject::sign_elastic(p, &signer).is_err());
        assert_eq!(eval.inference_settings().max_prompt_tokens, 320);
        let mut json = serde_json::to_value(eval).unwrap();
        json["extra"] = true.into();
        assert!(serde_json::from_value::<EvaluationRecipe>(json).is_err());
    }
    #[test]
    fn training_catalog_signs_each_worker_and_seed() {
        let signer = key(1);
        let mut p = project();
        let a = PublicKey::from(&key(2));
        let b = PublicKey::from(&key(3));
        p.workers.push(b);
        p.tasks[0].recipe = Recipe::TrainingV1 {
            worker: a,
            seed: 42,
        };
        let mut other = p.tasks[0].clone();
        other.id += 1;
        other.recipe = Recipe::TrainingV1 {
            worker: b,
            seed: 43,
        };
        p.tasks.push(other);
        let signed = SignedProject::sign(p.clone(), &signer).unwrap();
        signed.verify((&signer).into()).unwrap();
        let mut swapped = signed.clone();
        swapped.project.tasks[0].recipe = Recipe::TrainingV1 {
            worker: b,
            seed: 42,
        };
        swapped.project.tasks[1].recipe = Recipe::TrainingV1 {
            worker: a,
            seed: 43,
        };
        assert!(swapped.verify((&signer).into()).is_err());
        let mut swapped = signed.clone();
        swapped.project.tasks[0].recipe = Recipe::TrainingV1 {
            worker: a,
            seed: 43,
        };
        swapped.project.tasks[1].recipe = Recipe::TrainingV1 {
            worker: b,
            seed: 42,
        };
        assert!(swapped.verify((&signer).into()).is_err());
        p.tasks[1].recipe = Recipe::TrainingV1 {
            worker: a,
            seed: 43,
        };
        assert!(SignedProject::sign(p, &signer).is_err());
    }
    #[test]
    fn result_tampering() {
        let result = TaskResult {
            project: (&key(1)).into(),
            generation: 1,
            task: 3,
            attempt: 2,
            output: ArtifactRef {
                digest: Digest([7; 32]),
                size: 8,
            },
        };
        let mut signed = SignedResult::sign(result, &key(2));
        assert!(signed.verify().is_ok());
        signed.result.attempt += 1;
        assert!(signed.verify().is_err());
    }
}
