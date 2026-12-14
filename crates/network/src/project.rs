//! Fetch a project catalog by its pinned application signing key.
//!
//! The request is one operation byte (1 for fetch), then the raw 32-byte
//! project key. The reply is a JSON-encoded `SignedProject`. Iroh authenticates
//! the endpoint, and the envelope independently authenticates the catalog.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use hydra_protocol::{PublicKey, SignedProject};
use iroh::EndpointAddr;

use crate::{replay::ReplayGuard, transport::Transport};

const FETCH: u8 = 1;

fn fetch_request(project: PublicKey) -> [u8; 33] {
    let mut request = [0; 33];
    request[0] = FETCH;
    request[1..].copy_from_slice(&project.0);
    request
}

/// Serve one verified catalog under its project key.
#[derive(Clone)]
pub struct Catalog {
    request: [u8; 33],
    response: Arc<[u8]>,
}

impl Catalog {
    pub fn new(project: PublicKey, catalog: &SignedProject, max_response: usize) -> Result<Self> {
        catalog.verify(project).context("verify served project")?;
        ensure!(
            catalog.project.generation > 0,
            "project generation must be positive"
        );
        let response = serde_json::to_vec(catalog).context("encode served project")?;
        ensure!(
            response.len() <= max_response,
            "project exceeds the RPC response size limit"
        );
        Ok(Self {
            request: fetch_request(project),
            response: response.into(),
        })
    }

    pub fn respond(&self, request: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            request == self.request,
            "unknown project or catalog operation"
        );
        Ok(self.response.to_vec())
    }
}

/// Return a catalog only after verifying it and committing its replay state.
pub async fn fetch(
    transport: &Transport,
    publisher: EndpointAddr,
    project: PublicKey,
    replay: Arc<ReplayGuard>,
) -> Result<SignedProject> {
    fetch_in_generation(transport, publisher, project, replay, None).await
}

/// Fetch a catalog scoped to a generation already authenticated by the caller.
pub async fn fetch_in_generation(
    transport: &Transport,
    publisher: EndpointAddr,
    project: PublicKey,
    replay: Arc<ReplayGuard>,
    generation: Option<u64>,
) -> Result<SignedProject> {
    let response = transport.call(publisher, &fetch_request(project)).await?;
    let catalog: SignedProject =
        serde_json::from_slice(&response).context("decode signed project")?;
    ensure!(
        generation.is_none_or(|generation| catalog.project.generation == generation),
        "authority generation differs from the catalog"
    );
    tokio::task::spawn_blocking(move || {
        replay.verify_and_record(&catalog, project)?;
        Ok(catalog)
    })
    .await
    .context("join project verification")?
}
