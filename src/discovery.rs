use std::{fs::File, future::Future, net::SocketAddr, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, ensure};
use clap::{Args, ValueEnum};
use hydra_network::{
    iroh::{
        EndpointAddr, EndpointId, RelayUrl, SecretKey,
        address_lookup::{AddrFilter, PkarrPublisher, PkarrResolver},
        protocol::Router,
        tls::CaTlsConfig,
    },
    project::{self, Catalog},
    replay::ReplayGuard,
    transport::{ALPN, Config, Limits, Policy, RpcHandler, Transport},
};
use hydra_protocol::{PublicKey, SignedProject};
use rustls_pki_types::{CertificateDer, pem::PemObject};
use serde::Serialize;
use tokio::time::timeout;
use url::Url;

use crate::{print_json, read_key};

#[derive(Args)]
pub(crate) struct Serve {
    project_key: PublicKey,
    signed_catalog: PathBuf,
    /// Stable private endpoint key file created by `hydra keygen`.
    endpoint_key_file: PathBuf,
    #[command(flatten)]
    network: NetworkOptions,
}

#[derive(Args)]
pub(crate) struct Fetch {
    project_key: PublicKey,
    publisher: EndpointId,
    /// File for durable replay protection. Its parent directory must exist.
    replay_state: PathBuf,
    /// Socket printed by `serve-project --loopback`.
    #[arg(long, requires = "loopback")]
    loopback_peer: Option<SocketAddr>,
    #[command(flatten)]
    network: NetworkOptions,
}

#[derive(Args)]
struct NetworkOptions {
    /// Bind only to localhost, with relays and lookup disabled.
    #[arg(long, conflicts_with_all = ["relay_url", "lookup_url", "ca", "path_policy"])]
    loopback: bool,
    /// HTTPS URL for the self-hosted Iroh relay.
    #[arg(long, required_unless_present = "loopback")]
    relay_url: Option<RelayUrl>,
    /// HTTPS base URL for the self-hosted pkarr lookup, including its /pkarr path.
    #[arg(long, required_unless_present = "loopback")]
    lookup_url: Option<Url>,
    /// Additional trusted root certificates in PEM format for the services.
    #[arg(long)]
    ca: Option<PathBuf>,
    /// Transport path policy. Hosted discovery defaults to relay-only.
    #[arg(long, value_enum)]
    path_policy: Option<PathPolicy>,
}

#[derive(Clone, Copy, ValueEnum)]
enum PathPolicy {
    Any,
    RelayOnly,
}

impl NetworkOptions {
    async fn bind(self, key: Option<SecretKey>, limits: Limits) -> Result<Transport> {
        for url in self
            .relay_url
            .iter()
            .map(|url| &**url)
            .chain(&self.lookup_url)
        {
            ensure!(
                url.scheme() == "https" && url.has_host(),
                "network services require HTTPS URLs"
            );
        }
        let policy = match self.path_policy {
            Some(PathPolicy::Any) => Policy::Any,
            Some(PathPolicy::RelayOnly) => Policy::RelayOnly,
            None if self.loopback => Policy::Any,
            None => Policy::RelayOnly,
        };
        let ca_tls_config = self
            .ca
            .map(|path| -> Result<_> {
                let roots = CertificateDer::pem_file_iter(path)
                    .context("read network CA file")?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .context("parse network CA file")?;
                ensure!(
                    !roots.is_empty(),
                    "network CA file contains no certificates"
                );
                Ok(CaTlsConfig::embedded().with_extra_roots(roots))
            })
            .transpose()?;
        let publish = key.is_some();
        let config = Config {
            policy,
            relays: self.relay_url.into_iter().collect(),
            secret_key: key,
            bind_addr: self.loopback.then(|| SocketAddr::from(([127, 0, 0, 1], 0))),
            ca_tls_config,
            limits,
        };
        Transport::bind(config, |lookups| {
            if let Some(url) = self.lookup_url {
                if publish {
                    lookups.add(PkarrPublisher::builder(url).addr_filter(AddrFilter::relay_only()));
                } else {
                    lookups.add(PkarrResolver::builder(url));
                }
            }
        })
        .await
    }
}

impl Serve {
    pub(crate) async fn run(self) -> Result<()> {
        let catalog: SignedProject = serde_json::from_reader(
            File::open(self.signed_catalog).context("open signed project catalog")?,
        )
        .context("read signed project catalog")?;
        let endpoint_key = SecretKey::from_bytes(&read_key(&self.endpoint_key_file)?.to_bytes());
        ensure!(
            endpoint_key.public().as_bytes() != &self.project_key.0,
            "use a separate key for the endpoint"
        );
        let limits = Limits::default();
        let service = Catalog::new(self.project_key, &catalog, limits.max_response_bytes)?;
        let handler = RpcHandler::new(limits, move |_, request: Vec<u8>| {
            std::future::ready(service.respond(&request))
        })?;
        let loopback = self.network.loopback;
        let transport = self.network.bind(Some(endpoint_key), limits).await?;
        let endpoint = transport.endpoint();
        let router = Router::builder(endpoint.clone())
            .accept(ALPN, handler)
            .spawn();
        let outcome = async {
            let loopback_addr = if loopback {
                Some(
                    endpoint
                        .bound_sockets()
                        .into_iter()
                        .find(|addr| addr.ip().is_loopback())
                        .context("endpoint has no bound loopback socket")?,
                )
            } else {
                timeout(limits.operation_timeout, endpoint.online())
                    .await
                    .context("relay did not come online")?;
                None
            };
            #[derive(Serialize)]
            struct Publisher {
                endpoint_id: EndpointId,
                #[serde(skip_serializing_if = "Option::is_none")]
                loopback_addr: Option<SocketAddr>,
            }
            print_json(&Publisher {
                endpoint_id: endpoint.id(),
                loopback_addr,
            })?;
            tokio::signal::ctrl_c().await.context("wait for Ctrl-C")
        }
        .await;
        let shutdown = timeout(limits.shutdown_timeout, router.shutdown())
            .await
            .context("project router shutdown timed out")
            .and_then(|result| result.context("shut down project router"));
        outcome.and(shutdown)
    }
}

impl Fetch {
    pub(crate) async fn run(self) -> Result<()> {
        let mut publisher = EndpointAddr::new(self.publisher);
        if self.network.loopback {
            let addr = self
                .loopback_peer
                .context("--loopback requires --loopback-peer")?;
            ensure!(
                addr.ip().is_loopback() && addr.port() != 0,
                "loopback peer must be a loopback socket with a port"
            );
            publisher = publisher.with_ip_addr(addr);
        }
        let transport = self.network.bind(None, Limits::default()).await?;
        let replay = Arc::new(ReplayGuard::open(self.replay_state));
        let catalog = project::fetch(&transport, publisher, self.project_key, replay).await;
        let shutdown = transport.shutdown().await;
        let catalog = catalog?;
        shutdown?;
        print_json(&catalog)
    }
}

pub(crate) fn run(future: impl Future<Output = Result<()>>) -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(future)
}
