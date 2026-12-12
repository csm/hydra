//! Bounded request/reply streams over authenticated Iroh connections.
//!
//! A failed call is never retried: the remote may have processed it already.
//! Applications must provide their own idempotency and retry semantics.
use std::{collections::HashMap, future::Future, net::SocketAddr, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use futures_lite::StreamExt;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey, TransportAddr,
    address_lookup::{
        AddrFilter, AddressLookup, AddressLookupBuilder, AddressLookupBuilderError, EndpointData,
        EndpointInfo, Error as LookupError, Item,
    },
    endpoint::{Connection, presets},
    protocol::{AcceptError, ProtocolHandler},
};
use tokio::sync::Mutex;

pub const ALPN: &[u8] = b"hydra/rpc/1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Policy {
    Any,
    RelayOnly,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_request_bytes: usize,
    pub max_response_bytes: usize,
    pub operation_timeout: Duration,
    pub shutdown_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_request_bytes: 1024 * 1024,
            max_response_bytes: 1024 * 1024,
            operation_timeout: Duration::from_secs(30),
            shutdown_timeout: Duration::from_secs(5),
        }
    }
}
impl Limits {
    fn validate(self) -> Result<()> {
        if self.max_request_bytes == 0
            || self.max_response_bytes == 0
            || self.operation_timeout.is_zero()
            || self.shutdown_timeout.is_zero()
        {
            bail!("transport limits and timeouts must be positive");
        }
        Ok(())
    }
}

pub struct Config {
    pub policy: Policy,
    /// Empty disables relays explicitly. Relay-only requires at least one relay.
    pub relays: Vec<RelayUrl>,
    pub secret_key: Option<SecretKey>,
    pub bind_addr: Option<SocketAddr>,
    pub ca_tls_config: Option<iroh::tls::CaTlsConfig>,
    pub limits: Limits,
}

/// Lookup-only configuration; each builder is initialized during endpoint binding.
pub struct LookupConfig {
    builder: Option<iroh::endpoint::Builder>,
    allowed_relays: Arc<Vec<RelayUrl>>,
    policy: Policy,
}
impl LookupConfig {
    pub fn add(&mut self, lookup: impl AddressLookupBuilder) {
        self.builder = Some(
            self.builder
                .take()
                .expect("lookup builder available")
                .address_lookup(FilteredLookupBuilder {
                    inner: lookup,
                    allowed_relays: self.allowed_relays.clone(),
                    policy: self.policy,
                }),
        );
    }
}

fn allowed_addr(addr: &TransportAddr, allowed_relays: &[RelayUrl], policy: Policy) -> bool {
    match addr {
        TransportAddr::Relay(url) => allowed_relays.contains(url),
        TransportAddr::Ip(_) => policy == Policy::Any,
        _ => false,
    }
}
pub(crate) fn filter_hint(
    mut addr: EndpointAddr,
    allowed_relays: &[RelayUrl],
    policy: Policy,
) -> EndpointAddr {
    addr.addrs
        .retain(|item| allowed_addr(item, allowed_relays, policy));
    addr
}
fn filter_item(item: Item, allowed_relays: &[RelayUrl], policy: Policy) -> Option<Item> {
    // Preserve lookup order and user metadata, as well as provenance and timestamp.
    let addresses: Vec<_> = item
        .endpoint_info()
        .addrs()
        .filter(|addr| allowed_addr(addr, allowed_relays, policy))
        .cloned()
        .collect();
    if addresses.is_empty() {
        return None;
    }
    let mut data = EndpointData::new(addresses);
    data.set_user_data(item.user_data());
    Some(Item::new(
        EndpointInfo::from_parts(item.endpoint_id(), data),
        item.provenance(),
        item.last_updated(),
    ))
}
#[derive(Debug)]
struct FilteredLookupBuilder<B> {
    inner: B,
    allowed_relays: Arc<Vec<RelayUrl>>,
    policy: Policy,
}
impl<B: AddressLookupBuilder> AddressLookupBuilder for FilteredLookupBuilder<B> {
    fn into_address_lookup(
        self,
        endpoint: &Endpoint,
    ) -> std::result::Result<impl AddressLookup, AddressLookupBuilderError> {
        Ok(FilteredLookup {
            inner: self.inner.into_address_lookup(endpoint)?,
            allowed_relays: self.allowed_relays,
            policy: self.policy,
        })
    }
}
#[derive(Debug)]
struct FilteredLookup<L> {
    inner: L,
    allowed_relays: Arc<Vec<RelayUrl>>,
    policy: Policy,
}
impl<L: AddressLookup> AddressLookup for FilteredLookup<L> {
    fn publish(&self, data: &EndpointData) {
        self.inner.publish(data);
    }
    fn resolve(
        &self,
        endpoint_id: EndpointId,
    ) -> Option<futures_lite::stream::Boxed<std::result::Result<Item, LookupError>>> {
        let allowed_relays = self.allowed_relays.clone();
        let policy = self.policy;
        self.inner.resolve(endpoint_id).map(|stream| {
            Box::pin(stream.filter_map(move |result| match result {
                Ok(item) => filter_item(item, &allowed_relays, policy).map(Ok),
                Err(error) => Some(Err(error)),
            })) as _
        })
    }
}

