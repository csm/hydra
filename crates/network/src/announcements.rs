//! Best-effort, untrusted notifications that a project's catalog may have changed.
//!
//! A hint is never evidence of a generation: fetch the signed catalog over the
//! request/reply protocol, verify it against the trusted project key, and apply
//! the durable replay guard. Also fetch on startup and after missed events;
//! gossip does not guarantee delivery.

use hydra_protocol::{ProtocolError, PublicKey, SignedProject};
use iroh::EndpointId;
use iroh_gossip::{Gossip, GossipReceiver, GossipSender, GossipTopic, TopicId};

const HINT_VERSION: u8 = 1;
const HINT_SIZE: usize = 9;

/// Derive a separate, stable topic for each project signing key.
pub fn project_topic(project: PublicKey) -> TopicId {
    let mut hash = blake3::Hasher::new();
    hash.update(b"hydra/project-announcements/topic/v1\0");
    hash.update(&project.0);
    TopicId::from_bytes(*hash.finalize().as_bytes())
}

/// Subscribe using an existing gossip handler and explicit bootstrap peers.
///
/// Register the same handler with `Router::builder(endpoint).accept(iroh_gossip::ALPN, gossip)`.
/// The caller configures endpoint lookup and relay policy; this helper adds none.
/// Subscription does not wait for a neighbor. Bound and retry joins as needed.
pub async fn subscribe(
    gossip: &Gossip,
    project: PublicKey,
    bootstrap: Vec<EndpointId>,
) -> Result<ProjectSubscription, iroh_gossip::Error> {
    let topic = gossip.subscribe(project_topic(project), bootstrap).await?;
    Ok(ProjectSubscription { project, topic })
}

/// A subscription bound to one trusted project key.
pub struct ProjectSubscription {
    project: PublicKey,
    topic: GossipTopic,
}

impl ProjectSubscription {
    /// Wait until a neighbor joins; callers should apply a timeout.
    pub async fn joined(&mut self) -> Result<(), iroh_gossip::Error> {
        self.topic.joined().await
    }

    /// Split the subscription into its project-bound sender and event stream.
    pub fn split(self) -> (ProjectSender, GossipReceiver) {
        let (sender, receiver) = self.topic.split();
        (
            ProjectSender {
                project: self.project,
                sender,
            },
            receiver,
        )
    }
}

/// A sender permanently bound to the subscribed project.
pub struct ProjectSender {
    project: PublicKey,
    sender: GossipSender,
}

impl ProjectSender {
    /// Retry joining explicit peers after a disruption.
    pub async fn join_peers(&mut self, peers: Vec<EndpointId>) -> Result<(), iroh_gossip::Error> {
        self.sender.join_peers(peers).await
    }
}

