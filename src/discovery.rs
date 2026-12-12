use std::{fs::File, future::Future, net::SocketAddr, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, ensure};
use clap::{Args, ValueEnum};
use hydra_network::{
    bulk::{
        BULK_ALPN, BulkHandler, BulkLimits, FileSource, Source, UPLOAD_ALPN, UploadHandler,
        UploadSink,
    },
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
use hydra_protocol::{
    PublicKey, SignedProject,
    work::{BulkRequest, UploadRequest},
};
use rustls_pki_types::{CertificateDer, pem::PemObject};
use serde::Serialize;
use tokio::time::timeout;
use url::Url;

use crate::{coordinator::Coordinator, print_json, read_key, remote};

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
    /// Socket printed by the publisher in loopback mode.
    #[arg(long, requires = "loopback")]
    loopback_peer: Option<SocketAddr>,
    #[command(flatten)]
    network: NetworkOptions,
}

#[derive(Args)]
pub(crate) struct NetworkOptions {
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
    async fn bind(
        self,
        key: Option<SecretKey>,
        publish: bool,
        limits: Limits,
    ) -> Result<Transport> {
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
        serve(
            self.network,
            self.endpoint_key_file,
            self.project_key,
            catalog,
            None,
        )
        .await
    }
}

pub(crate) async fn serve(
    network: NetworkOptions,
    endpoint_key_file: PathBuf,
    project_key: PublicKey,
    catalog: SignedProject,
    coordinator: Option<Arc<Coordinator>>,
) -> Result<()> {
    let endpoint_key = SecretKey::from_bytes(&read_key(&endpoint_key_file)?.to_bytes());
    ensure!(
        endpoint_key.public().as_bytes() != &project_key.0,
        "use a separate key for the endpoint"
    );
    let limits = Limits::default();
    let catalog = Catalog::new(project_key, &catalog, limits.max_response_bytes)?;
    let bulk_coordinator = coordinator.clone();
    let handler = RpcHandler::new(limits, move |peer, request: Vec<u8>| {
        let catalog = catalog.clone();
        let coordinator = coordinator.clone();
        async move {
            if request.first() == Some(&remote::WORK_OPERATION) {
                let coordinator =
                    coordinator.context("work RPC is unavailable on this publisher")?;
                tokio::task::spawn_blocking(move || {
                    remote::respond(&coordinator, peer, &request[1..])
                })
                .await
                .context("join coordinator request")?
            } else {
                catalog.respond(&request)
            }
        }
    })?;
    let loopback = network.loopback;
    let transport = network.bind(Some(endpoint_key), true, limits).await?;
    let endpoint = transport.endpoint();
    let mut router = Router::builder(endpoint.clone()).accept(ALPN, handler);
    if let Some(coordinator) = bulk_coordinator {
        let download_coordinator = coordinator.clone();
        let bulk = BulkHandler::new(
            BulkLimits::default(),
            move |peer: EndpointId, request: Vec<u8>| {
                let coordinator = download_coordinator.clone();
                async move {
                    tokio::task::spawn_blocking(move || -> Result<Box<dyn Source>> {
                        let BulkRequest::Input { lease } =
                            serde_json::from_slice(&request).context("decode bulk request")?;
                        let worker = PublicKey(*peer.as_bytes());
                        // Authorization happens once, when the stream opens. Artifacts
                        // are immutable and content-addressed, so it is fine for the
                        // stream to finish after the lease expires or is reassigned:
                        // the receiver verifies the digest before it publishes.
                        let artifact = coordinator.authorize_input(worker, lease)?;
                        let file = coordinator.open_input(artifact)?;
                        Ok(Box::new(FileSource::new(file)?))
                    })
                    .await
                    .context("join bulk request")?
                }
            },
        )?;
        let upload = UploadHandler::new(
            BulkLimits::default(),
            move |peer: EndpointId, request: Vec<u8>, size: u64| {
                let coordinator = coordinator.clone();
                async move {
                    tokio::task::spawn_blocking(move || -> Result<Box<dyn UploadSink>> {
                        let UploadRequest { result } = serde_json::from_slice(&request)
                            .context("decode result upload request")?;
                        let worker = PublicKey(*peer.as_bytes());
                        Ok(Box::new(
                            coordinator.begin_output_upload(worker, result, size)?,
                        ))
                    })
                    .await
                    .context("join result upload request")?
                }
            },
        )?;
        router = router.accept(BULK_ALPN, bulk).accept(UPLOAD_ALPN, upload);
    }
    let router = router.spawn();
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

impl Fetch {
    pub(crate) async fn run(self) -> Result<()> {
        let reader = self.connect(None).await?;
        let catalog = reader.fetch().await;
        let shutdown = reader.transport.shutdown().await;
        let catalog = catalog?;
        shutdown?;
        print_json(&catalog)
    }

    pub(crate) async fn connect(self, key: Option<SecretKey>) -> Result<Reader> {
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
        Ok(Reader {
            transport: self.network.bind(key, false, Limits::default()).await?,
            publisher,
            project_key: self.project_key,
            replay: Arc::new(ReplayGuard::open(self.replay_state)),
        })
    }
}

pub(crate) struct Reader {
    pub transport: Transport,
    pub publisher: EndpointAddr,
    project_key: PublicKey,
    replay: Arc<ReplayGuard>,
}

impl Reader {
    pub(crate) async fn fetch(&self) -> Result<SignedProject> {
        project::fetch(
            &self.transport,
            self.publisher.clone(),
            self.project_key,
            self.replay.clone(),
        )
        .await
    }
}

pub(crate) fn run(future: impl Future<Output = Result<()>>) -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(future)
}
