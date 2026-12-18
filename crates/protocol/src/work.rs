//! Transport-independent messages for claiming and completing work.
//!
//! Claim replies are JSON `Option<Assignment>` and inline submission replies are
//! empty acknowledgements. Bulk transfers carry `BulkRequest` for downloads or
//! `UploadRequest` for uploads, along with raw artifact bytes. Framing is
//! transport-specific. A replicated coordinator uses an epoch envelope for
//! each work request, bulk download authorization, and bulk upload header.

use crate::{PublicKey, SignedResult, Task};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub project: PublicKey,
    pub generation: u64,
    pub task: Task,
    pub attempt: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaseRef {
    pub project: PublicKey,
    pub generation: u64,
    pub task: u64,
    pub attempt: u64,
}

impl From<&Assignment> for LeaseRef {
    fn from(assignment: &Assignment) -> Self {
        Self {
            project: assignment.project,
            generation: assignment.generation,
            task: assignment.task.id,
            attempt: assignment.attempt,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Claim {
        project: PublicKey,
        generation: u64,
    },
    /// Claim a training task after an operator-approved CUDA runner passes preflight.
    ClaimTraining {
        project: PublicKey,
        generation: u64,
        cuda: crate::training::CudaCapability,
    },
    Submit {
        result: SignedResult,
        output: Vec<u8>,
    },
    /// Check whether a refused upload can no longer be committed or replayed.
    /// The reply is a JSON boolean from the current coordinator.
    PendingResultObsolete {
        result: SignedResult,
    },
}

/// Envelope following the version-1 work framing byte.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EpochRequest<T> {
    pub epoch: u64,
    pub request: T,
}

/// Authorizes a bulk download. The transport carries the byte offset and the
/// expected size; the receiver verifies the complete artifact digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum BulkRequest {
    /// Download the shard or other input of a live lease.
    Input { lease: LeaseRef },
    /// Download the pinned model for the current inference catalog before claiming work.
    Model { project: PublicKey, generation: u64 },
}

/// Signed metadata sent before the raw result artifact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadRequest {
    pub result: SignedResult,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ArtifactRef, Digest, Recipe};

    #[test]
    fn assignment_and_requests_are_strict() {
        let assignment = Assignment {
            project: PublicKey([1; 32]),
            generation: 2,
            task: Task {
                id: 3,
                input: ArtifactRef {
                    digest: Digest([4; 32]),
                    size: 5,
                },
                recipe: Recipe::Blake3,
            },
            attempt: 6,
        };
        let lease = LeaseRef::from(&assignment);
        assert_eq!(lease.task, 3);
        let request = BulkRequest::Input { lease };
        let mut value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["type"], "input");
        assert_eq!(
            serde_json::from_value::<BulkRequest>(value.clone()).unwrap(),
            request
        );
        value["lease"]["extra"] = true.into();
        assert!(serde_json::from_value::<BulkRequest>(value).is_err());
        let model = BulkRequest::Model {
            project: assignment.project,
            generation: assignment.generation,
        };
        let mut value = serde_json::to_value(&model).unwrap();
        assert_eq!(value["type"], "model");
        assert_eq!(
            serde_json::from_value::<BulkRequest>(value.clone()).unwrap(),
            model
        );
        value["artifact"] = serde_json::json!({});
        assert!(serde_json::from_value::<BulkRequest>(value).is_err());
        let mut value = serde_json::to_value(&request).unwrap();
        value["extra"] = true.into();
        assert!(serde_json::from_value::<BulkRequest>(value).is_err());
        let claim = Request::Claim {
            project: PublicKey([1; 32]),
            generation: 2,
        };
        let mut value = serde_json::to_value(&claim).unwrap();
        assert_eq!(value["type"], "claim");
        value["extra"] = true.into();
        assert!(serde_json::from_value::<Request>(value).is_err());
        let mut value = serde_json::to_value(&assignment).unwrap();
        value["task"]["extra"] = true.into();
        assert!(serde_json::from_value::<Assignment>(value).is_err());
        assert_eq!(
            serde_json::from_str::<Option<Assignment>>("null").unwrap(),
            None
        );
    }
}