pub struct Transport {
    endpoint: Endpoint,
    limits: Limits,
    pub(crate) allowed_relays: Arc<Vec<RelayUrl>>,
    pub(crate) policy: Policy,
    pub(crate) bulk_limits: crate::bulk::BulkLimits,
    // Bulk uses its own ALPN, so it caches its own connection per peer. The
    // slot is locked only while obtaining a connection, never during transfer.
    pub(crate) bulk_connections: Mutex<HashMap<EndpointId, Arc<Mutex<Option<Connection>>>>>,
    pub(crate) upload_connections: Mutex<HashMap<EndpointId, Arc<Mutex<Option<Connection>>>>>,
    // Calls to different peers do not share a lock while doing network I/O.
    connections: Mutex<HashMap<EndpointId, Arc<Mutex<Option<Connection>>>>>,
}
impl Transport {
    /// The callback configures lookup services on an otherwise cleared builder.
    /// It must not configure other transports or relax the configured policy.
    pub async fn bind<F>(config: Config, configure_lookup: F) -> Result<Self>
    where
        F: FnOnce(&mut LookupConfig),
    {
        config.limits.validate()?;
        if config.policy == Policy::RelayOnly && config.relays.is_empty() {
            bail!("relay-only requires a custom relay");
        }
        let mut builder = Endpoint::builder(presets::Minimal).clear_address_lookup();
        if let Some(key) = config.secret_key {
            builder = builder.secret_key(key);
        }
        if let Some(ca) = config.ca_tls_config {
            builder = builder.ca_tls_config(ca);
        }
        if let Some(addr) = config.bind_addr {
            builder = builder.clear_ip_transports().bind_addr(addr)?;
        }
        let allowed_relays = Arc::new(config.relays);
        let mut lookups = LookupConfig {
            builder: Some(builder),
            allowed_relays: allowed_relays.clone(),
            policy: config.policy,
        };
        configure_lookup(&mut lookups);
        builder = lookups.builder.expect("lookup builder available");
        builder = builder.relay_mode(if allowed_relays.is_empty() {
            RelayMode::Disabled
        } else {
            RelayMode::custom(allowed_relays.iter().cloned())
        });
        if config.policy == Policy::RelayOnly {
            builder = builder
                .clear_ip_transports()
                .addr_filter(AddrFilter::relay_only());
        }
        let endpoint = tokio::time::timeout(config.limits.operation_timeout, builder.bind())
            .await
            .context("endpoint bind timed out")??;
        Ok(Self {
            endpoint,
            limits: config.limits,
            allowed_relays,
            policy: config.policy,
            connections: Mutex::new(HashMap::new()),
            bulk_limits: Default::default(),
            bulk_connections: Mutex::new(HashMap::new()),
            upload_connections: Mutex::new(HashMap::new()),
        })
    }
    /// Access the endpoint for routing and diagnostics. Protocols that dial
    /// directly or register their own lookups bypass Hydra's relay URL filter.
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }
    pub async fn call(&self, peer: EndpointAddr, request: &[u8]) -> Result<Vec<u8>> {
        if request.len() > self.limits.max_request_bytes {
            bail!("request exceeds transport limit");
        }
        let peer = filter_hint(peer, &self.allowed_relays, self.policy);
        let deadline = tokio::time::Instant::now() + self.limits.operation_timeout;
        let slot = {
            let mut slots = tokio::time::timeout_at(deadline, self.connections.lock())
                .await
                .context("waiting for connection table timed out")?;
            slots.entry(peer.id).or_default().clone()
        };
        let mut connection = tokio::time::timeout_at(deadline, slot.lock())
            .await
            .context("waiting for peer connection timed out")?;
        let result = tokio::time::timeout_at(deadline, async {
            if connection
                .as_ref()
                .is_some_and(|c| c.close_reason().is_some())
            {
                *connection = None;
            }
            if connection.is_none() {
                *connection = Some(self.endpoint.connect(peer, ALPN).await.context("connect")?);
            }
            let conn = connection.as_ref().expect("connection inserted");
            let (mut send, mut recv) = conn.open_bi().await.context("open request stream")?;
            send.write_all(request).await.context("send request")?;
            send.finish().context("finish request")?;
            recv.read_to_end(self.limits.max_response_bytes)
                .await
                .context("receive response")
        })
        .await
        .context("request timed out")
        .and_then(|result| result);
        if result.is_err() {
            *connection = None;
        }
        result
    }
    pub async fn shutdown(&self) -> Result<()> {
        tokio::time::timeout(self.limits.shutdown_timeout, self.endpoint.close())
            .await
            .context("endpoint shutdown timed out")?;
        Ok(())
    }
}

