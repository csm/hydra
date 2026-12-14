//! Bounded replication requests between the active coordinator and its standby.
//! Synchronous client methods must run on a blocking thread.
use std::{fs::File, io, sync::Arc, time::Instant};

use anyhow::{Context, Result, bail, ensure};
use hydra_network::{
    bulk::{FileSource, Source, UploadSink},
    iroh::{EndpointAddr, EndpointId},
    transport::{Limits, Transport},
};
use hydra_protocol::{ArtifactRef, Digest, PublicKey};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;

use crate::coordinator::{Coordinator, Head};

pub(crate) const OPERATION: u8 = 3;
const MAX_RPC_BYTES: usize = 16 * 1024 * 1024;
const MAX_UPLOAD_REQUEST_BYTES: usize = 4095;
const VERSION: u8 = 1;

pub(crate) fn limits() -> Limits {
    Limits {
        max_request_bytes: MAX_RPC_BYTES,
        max_response_bytes: MAX_RPC_BYTES,
        ..Limits::default()
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Scope {
    pub(crate) project: PublicKey,
    pub(crate) generation: u64,
    pub(crate) epoch: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Request<T> {
    Head {
        version: u8,
        scope: Scope,
    },
    Commit {
        version: u8,
        scope: Scope,
        predecessor: u64,
        predecessor_digest: Digest,
        candidate: T,
    },
    Offset {
        version: u8,
        scope: Scope,
        artifact: ArtifactRef,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Response {
    Head {
        version: u8,
        head: Box<Head>,
    },
    Committed {
        version: u8,
        revision: u64,
        digest: Digest,
    },
    Offset {
        version: u8,
        offset: Option<u64>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadRequest {
    version: u8,
    scope: Scope,
    artifact: ArtifactRef,
    offset: u64,
}

pub(crate) struct Link {
    transport: Arc<Transport>,
    standby: EndpointAddr,
    scope: Scope,
    runtime: Handle,
    #[cfg(debug_assertions)]
    loopback: bool,
}

impl Link {
    pub(crate) fn matches(&self, authority: &hydra_protocol::authority::Authority) -> bool {
        authority
            .standby
            .is_some_and(|key| key.0 == *self.standby.id.as_bytes())
            && self.scope.project == authority.project
            && self.scope.generation == authority.generation
            && self.scope.epoch == authority.epoch
    }

    pub(crate) fn new(
        transport: Arc<Transport>,
        standby: EndpointAddr,
        project: PublicKey,
        generation: u64,
        epoch: u64,
        #[cfg(debug_assertions)] loopback: bool,
    ) -> Self {
        Self {
            transport,
            standby,
            scope: Scope {
                project,
                generation,
                epoch,
            },
            runtime: Handle::current(),
            #[cfg(debug_assertions)]
            loopback,
        }
    }

    #[cfg(debug_assertions)]
    pub(crate) fn is_loopback(&self) -> bool {
        self.loopback
    }

    fn call(&self, request: &impl Serialize) -> Result<(Response, Measurement)> {
        let mut bytes = vec![OPERATION];
        serde_json::to_writer(&mut bytes, request).context("encode replication request")?;
        ensure!(
            bytes.len() <= MAX_RPC_BYTES,
            "replication request exceeds limit"
        );
        let started = Instant::now();
        let reply = self
            .runtime
            .block_on(self.transport.call(self.standby.clone(), &bytes))
            .context("replication call")?;
        ensure!(
            reply.len() <= MAX_RPC_BYTES,
            "replication response exceeds limit"
        );
        let response = serde_json::from_slice(&reply).context("decode replication response")?;
        Ok((
            response,
            Measurement {
                sent: bytes.len() as u128,
                received: reply.len() as u128,
                latency_us: started.elapsed().as_micros(),
            },
        ))
    }

    pub(crate) fn head(&self) -> Result<Head> {
        let (response, measurement) = self.call(&Request::<&Head>::Head {
            version: VERSION,
            scope: self.scope,
        })?;
        match response {
            Response::Head {
                version: VERSION,
                head,
            } => {
                measurement.log("head");
                Ok(*head)
            }
            _ => bail!("invalid replication head response"),
        }
    }

    pub(crate) fn commit(
        &self,
        predecessor: u64,
        predecessor_digest: Digest,
        head: &Head,
    ) -> Result<()> {
        let (response, measurement) = self.call(&Request::Commit {
            version: VERSION,
            scope: self.scope,
            predecessor,
            predecessor_digest,
            candidate: head,
        })?;
        match response {
            Response::Committed {
                version: VERSION,
                revision,
                digest,
            } if revision == head.revision && digest == head.digest => {
                measurement.log("commit");
                Ok(())
            }
            _ => bail!("invalid replication commit response"),
        }
    }

    pub(crate) fn transfer(&self, artifact: ArtifactRef, file: File) -> Result<()> {
        let source = FileSource::new(file).context("open replication source")?;
        ensure!(
            source.len() == artifact.size,
            "replication source size mismatch"
        );
        let (response, measurement) = self.call(&Request::<&Head>::Offset {
            version: VERSION,
            scope: self.scope,
            artifact,
        })?;
        let offset = match response {
            Response::Offset {
                version: VERSION,
                offset,
            } => {
                measurement.log("offset");
                offset
            }
            _ => bail!("invalid replication offset response"),
        };
        let Some(offset) = offset else {
            return Ok(());
        };
        ensure!(
            offset <= artifact.size,
            "replication offset exceeds artifact size"
        );
        let mut request = vec![OPERATION];
        serde_json::to_writer(
            &mut request,
            &UploadRequest {
                version: VERSION,
                scope: self.scope,
                artifact,
                offset,
            },
        )?;
        ensure!(
            request.len() <= MAX_UPLOAD_REQUEST_BYTES + 1,
            "replication upload request exceeds limit"
        );
        let started = Instant::now();
        self.runtime
            .block_on(self.transport.upload_bulk(
                self.standby.clone(),
                &request,
                OffsetSource {
                    inner: source,
                    offset,
                    len: artifact.size - offset,
                },
            ))
            .context("replication upload")?;
        // A successful upload sends the 12-byte header, request and remaining
        // payload; both successful status frames are three bytes each.
        Measurement {
            sent: 12 + request.len() as u128 + (artifact.size - offset) as u128,
            received: 6,
            latency_us: started.elapsed().as_micros(),
        }
        .log("upload");
        Ok(())
    }
}

// Successful application-stream bytes in the active-to-standby direction. RPC
// requests contain the operation byte and JSON; responses contain JSON. Upload
// accounting includes its length/size header, request, payload and statuses.
// It excludes failed attempts, QUIC/TLS/relay overhead and retransmissions.
// Latency starts immediately before the transport call and ends on its reply,
// including connection/queue time and standby persistence, but not local publish.
struct Measurement {
    sent: u128,
    received: u128,
    latency_us: u128,
}
impl Measurement {
    fn log(&self, operation: &str) {
        eprintln!(
            "replication operation={operation} sent_bytes={} received_bytes={} ack_latency_us={}",
            self.sent, self.received, self.latency_us
        );
    }
}

struct OffsetSource {
    inner: FileSource,
    offset: u64,
    len: u64,
}
impl Source for OffsetSource {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if offset > self.len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "offset exceeds source",
            ));
        }
        let count = buf
            .len()
            .min(usize::try_from(self.len - offset).unwrap_or(usize::MAX));
        self.inner.read_at(self.offset + offset, &mut buf[..count])
    }
}

pub(crate) fn respond(
    coordinator: &Coordinator,
    local: PublicKey,
    peer: EndpointId,
    request: &[u8],
) -> Result<Vec<u8>> {
    ensure!(
        request.len() < MAX_RPC_BYTES,
        "replication request exceeds limit"
    );
    let request: Request<Box<Head>> =
        serde_json::from_slice(request).context("decode replication request")?;
    let peer = PublicKey(*peer.as_bytes());
    let response = match request {
        Request::Head {
            version: VERSION,
            scope,
        } => Response::Head {
            version: VERSION,
            head: Box::new(coordinator.standby_head(local, peer, scope)?),
        },
        Request::Commit {
            version: VERSION,
            scope,
            predecessor,
            predecessor_digest,
            candidate,
        } => {
            let revision = candidate.revision;
            let digest = candidate.digest;
            coordinator.standby_commit(
                local,
                peer,
                scope,
                predecessor,
                predecessor_digest,
                *candidate,
            )?;
            Response::Committed {
                version: VERSION,
                revision,
                digest,
            }
        }
        Request::Offset {
            version: VERSION,
            scope,
            artifact,
        } => Response::Offset {
            version: VERSION,
            offset: coordinator.standby_artifact_offset(local, peer, scope, artifact)?,
        },
        _ => bail!("unsupported replication version"),
    };
    let bytes = serde_json::to_vec(&response).context("encode replication response")?;
    ensure!(
        bytes.len() <= MAX_RPC_BYTES,
        "replication response exceeds limit"
    );
    Ok(bytes)
}

pub(crate) fn upload(
    coordinator: &Coordinator,
    local: PublicKey,
    peer: EndpointId,
    request: &[u8],
    size: u64,
) -> Result<Box<dyn UploadSink>> {
    ensure!(
        request.len() <= MAX_UPLOAD_REQUEST_BYTES,
        "replication upload request exceeds limit"
    );
    let request: UploadRequest =
        serde_json::from_slice(request).context("decode replication upload request")?;
    ensure!(
        request.version == VERSION,
        "unsupported replication version"
    );
    ensure!(
        request.offset <= request.artifact.size && size == request.artifact.size - request.offset,
        "invalid replication upload length"
    );
    coordinator.standby_artifact_upload(
        local,
        PublicKey(*peer.as_bytes()),
        request.scope,
        request.artifact,
        request.offset,
        size,
    )
}
