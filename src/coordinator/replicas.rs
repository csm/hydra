use anyhow::{Context, Result, ensure};
use hydra_protocol::{PublicKey, SignedResult};
use serde::{Deserialize, Serialize};

use super::Lease;
use crate::inference::{Decision, decide};

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct ReplicaSet {
    slots: [Replica; 3],
    decision: Option<Decision>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Replica {
    pub lease: Option<Lease>,
    pub accepted: Option<FinalizedReplica>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct FinalizedReplica {
    pub evidence: SignedResult,
    pub answer: Option<String>,
}

#[derive(Serialize)]
pub(super) struct ShardStatus {
    replicas: [ReplicaStatus; 3],
    decision: Option<Decision>,
}

#[derive(Serialize)]
struct ReplicaStatus {
    worker: Option<PublicKey>,
    lease: Option<Lease>,
    accepted: Option<SignedResult>,
}

/// Both the worker order and the task order appear in the signed catalog.
pub(super) fn rotating_workers(workers: &[PublicKey], task_index: usize) -> [PublicKey; 3] {
    std::array::from_fn(|slot| workers[(task_index + slot) % workers.len()])
}

impl ReplicaSet {
    pub fn clear_leases(&mut self) {
        for slot in &mut self.slots {
            slot.lease = None;
        }
    }

    #[cfg(test)]
    pub fn decision(&self) -> Option<&Decision> {
        self.decision.as_ref()
    }

    pub fn slot(&self, index: usize) -> &Replica {
        &self.slots[index]
    }

    #[cfg(test)]
    pub fn slot_mut_for_test(&mut self, index: usize) -> &mut Replica {
        &mut self.slots[index]
    }

    pub fn available(&self, index: usize, now: u64) -> bool {
        let slot = self.slot(index);
        self.eligible(index)
            && slot.accepted.is_none()
            && slot.lease.is_none_or(|lease| lease.expires_at_ms <= now)
    }

    pub fn eligible(&self, index: usize) -> bool {
        self.decision.is_none()
            && (index < 2 || self.slots[..2].iter().all(|slot| slot.accepted.is_some()))
    }

    pub fn clear_expired_for_worker(&mut self, worker: PublicKey, now: u64) {
        for slot in &mut self.slots {
            if slot
                .lease
                .is_some_and(|lease| lease.worker == worker && lease.expires_at_ms <= now)
            {
                slot.lease = None;
            }
        }
    }

    pub fn lease_for_worker(&self, worker: PublicKey) -> Option<(usize, Lease)> {
        self.slots.iter().enumerate().find_map(|(index, slot)| {
            slot.lease
                .filter(|lease| lease.worker == worker && self.eligible(index))
                .map(|lease| (index, lease))
        })
    }

    pub fn finalized_slot(&self, worker: PublicKey) -> Option<usize> {
        self.finalized()
            .find_map(|(index, result)| (result.evidence.signer == worker).then_some(index))
    }

    pub fn available_for(
        &self,
        worker: PublicKey,
        preferred: [PublicKey; 3],
        now: u64,
    ) -> Option<usize> {
        if self.finalized_slot(worker).is_some()
            || self.slots.iter().any(|slot| {
                slot.lease
                    .is_some_and(|lease| lease.worker == worker && now < lease.expires_at_ms)
            })
        {
            return None;
        }
        let preferred_slot = preferred.iter().position(|candidate| *candidate == worker);
        preferred_slot
            .into_iter()
            .chain(0..3)
            .find(|&slot| self.available(slot, now))
    }

    pub fn lease(&mut self, index: usize, lease: Lease) {
        self.slots[index].lease = Some(lease);
    }

    pub fn finalize(
        &mut self,
        index: usize,
        evidence: SignedResult,
        answer: Option<String>,
    ) -> Result<()> {
        ensure!(
            self.eligible(index),
            "replica is not eligible for submission"
        );
        let slot = &mut self.slots[index];
        ensure!(slot.accepted.is_none(), "replica already finalized");
        slot.lease = None;
        slot.accepted = Some(FinalizedReplica { evidence, answer });
        let decision = self.evaluate()?;
        if matches!(decision, Decision::Consensus(_) | Decision::Unresolved) {
            self.decision = Some(decision);
        }
        Ok(())
    }

    fn evaluate(&self) -> Result<Decision> {
        let values = self
            .finalized()
            .map(|(_, replica)| replica.answer.as_deref())
            .collect::<Vec<_>>();
        decide(&values)
    }

    pub fn finalized(&self) -> impl Iterator<Item = (usize, &FinalizedReplica)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| slot.accepted.as_ref().map(|accepted| (index, accepted)))
    }

    pub fn verify_decision(&self) -> Result<()> {
        let decision = self.evaluate()?;
        let terminal =
            matches!(decision, Decision::Consensus(_) | Decision::Unresolved).then_some(&decision);
        ensure!(
            terminal == self.decision.as_ref(),
            "stored shard decision disagrees with votes"
        );
        ensure!(
            self.slots[2].accepted.is_none()
                || self.slots[..2].iter().all(|slot| slot.accepted.is_some()),
            "tiebreak finalized before both initial replicas"
        );
        Ok(())
    }

    pub fn worker_slot(workers: [PublicKey; 3], worker: PublicKey) -> Result<usize> {
        workers
            .iter()
            .position(|&candidate| candidate == worker)
            .context("worker has no replica slot")
    }

    pub fn status(&self, workers: [PublicKey; 3], now: u64, elastic: bool) -> ShardStatus {
        ShardStatus {
            replicas: std::array::from_fn(|index| {
                let slot = self.slot(index);
                let lease = slot.lease.filter(|lease| now < lease.expires_at_ms);
                ReplicaStatus {
                    worker: if elastic {
                        slot.accepted
                            .as_ref()
                            .map(|result| result.evidence.signer)
                            .or_else(|| lease.map(|lease| lease.worker))
                    } else {
                        Some(workers[index])
                    },
                    lease,
                    accepted: slot
                        .accepted
                        .as_ref()
                        .map(|accepted| accepted.evidence.clone()),
                }
            }),
            decision: self.decision.clone(),
        }
    }
}