/// A router protocol handler. Each connection serves streams sequentially, with
/// an independent deadline on reading, processing, and writing each request.
pub struct RpcHandler<F> {
    limits: Limits,
    handler: Arc<F>,
}
impl<F> std::fmt::Debug for RpcHandler<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RpcHandler")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}
impl<F> RpcHandler<F> {
    pub fn new(limits: Limits, handler: F) -> Result<Self> {
        limits.validate()?;
        Ok(Self {
            limits,
            handler: Arc::new(handler),
        })
    }
}
impl<F, Fut> ProtocolHandler for RpcHandler<F>
where
    F: Fn(EndpointId, Vec<u8>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<u8>>> + Send + 'static,
{
    async fn accept(&self, conn: Connection) -> std::result::Result<(), AcceptError> {
        loop {
            let (mut send, mut recv) = match conn.accept_bi().await {
                Ok(streams) => streams,
                Err(_) => return Ok(()),
            };
            let work = async {
                let request = recv.read_to_end(self.limits.max_request_bytes).await?;
                let response = (self.handler)(conn.remote_id(), request).await?;
                if response.len() > self.limits.max_response_bytes {
                    bail!("response exceeds transport limit");
                }
                send.write_all(&response).await?;
                send.finish()?;
                Ok::<_, anyhow::Error>(())
            };
            if !matches!(
                tokio::time::timeout(self.limits.operation_timeout, work).await,
                Ok(Ok(()))
            ) {
                conn.close(1u32.into(), b"request failed");
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::protocol::Router;

    fn config(key: Option<SecretKey>) -> Config {
        Config {
            policy: Policy::Any,
            relays: vec![],
            secret_key: key,
            bind_addr: Some("127.0.0.1:0".parse().unwrap()),
            ca_tls_config: None,
            limits: Limits {
                operation_timeout: Duration::from_secs(3),
                ..Limits::default()
            },
        }
    }
    async fn make_server(key: Option<SecretKey>) -> (Transport, Router) {
        let transport = Transport::bind(config(key), |_| {}).await.unwrap();
        let handler = RpcHandler::new(Limits::default(), |_, request: Vec<u8>| async move {
            if request == b"slow" {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Ok(request)
        })
        .unwrap();
        let router = Router::builder(transport.endpoint().clone())
            .accept(ALPN, handler)
            .spawn();
        (transport, router)
    }
    async fn addr(t: &Transport) -> EndpointAddr {
        // Address publication is asynchronous even for the loopback socket.
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let addr = t.endpoint().addr();
                if !addr.addrs.is_empty() {
                    break addr;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }
    #[tokio::test]
    async fn filters_unapproved_relay_hints_and_lookup_results() {
        use iroh::address_lookup::MemoryLookup;
        let allowed: RelayUrl = "https://allowed.example".parse().unwrap();
        let denied: RelayUrl = "https://unapproved.example".parse().unwrap();
        let id = SecretKey::generate().public();
        let ip = "127.0.0.1:12345".parse().unwrap();
        let hint = EndpointAddr::new(id)
            .with_relay_url(allowed.clone())
            .with_relay_url(denied.clone())
            .with_ip_addr(ip);
        let filtered = filter_hint(hint.clone(), std::slice::from_ref(&allowed), Policy::Any);
        assert_eq!(filtered.relay_urls().collect::<Vec<_>>(), vec![&allowed]);
        assert_eq!(filtered.ip_addrs().copied().collect::<Vec<_>>(), vec![ip]);
        let filtered = filter_hint(
            hint.clone(),
            std::slice::from_ref(&allowed),
            Policy::RelayOnly,
        );
        assert_eq!(filtered.relay_urls().collect::<Vec<_>>(), vec![&allowed]);
        assert_eq!(filtered.ip_addrs().count(), 0);
        let lookup = MemoryLookup::new();
        lookup.add_endpoint_info(hint);
        let filtered = FilteredLookup {
            inner: lookup,
            allowed_relays: Arc::new(vec![allowed.clone()]),
            policy: Policy::Any,
        };
        let result = filtered.resolve(id).unwrap().next().await.unwrap().unwrap();
        assert_eq!(result.relay_urls().collect::<Vec<_>>(), vec![&allowed]);
        assert_eq!(result.ip_addrs().copied().collect::<Vec<_>>(), vec![ip]);
        let denied_only = MemoryLookup::new();
        denied_only.add_endpoint_info(EndpointAddr::new(id).with_relay_url(denied));
        let filtered = FilteredLookup {
            inner: denied_only,
            allowed_relays: Arc::new(vec![allowed]),
            policy: Policy::RelayOnly,
        };
        assert!(filtered.resolve(id).unwrap().next().await.is_none());
    }
    #[tokio::test]
    async fn reuses_connection_and_reconnects_after_restart() {
        let key = SecretKey::generate();
        let (server, router) = make_server(Some(key.clone())).await;
        let client = Transport::bind(config(None), |_| {}).await.unwrap();
        let first_addr = addr(&server).await;
        assert_eq!(
            client.call(first_addr.clone(), b"one").await.unwrap(),
            b"one"
        );
        let slot = client
            .connections
            .lock()
            .await
            .get(&first_addr.id)
            .unwrap()
            .clone();
        let first = slot.lock().await.as_ref().unwrap().stable_id();
        assert_eq!(
            client.call(first_addr.clone(), b"two").await.unwrap(),
            b"two"
        );
        assert_eq!(slot.lock().await.as_ref().unwrap().stable_id(), first);
        router.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        let (server2, router2) = make_server(Some(key)).await;
        let next_addr = addr(&server2).await;
        assert_eq!(first_addr.id, next_addr.id);
        // A call racing connection closure can fail; only a new caller retries it.
        let reply = match client.call(next_addr.clone(), b"three").await {
            Ok(reply) => reply,
            Err(_) => client.call(next_addr, b"three").await.unwrap(),
        };
        assert_eq!(reply, b"three");
        router2.shutdown().await.unwrap();
        server2.shutdown().await.unwrap();
        client.shutdown().await.unwrap();
    }
    #[tokio::test]
    async fn slow_peer_does_not_block_another_peer() {
        let (slow, slow_router) = make_server(None).await;
        let (fast, fast_router) = make_server(None).await;
        let client = Arc::new(Transport::bind(config(None), |_| {}).await.unwrap());
        let slow_addr = addr(&slow).await;
        let fast_addr = addr(&fast).await;
        let task = {
            let client = client.clone();
            tokio::spawn(async move { client.call(slow_addr, b"slow").await })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        let reply = tokio::time::timeout(Duration::from_secs(1), client.call(fast_addr, b"fast"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply, b"fast");
        task.await.unwrap().unwrap();
        slow_router.shutdown().await.unwrap();
        fast_router.shutdown().await.unwrap();
        slow.shutdown().await.unwrap();
        fast.shutdown().await.unwrap();
        client.shutdown().await.unwrap();
    }
}
