//! Transport-independent messages for claiming and completing work.
//!
//! Claim replies are JSON `Option<Assignment>`, input replies are raw bytes,
//! and submission replies are empty acknowledgements. Framing is transport-specific.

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
    ReadInput {
        lease: LeaseRef,
        offset: u64,
    },
    Submit {
        result: SignedResult,
        output: Vec<u8>,
    },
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
        let request = Request::ReadInput { lease, offset: 7 };
        let mut value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["type"], "read_input");
        assert_eq!(
            serde_json::from_value::<Request>(value.clone()).unwrap(),
            request
        );
        value["lease"]["extra"] = true.into();
        assert!(serde_json::from_value::<Request>(value).is_err());
        let mut value = serde_json::to_value(&request).unwrap();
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
