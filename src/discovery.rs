use std::{
    fs::File,
    future::Future,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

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

use crate::{coordinator::Coordinator, print_json, read_key, remote, replication};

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
    /// Allow n0 public relay or lookup URLs. Use only for synthetic control runs (operator policy rule 1).
    #[arg(long, conflicts_with = "loopback")]
    allow_public_services: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum PathPolicy {
    Any,
    RelayOnly,
}

/// Domains that cover the n0 public services. n0 owns all of `iroh.link`.
/// In iroh 1.5.0, every n0 default host is under this domain: the relay hostnames
/// (`*_RELAY_HOSTNAME` in `src/defaults.rs`, production and staging) and
/// `N0_DNS_PKARR_RELAY_PROD` and `N0_DNS_PKARR_RELAY_STAGING` in
/// `src/address_lookup/pkarr.rs`.
const N0_PUBLIC_DOMAINS: &[&str] = &["iroh.link"];

/// Returns true when the URL host is an n0 public service domain or a subdomain of one.
/// Matching ignores case and a trailing dot. IP literals never match.
fn n0_public_service(url: &Url) -> bool {
    if matches!(url.host(), Some(url::Host::Ipv4(_) | url::Host::Ipv6(_))) {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    N0_PUBLIC_DOMAINS.iter().any(|domain| {
        host == *domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

impl NetworkOptions {
    async fn bind(
        self,
        key: Option<SecretKey>,
        publish: bool,
        resolve: bool,
        limits: Limits,
    ) -> Result<Transport> {
        let mut used_public_service = false;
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
            if n0_public_service(url) {
                ensure!(
                    self.allow_public_services,
                    "{url} is an n0 public service. Operator policy allows n0 public services only for synthetic control runs. Pass --allow-public-services to use it for one."
                );
                used_public_service = true;
            }
        }
        if used_public_service {
            eprintln!(
                "warning: using an n0 public service for a synthetic control run (operator policy rule 1)"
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
                    lookups.add(
                        PkarrPublisher::builder(url.clone()).addr_filter(AddrFilter::relay_only()),
                    );
                }
                if resolve {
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
        let key = server_key(&self.endpoint_key_file, self.project_key)?;
        let loopback = self.network.loopback;
        let transport = self
            .network
            .bind(Some(key), true, false, Limits::default())
            .await?;
        serve(&transport, loopback, self.project_key, catalog, None).await
    }
}

fn server_key(path: &Path, project: PublicKey) -> Result<SecretKey> {
    let key = SecretKey::from_bytes(&read_key(path)?.to_bytes());
    ensure!(
        key.public().as_bytes() != &project.0,
        "use a separate key for the endpoint"
    );
    Ok(key)
}

pub(crate) async fn serve_coordinator(
    network: NetworkOptions,
    endpoint_key_file: PathBuf,
    project_key: PublicKey,
    root: PathBuf,
    max_output_bytes: u64,
    standby_loopback_peer: Option<SocketAddr>,
) -> Result<()> {
    let key = server_key(&endpoint_key_file, project_key)?;
    let local = PublicKey(*key.public().as_bytes());
    let (coordinator, catalog, authority) = tokio::task::spawn_blocking(move || {
        Coordinator::open_for_serving(&root, project_key, local, false)
    })
    .await
    .context("join active coordinator verification")??;
    let mut coordinator = coordinator.with_max_output_bytes(max_output_bytes);
    let loopback = network.loopback;
    let standby = authority
        .as_ref()
        .and_then(|signed| signed.authority.standby);
    ensure!(
        standby_loopback_peer.is_some() == (loopback && standby.is_some()),
        "replicated loopback serving requires --standby-loopback-peer"
    );
    let limits = if standby.is_some() {
        replication::limits()
    } else {
        Limits::default()
    };
    let transport = Arc::new(
        network
            .bind(Some(key), true, standby.is_some(), limits)
            .await?,
    );
    if let Some(authority) = &authority
        && let Some(standby) = standby
    {
        let authority = &authority.authority;
        let mut peer = EndpointAddr::new(EndpointId::from_bytes(&standby.0)?);
        if let Some(addr) = standby_loopback_peer {
            ensure!(
                addr.ip().is_loopback() && addr.port() != 0,
                "standby must use a loopback socket with a port"
            );
            peer = peer.with_ip_addr(addr);
        }
        coordinator.attach_standby(replication::Link::new(
            Arc::clone(&transport),
            peer,
            authority.project,
            authority.generation,
            authority.epoch,
            #[cfg(debug_assertions)]
            loopback,
        ));
    } else if let Some(authority) = authority {
        eprintln!(
            "coordinator durability=single-copy epoch={}",
            authority.authority.epoch
        );
    }
    serve(
        &transport,
        loopback,
        project_key,
        catalog,
        Some(Arc::new(coordinator)),
    )
    .await
}

pub(crate) async fn serve_standby(
    network: NetworkOptions,
    endpoint_key_file: PathBuf,
    project_key: PublicKey,
    root: PathBuf,
    max_output_bytes: u64,
) -> Result<()> {
    let key = server_key(&endpoint_key_file, project_key)?;
    let local = PublicKey(*key.public().as_bytes());
    let (coordinator, _, _) = tokio::task::spawn_blocking(move || {
        Coordinator::open_for_serving(&root, project_key, local, true)
    })
    .await
    .context("join standby coordinator verification")??;
    let coordinator = Arc::new(coordinator.with_max_output_bytes(max_output_bytes));
    let loopback = network.loopback;
    let limits = replication::limits();
    let transport = network.bind(Some(key), true, false, limits).await?;
    let rpc_coordinator = coordinator.clone();
    let handler = RpcHandler::new(limits, move |peer, request: Vec<u8>| {
        let coordinator = rpc_coordinator.clone();
        async move {
            ensure!(
                request.first() == Some(&replication::OPERATION),
                "unknown standby request"
            );
            tokio::task::spawn_blocking(move || {
                replication::respond(&coordinator, local, peer, &request[1..])
            })
            .await
            .context("join standby request")?
        }
    })?;
    let upload = UploadHandler::new(
        BulkLimits::default(),
        move |peer, request: Vec<u8>, size| {
            let coordinator = coordinator.clone();
            async move {
                ensure!(
                    request.first() == Some(&replication::OPERATION),
                    "unknown standby upload"
                );
                tokio::task::spawn_blocking(move || {
                    replication::upload(&coordinator, local, peer, &request[1..], size)
                })
                .await
                .context("join standby upload")?
            }
        },
    )?;
    let router = Router::builder(transport.endpoint().clone())
        .accept(ALPN, handler)
        .accept(UPLOAD_ALPN, upload)
        .spawn();
    advertise_and_wait(router, loopback, limits).await
}

async fn serve(
    transport: &Transport,
    loopback: bool,
    project_key: PublicKey,
    catalog: SignedProject,
    coordinator: Option<Arc<Coordinator>>,
) -> Result<()> {
    let limits = Limits::default();
    let catalog = Catalog::new(project_key, &catalog, limits.max_response_bytes)?;
    let bulk_coordinator = coordinator.clone();
    let handler = RpcHandler::new(limits, move |peer, request: Vec<u8>| {
        let catalog = catalog.clone();
        let coordinator = coordinator.clone();
        async move {
            if request.first() == Some(&remote::AUTHORITY_OPERATION) {
                ensure!(request[1..] == project_key.0, "unknown authority project");
                let coordinator =
                    coordinator.context("authority is unavailable on this publisher")?;
                tokio::task::spawn_blocking(move || {
                    Ok(serde_json::to_vec(&coordinator.current_authority()?)?)
                })
                .await
                .context("join authority request")?
            } else if request.first() == Some(&remote::WORK_OPERATION) {
                let coordinator =
                    coordinator.context("work RPC is unavailable on this publisher")?;
                tokio::task::spawn_blocking(move || {
                    remote::respond(&coordinator, peer, &request[1..])
                })
                .await
                .context("join coordinator request")?
            } else {
                let response = catalog.respond(&request)?;
                if let Some(coordinator) = coordinator {
                    tokio::task::spawn_blocking(move || coordinator.current_authority())
                        .await
                        .context("join catalog authority check")??;
                }
                Ok(response)
            }
        }
    })?;
    let mut router = Router::builder(transport.endpoint().clone()).accept(ALPN, handler);
    if let Some(coordinator) = bulk_coordinator {
        let download_coordinator = coordinator.clone();
        let bulk = BulkHandler::new(
            BulkLimits::default(),
            move |peer: EndpointId, request: Vec<u8>| {
                let coordinator = download_coordinator.clone();
                async move {
                    tokio::task::spawn_blocking(move || -> Result<Box<dyn Source>> {
                        let (epoch, request) =
                            remote::decode_request(&request).context("decode bulk request")?;
                        let worker = PublicKey(*peer.as_bytes());
                        // Authorization happens once, when the stream opens. Artifacts
                        // are immutable and content-addressed, so it is fine for the
                        // stream to finish after the lease expires or is reassigned:
                        // the receiver verifies the digest before it publishes.
                        let artifact = match request {
                            BulkRequest::Input { lease } => {
                                coordinator.authorize_input(worker, lease, epoch)?
                            }
                            BulkRequest::Model {
                                project,
                                generation,
                            } => coordinator.authorize_model(worker, project, generation, epoch)?,
                        };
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
                        let (epoch, UploadRequest { result }) = remote::decode_request(&request)
                            .context("decode result upload request")?;
                        let worker = PublicKey(*peer.as_bytes());
                        Ok(Box::new(
                            coordinator.begin_output_upload(worker, result, size, epoch)?,
                        ))
                    })
                    .await
                    .context("join result upload request")?
                }
            },
        )?;
        router = router.accept(BULK_ALPN, bulk).accept(UPLOAD_ALPN, upload);
    }
    advertise_and_wait(router.spawn(), loopback, limits).await
}

async fn advertise_and_wait(router: Router, loopback: bool, limits: Limits) -> Result<()> {
    let endpoint = router.endpoint();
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
        let catalog = reader.fetch(None).await;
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
            transport: self
                .network
                .bind(key, false, true, Limits::default())
                .await?,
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
    pub(crate) fn project_key(&self) -> PublicKey {
        self.project_key
    }

    pub(crate) fn recorded_generation(&self) -> Result<Option<u64>> {
        self.replay.recorded_generation(self.project_key)
    }

    pub(crate) async fn fetch(&self, generation: Option<u64>) -> Result<SignedProject> {
        project::fetch_in_generation(
            &self.transport,
            self.publisher.clone(),
            self.project_key,
            self.replay.clone(),
            generation,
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

#[cfg(test)]
mod tests {
    use super::n0_public_service;
    use url::Url;

    fn is_n0(url: &str) -> bool {
        n0_public_service(&Url::parse(url).unwrap())
    }

    #[test]
    fn production_relays_are_n0_public_services() {
        assert!(is_n0("https://use1-1.relay.n0.iroh.link/"));
        assert!(is_n0("https://usw1-1.relay.n0.iroh.link/"));
        assert!(is_n0("https://euc1-1.relay.n0.iroh.link/"));
        assert!(is_n0("https://aps1-1.relay.n0.iroh.link/"));
    }

    #[test]
    fn staging_relays_are_n0_public_services() {
        assert!(is_n0("https://use1-1.staging-relay.n0.iroh.link/"));
        assert!(is_n0("https://euc1-1.staging-relay.n0.iroh.link/"));
    }

    #[test]
    fn pkarr_lookups_are_n0_public_services() {
        assert!(is_n0("https://dns.iroh.link/pkarr"));
        assert!(is_n0("https://staging-dns.iroh.link/pkarr"));
        assert!(is_n0("https://notdns.iroh.link/pkarr"));
    }

    #[test]
    fn host_matching_ignores_case_and_trailing_dot() {
        assert!(is_n0("https://USE1-1.Relay.N0.Iroh.Link./"));
        assert!(is_n0("https://DNS.IROH.LINK./pkarr"));
        assert!(is_n0("https://dns.iroh.link./pkarr"));
    }

    #[test]
    fn bare_iroh_link_is_an_n0_public_service() {
        assert!(is_n0("https://iroh.link/"));
    }

    #[test]
    fn lookalike_hosts_are_not_n0_public_services() {
        assert!(!is_n0("https://iroh.link.example.com/"));
        assert!(!is_n0("https://notiroh.link/"));
        assert!(!is_n0("https://n0.iroh.link.example.com/"));
        assert!(!is_n0("https://example.com/dns.iroh.link"));
        assert!(!is_n0("https://relay.example.org/"));
    }

    #[test]
    fn ip_literals_are_not_n0_public_services() {
        assert!(!is_n0("https://203.0.113.7/"));
        assert!(!is_n0("https://[2001:db8::1]/pkarr"));
    }
}
