use std::{collections::BTreeMap, net::SocketAddr, pin::pin, str::FromStr, time::Duration};

use anyhow::{Context, Result, ensure};
use hydra_network::iroh::{EndpointAddr, EndpointId};
use hydra_protocol::{PublicKey, authority::SignedAuthority};

use super::AUTHORITY_OPERATION;
use crate::discovery::Reader;

const ALTERNATE_DELAY: Duration = Duration::from_millis(500);

#[derive(Clone)]
pub(super) struct LoopbackPeer {
    id: EndpointId,
    address: SocketAddr,
}

impl FromStr for LoopbackPeer {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        let (id, address) = value.split_once('=').context("expected ENDPOINT=SOCKET")?;
        let key: PublicKey = id.parse().context("invalid coordinator endpoint key")?;
        let id = EndpointId::from_bytes(&key.0)?;
        let address: SocketAddr = address.parse().context("invalid coordinator socket")?;
        ensure!(
            address.ip().is_loopback() && address.port() != 0,
            "coordinator must use a loopback socket with a port"
        );
        Ok(Self { id, address })
    }
}

pub(super) struct Routes {
    pub(super) reader: Reader,
    original: EndpointAddr,
    alternate_loopback: Option<SocketAddr>,
    loopback_peers: BTreeMap<EndpointId, SocketAddr>,
}

impl Routes {
    pub(super) fn new(
        reader: Reader,
        alternate_loopback: Option<SocketAddr>,
        peers: Vec<LoopbackPeer>,
    ) -> Result<Self> {
        if let Some(addr) = alternate_loopback {
            ensure!(
                addr.ip().is_loopback() && addr.port() != 0,
                "standby must use a loopback socket with a port"
            );
        }
        let mut loopback_peers = BTreeMap::new();
        for peer in peers {
            ensure!(
                peer.id != reader.publisher.id,
                "the publisher already has its own loopback socket"
            );
            ensure!(
                loopback_peers.insert(peer.id, peer.address).is_none(),
                "duplicate coordinator loopback endpoint"
            );
        }
        Ok(Self {
            original: reader.publisher.clone(),
            reader,
            alternate_loopback,
            loopback_peers,
        })
    }

    pub(super) fn verify_seed(&self, seed: &SignedAuthority) -> Result<()> {
        seed.verify(self.reader.project_key())?;
        let authority = &seed.authority;
        ensure!(
            authority.generation > 0,
            "authority generation must be positive"
        );
        let original = self.original.id.as_bytes();
        ensure!(
            &authority.active.0 == original
                || authority
                    .standby
                    .is_some_and(|standby| &standby.0 == original),
            "publisher is outside the supplied authority record"
        );
        Ok(())
    }

    pub(super) async fn refresh(
        &mut self,
        floor: Option<&SignedAuthority>,
        generation: Option<u64>,
    ) -> Result<Option<SignedAuthority>> {
        let Some(floor) = floor else {
            let original = self.original.clone();
            let signed = self.probe(&original, None, generation).await?;
            self.reader.publisher = original;
            return Ok(signed);
        };
        let active = self.address(floor.authority.active)?;
        let (address, signed) = if let Some(standby) = floor.authority.standby {
            let standby = self.address(standby)?;
            // A dead active or standby can hold an RPC open until its deadline.
            // Give the usual route a head start, then check the alternate
            // without delaying recovery for the entire deadline.
            let mut active_probe = pin!(self.probe(&active, Some(floor), generation));
            let mut standby_probe = pin!(async {
                tokio::time::sleep(ALTERNATE_DELAY).await;
                self.probe(&standby, Some(floor), generation).await
            });
            let (address, signed) = tokio::select! {
                reply = &mut active_probe => match reply {
                    Ok(signed) => (&active, signed),
                    Err(error) => (&standby, standby_probe.await.context(error)?),
                },
                reply = &mut standby_probe => match reply {
                    Ok(signed) => (&standby, signed),
                    Err(error) => (&active, active_probe.await.context(error)?),
                },
            };
            (address.clone(), signed)
        } else {
            let signed = self.probe(&active, Some(floor), generation).await?;
            (active, signed)
        };
        self.reader.publisher = address;
        Ok(signed)
    }

    fn address(&self, target: PublicKey) -> Result<EndpointAddr> {
        let id = EndpointId::from_bytes(&target.0)?;
        let mut endpoint = EndpointAddr::new(id);
        if id == self.original.id {
            return Ok(self.original.clone());
        }
        if let Some(addr) = self
            .loopback_peers
            .get(&id)
            .copied()
            .or(self.alternate_loopback)
        {
            endpoint = endpoint.with_ip_addr(addr);
        }
        Ok(endpoint)
    }

    async fn probe(
        &self,
        addr: &EndpointAddr,
        floor: Option<&SignedAuthority>,
        generation: Option<u64>,
    ) -> Result<Option<SignedAuthority>> {
        let project = self.reader.project_key();
        let mut request = [AUTHORITY_OPERATION; 33];
        request[1..].copy_from_slice(&project.0);
        let reply = self
            .reader
            .transport
            .call(addr.clone(), &request)
            .await
            .with_context(|| format!("resolve authority at {}", addr.id))?;
        let signed: Option<SignedAuthority> =
            serde_json::from_slice(&reply).context("decode coordinator authority")?;
        if let Some(signed) = &signed {
            signed.verify(project)?;
            let authority = &signed.authority;
            ensure!(
                authority.active.0 == *addr.id.as_bytes(),
                "responding endpoint is outside the active authority"
            );
            ensure!(
                authority.generation > 0
                    && generation.is_none_or(|generation| authority.generation == generation),
                "authority generation differs from the worker catalog"
            );
            if let Some(floor) = floor {
                ensure!(
                    authority.generation == floor.authority.generation,
                    "authority generation changed"
                );
                ensure!(
                    authority.epoch >= floor.authority.epoch,
                    "coordinator offered an older authority epoch"
                );
                ensure!(
                    authority.epoch != floor.authority.epoch || signed == floor,
                    "conflicting authority at the same epoch"
                );
            }
        } else {
            ensure!(floor.is_none(), "coordinator omitted its current authority");
        }
        Ok(signed)
    }
}