/// An untrusted notification; it must not be used to update replay state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpdateHint {
    pub generation: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum AnnouncementError {
    #[error("invalid update hint")]
    InvalidHint,
    #[error("invalid signed project: {0}")]
    InvalidProject(#[from] ProtocolError),
    #[error("gossip error: {0}")]
    Gossip(#[from] iroh_gossip::Error),
}

impl UpdateHint {
    /// Decode a fixed-size, versioned hint. Phase 1 generations start at one.
    pub fn decode(bytes: &[u8]) -> Result<Self, AnnouncementError> {
        if bytes.len() != HINT_SIZE || bytes[0] != HINT_VERSION {
            return Err(AnnouncementError::InvalidHint);
        }
        let generation = u64::from_be_bytes(bytes[1..].try_into().expect("checked length"));
        if generation == 0 {
            return Err(AnnouncementError::InvalidHint);
        }
        Ok(Self { generation })
    }

    fn encode(self) -> Result<[u8; HINT_SIZE], AnnouncementError> {
        if self.generation == 0 {
            return Err(AnnouncementError::InvalidHint);
        }
        let mut bytes = [0; HINT_SIZE];
        bytes[0] = HINT_VERSION;
        bytes[1..].copy_from_slice(&self.generation.to_be_bytes());
        Ok(bytes)
    }
}

/// Announce a verified catalog on a sender subscribed to this project's topic.
/// Success means accepted by gossip, not delivered to any peer.
pub async fn announce(
    sender: &ProjectSender,
    catalog: &SignedProject,
) -> Result<(), AnnouncementError> {
    catalog.verify(sender.project)?;
    let bytes = UpdateHint {
        generation: catalog.project.generation,
    }
    .encode()?;
    sender.sender.broadcast(bytes.to_vec().into()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_are_strict_and_topics_are_project_specific() {
        let bytes = UpdateHint {
            generation: u64::MAX,
        }
        .encode()
        .unwrap();
        assert_eq!(UpdateHint::decode(&bytes).unwrap().generation, u64::MAX);
        assert!(UpdateHint::decode(&bytes[..8]).is_err());
        assert!(UpdateHint::decode(&[0; 9]).is_err());
        assert!(UpdateHint::decode(&[1, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());
        assert!(UpdateHint::decode(&[1; 10]).is_err());
        assert_ne!(
            project_topic(PublicKey([1; 32])),
            project_topic(PublicKey([2; 32]))
        );
        assert_eq!(
            project_topic(PublicKey([1; 32])),
            project_topic(PublicKey([1; 32]))
        );
    }
    #[tokio::test]
    async fn peers_exchange_an_untrusted_hint() {
        use futures_lite::StreamExt;
        use hydra_protocol::{Project, SigningKey};
        use iroh::{
            Endpoint, EndpointAddr, RelayMode, address_lookup::memory::MemoryLookup,
            endpoint::presets, protocol::Router,
        };
        use iroh_gossip::Event;
        use std::net::{Ipv4Addr, SocketAddr};
        use std::time::Duration;
        use tokio::time::timeout;

        timeout(Duration::from_secs(15), async {
            let lookup = MemoryLookup::new();
            let loopback = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
            let a = Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .clear_ip_transports()
                .bind_addr(loopback)
                .unwrap()
                .bind()
                .await
                .unwrap();
            let b = Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .clear_ip_transports()
                .bind_addr(loopback)
                .unwrap()
                .bind()
                .await
                .unwrap();
            a.address_lookup().unwrap().add(lookup.clone());
            b.address_lookup().unwrap().add(lookup.clone());
            // Seed lookup from the loopback sockets available immediately after bind.
            lookup.set_endpoint_info(EndpointAddr::new(a.id()).with_ip_addr(a.bound_sockets()[0]));
            lookup.set_endpoint_info(EndpointAddr::new(b.id()).with_ip_addr(b.bound_sockets()[0]));
            let ga = Gossip::builder().spawn(a.clone());
            let gb = Gossip::builder().spawn(b.clone());
            let ra = Router::builder(a.clone())
                .accept(iroh_gossip::ALPN, ga.clone())
                .spawn();
            let rb = Router::builder(b.clone())
                .accept(iroh_gossip::ALPN, gb.clone())
                .spawn();
            let key = SigningKey::from_bytes(&[7; 32]);
            let project = PublicKey::from(&key);
            let catalog = SignedProject::sign(
                Project {
                    generation: 1,
                    workers: vec![],
                    tasks: vec![],
                },
                &key,
            )
            .unwrap();
            let mut ta = subscribe(&ga, project, vec![]).await.unwrap();
            let mut tb = subscribe(&gb, project, vec![a.id()]).await.unwrap();
            tb.joined().await.unwrap();
            ta.joined().await.unwrap();
            let (sender, _receiver) = ta.split();
            let (_sender, mut receiver) = tb.split();
            let other_key = SigningKey::from_bytes(&[8; 32]);
            let wrong_catalog = SignedProject::sign(
                Project {
                    generation: 2,
                    workers: vec![],
                    tasks: vec![],
                },
                &other_key,
            )
            .unwrap();
            assert!(announce(&sender, &wrong_catalog).await.is_err());
            announce(&sender, &catalog).await.unwrap();
            let hint = loop {
                match receiver.next().await.expect("gossip stream ended").unwrap() {
                    Event::Received(message) => {
                        break UpdateHint::decode(&message.content).unwrap();
                    }
                    _ => continue,
                }
            };
            assert_eq!(hint.generation, 1);
            ra.shutdown().await.unwrap();
            rb.shutdown().await.unwrap();
        })
        .await
        .expect("loopback gossip timed out");
    }
}
