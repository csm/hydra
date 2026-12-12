use serde::{Deserialize, Serialize};
use std::{
    error::Error,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use veilid_core::{
    CRYPTO_KIND_VLD0, DHTSchema, PublicKey, RecordKey, Signature, Target, VeilidAPIError,
    VeilidConfig, VeilidUpdate, api_startup,
};

// Do not print arbitrary API error strings: they can contain route or network identifiers.
fn error_kind(error: &VeilidAPIError) -> &'static str {
    match error {
        VeilidAPIError::TryAgain { message } if message == "allocated route failed to test" => {
            "route_test_failed"
        }
        VeilidAPIError::TryAgain { message }
            if message == "allocated route could not be tested" =>
        {
            "route_test_unavailable"
        }
        VeilidAPIError::TryAgain { .. } => "try_again",
        VeilidAPIError::Timeout => "timeout",
        VeilidAPIError::NoConnection { .. } => "no_connection",
        VeilidAPIError::InvalidTarget { .. } => "invalid_target",
        VeilidAPIError::NotInitialized => "not_initialized",
        VeilidAPIError::Shutdown => "shutdown",
        _ => "other",
    }
}

// Private configuration is read from a file, so the network password is not in argv.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrivateConfig {
    network_key_password: String,
    bootstrap_keys: Vec<String>,
    bootstrap_records: Vec<String>,
    tcp_public_address: Option<String>,
    udp_public_address: Option<String>,
}

fn public_socket(value: &str) -> Result<SocketAddr, &'static str> {
    let address: SocketAddr = value.parse().map_err(|_| "invalid public address")?;
    let valid = match address.ip() {
        IpAddr::V4(ip) => {
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_broadcast())
        }
        IpAddr::V6(ip) => {
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_unique_local()
                || ip.is_unicast_link_local())
        }
    };
    if !valid || address.port() == 0 {
        return Err("invalid public address");
    }
    Ok(address)
}

fn apply_private_config(
    config: &mut VeilidConfig,
    private: PrivateConfig,
) -> Result<(), &'static str> {
    if private.network_key_password.trim().is_empty()
        || private.bootstrap_keys.is_empty()
        || private.bootstrap_records.is_empty()
    {
        return Err("private configuration requires a password, bootstrap keys and records");
    }
    let keys: Vec<PublicKey> = private
        .bootstrap_keys
        .iter()
        .map(|key| key.parse())
        .collect::<Result<_, _>>()
        .map_err(|_| "invalid bootstrap key")?;
    // Upstream verifies the signature and resolves the dial information during bootstrap.
    // Check the record envelope here so malformed input cannot select the public defaults.
    for record in &private.bootstrap_records {
        let fields: Vec<_> = record.split('|').collect();
        if fields.len() < 7
            || fields[0] != "1"
            || fields[1].is_empty()
            || fields[2]
                .split(',')
                .any(|key| key.parse::<PublicKey>().is_err())
            || fields[3].is_empty()
            || fields[4].is_empty()
            || fields[5].parse::<u64>().is_err()
            || fields
                .last()
                .and_then(|s| s.parse::<Signature>().ok())
                .is_none()
        {
            return Err("invalid signed bootstrap record");
        }
    }
    let tcp = private
        .tcp_public_address
        .as_deref()
        .map(public_socket)
        .transpose()?;
    let udp = private
        .udp_public_address
        .as_deref()
        .map(public_socket)
        .transpose()?;
    config.network.network_key_password = Some(private.network_key_password);
    config.network.protocol.ws.connect = false;
    config.network.protocol.ws.listen = false;
    config.network.routing_table.bootstrap.clear();
    config.network.routing_table.bootstrap_keys = keys;
    config.network.routing_table.bootstrap_records = private.bootstrap_records;
    config.network.upnp = false;
    if let Some(address) = tcp {
        config.network.protocol.tcp.public_address = Some(address.to_string());
        config.network.protocol.tcp.listen_address = SocketAddr::new(
            if address.is_ipv4() {
                IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
            } else {
                IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
            },
            address.port(),
        )
        .to_string();
    }
    if let Some(address) = udp {
        config.network.protocol.udp.public_address = Some(address.to_string());
        config.network.protocol.udp.listen_address = SocketAddr::new(
            if address.is_ipv4() {
                IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
            } else {
                IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
            },
            address.port(),
        )
        .to_string();
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    version: u8,
    counter: u64,
    published_ms: u128,
    route: Vec<u8>,
}

fn parse_payload(data: &[u8]) -> Result<Payload, &'static str> {
    if data.len() > 8192 {
        return Err("payload too large");
    }
    let p: Payload = serde_json::from_slice(data).map_err(|_| "invalid payload")?;
    if p.version != 1 || p.route.is_empty() || p.route.len() > 4096 {
        return Err("unsupported version or invalid route");
    }
    Ok(p)
}

fn call_token(message: &[u8]) -> Option<&str> {
    if message.len() > 128 {
        return None;
    }
    let token = message.strip_prefix(b"hydra-spike-v1:")?;
    if token.is_empty() || !token.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(token).ok()
}

fn timestamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn event(message: &str) {
    println!("{} {message}", timestamp());
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    let positional_len =
        if args.get(args.len().saturating_sub(2)).map(String::as_str) == Some("--private-config") {
            args.len() - 2
        } else {
            args.len()
        };
    if positional_len < 3
        || (args[1] != "publish" && args[1] != "watch" && args[1] != "attach")
        || (args[1] == "watch" && positional_len != 4)
        || ((args[1] == "publish" || args[1] == "attach") && positional_len != 3)
        || (args[1] == "attach" && positional_len == args.len())
    {
        eprintln!(
            "Usage: hydra-veilid-spike publish STORAGE_DIR [--private-config PATH] | watch STORAGE_DIR RECORD_KEY [--private-config PATH] | attach STORAGE_DIR --private-config PATH"
        );
        std::process::exit(2);
    }
    let watch_key: Option<RecordKey> = if args[1] == "watch" {
        Some(args[3].parse()?)
    } else {
        None
    };
    let storage = std::fs::canonicalize(&args[2])
        .map_err(|e| format!("storage directory must already exist: {e}"))?;
    let mut config = VeilidConfig::new(
        "hydra_veilid_spike",
        "hydra",
        "org",
        Some(storage.to_str().ok_or("invalid storage path")?),
        None,
    );
    if positional_len != args.len() {
        let bytes = std::fs::read(&args[positional_len + 1])
            .map_err(|_| "cannot read private configuration")?;
        let private: PrivateConfig =
            serde_json::from_slice(&bytes).map_err(|_| "invalid private configuration JSON")?;
        apply_private_config(&mut config, private)?;
        event("network_mode=private_keyed");
    }
    // This throwaway experiment must not touch the system keychain.
    config.protected_store.always_use_insecure_storage = true;
    let (call_tx, mut call_rx) = tokio::sync::mpsc::channel(32);
    let callback = Arc::new(move |update| match update {
        VeilidUpdate::Attachment(a) => event(&format!(
            "attachment state={:?} public_ready={} local_ready={}",
            a.state, a.public_internet_ready, a.local_network_ready
        )),
        VeilidUpdate::ValueChange(v) => {
            let seq = v.value.as_ref().map(|value| value.seq().to_string());
            let counter = v
                .value
                .as_ref()
                .and_then(|value| parse_payload(value.data()).ok())
                .map(|p| p.counter);
            event(&format!(
                "watch_callback key={} remaining={} dead={} seq={seq:?} counter={counter:?}",
                v.key,
                v.count,
                v.count == 0 || v.subkeys.is_empty()
            ));
        }
        VeilidUpdate::AppCall(c) => {
            if let Err(error) = call_tx.try_send((c, timestamp(), Instant::now())) {
                let (call, _, _) = error.into_inner();
                match call_token(call.message()) {
                    Some(call_id) => event(&format!(
                        "app_call dropped: responder queue full call_id={call_id}"
                    )),
                    None => event("app_call dropped: responder queue full"),
                }
            }
        }
        VeilidUpdate::RouteChange(r) => event(&format!(
            "route_change dead_local={} dead_remote={}",
            r.dead_routes.len(),
            r.dead_remote_routes.len()
        )),
        _ => {}
    });
    let api = api_startup(callback, config).await?;
    let reply_api = api.clone();
    let responder = tokio::spawn(async move {
        while let Some((call, received_ms, queued_at)) = call_rx.recv().await {
            if call.route_id().is_none() {
                event("app_call rejected reason=not_private_route");
                continue;
            }
            if call.message().len() > 128 {
                event("app_call rejected reason=oversize");
                continue;
            }
            let msg = call.message();
            let Some(token) = msg.strip_prefix(b"hydra-spike-v1:") else {
                event("app_call rejected reason=prefix");
                continue;
            };
            if token.is_empty() || !token.iter().all(u8::is_ascii_digit) {
                event("app_call rejected reason=token");
                continue;
            }
            let call_id = std::str::from_utf8(token).expect("ASCII digits are valid UTF-8");
            event(&format!(
                "app_call received call_id={call_id} callback_ms={received_ms} queue_ms={}",
                queued_at.elapsed().as_millis()
            ));
            let start = Instant::now();
            match reply_api.app_call_reply(call.id(), msg.to_vec()).await {
                Ok(()) => event(&format!(
                    "reply submitted call_id={call_id} elapsed_ms={}",
                    start.elapsed().as_millis()
                )),
                Err(e) => event(&format!(
                    "reply error_kind={} call_id={call_id} elapsed_ms={}",
                    error_kind(&e),
                    start.elapsed().as_millis()
                )),
            }
        }
    });
    let result = async {
        api.attach().await?;
        let start = Instant::now();
        loop {
            let state = api.get_state().await?;
            if state.attachment.public_internet_ready {
                event(&format!("attachment_peers count={}", state.network.peers.len()));
                break;
            }
            if start.elapsed() > Duration::from_secs(120) {
                event(&format!("attachment_timeout peers={}", state.network.peers.len()));
                return Err("timed out waiting for public internet attachment".into());
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        event(&format!("public_ready elapsed_ms={}", start.elapsed().as_millis()));
        if args[1] == "attach" {
            tokio::signal::ctrl_c().await?;
            return Ok(());
        }
        let rc = api.routing_context()?;
        if args[1] == "publish" {
            event("private_route_create started");
            let start = Instant::now();
            let route = match api.new_private_route().await {
                Ok(route) => {
                    event(&format!("private_route_create succeeded elapsed_ms={}", start.elapsed().as_millis()));
                    route
                }
                Err(e) => {
                    event(&format!("private_route_create error_kind={} elapsed_ms={}", error_kind(&e), start.elapsed().as_millis()));
                    return Err("private route creation failed".into());
                }
            };
            let record = rc.create_dht_record(CRYPTO_KIND_VLD0, DHTSchema::dflt(1)?, None).await?;
            let key = record.key();
            event(&format!("record_key={key}"));
            let mut counter = 0u64;
            loop {
                let payload = Payload { version: 1, counter, published_ms: timestamp(), route: route.blob.clone() };
                let result = rc.set_dht_value(key.clone(), 0, serde_json::to_vec(&payload)?, None).await?;
                event(&format!("published counter={counter} conflict={}", result.is_some()));
                counter += 1;
                tokio::select! { _ = tokio::signal::ctrl_c() => break, _ = tokio::time::sleep(Duration::from_secs(15)) => {} }
            }
            rc.close_dht_record(key).await?;
            api.release_private_route(route.route_id)?;
        } else {
            let key = watch_key.expect("watch key parsed before startup");
            let start = Instant::now();
            loop {
                match rc.open_dht_record(key.clone(), None, None).await {
                    Ok(_) => break,
                    Err(e) => event(&format!("open_retry error_kind={}", error_kind(&e))),
                }
                tokio::select! { _ = tokio::signal::ctrl_c() => return Ok(()), _ = tokio::time::sleep(Duration::from_secs(5)) => {} }
            }
            event(&format!("opened elapsed_ms={}", start.elapsed().as_millis()));
            let active = rc.watch_dht_values(key.clone(), None, None, None).await?;
            event(&format!("watch_requested local_active={active} (remote installation is asynchronous)"));
            loop {
                match rc.get_dht_value(key.clone(), 0, true).await {
                    Ok(Some(value)) => {
                        match parse_payload(value.data()) {
                            Ok(payload) => {
                                event(&format!("refresh seq={} counter={} published_ms={}", value.seq(), payload.counter, payload.published_ms));
                                match api.import_remote_private_route(payload.route) {
                                    Ok(route) => {
                                        event("route_import succeeded");
                                        let call_id = timestamp();
                                        let msg = format!("hydra-spike-v1:{call_id}").into_bytes();
                                        let start = Instant::now();
                                        event(&format!("app_call started call_id={call_id}"));
                                        match rc.app_call(Target::RouteId(route.clone()), msg.clone()).await {
                                            Ok(reply) if reply == msg => {
                                                event(&format!("app_call acknowledged call_id={call_id} request_bytes={} rtt_ms={}",
                                                    msg.len(), start.elapsed().as_millis()));
                                            }
                                            Ok(_) => event(&format!("app_call invalid response call_id={call_id} elapsed_ms={}", start.elapsed().as_millis())),
                                            Err(e) => event(&format!("app_call error_kind={} call_id={call_id} elapsed_ms={}", error_kind(&e), start.elapsed().as_millis())),
                                        }
                                        match api.release_private_route(route) {
                                            Ok(()) => event(&format!("route release succeeded call_id={call_id}")),
                                            Err(e) => event(&format!("route release error_kind={} call_id={call_id}", error_kind(&e))),
                                        }
                                    }
                                    Err(e) => event(&format!("route import error_kind={}", error_kind(&e))),
                                }
                            }
                            Err(e) => event(&format!("refresh rejected: {e}")),
                        }
                    }
                    Ok(None) => event("refresh empty"),
                    Err(e) => event(&format!("refresh error_kind={}", error_kind(&e))),
                }
                tokio::select! { _ = tokio::signal::ctrl_c() => break, _ = tokio::time::sleep(Duration::from_secs(20)) => {} }
            }
            rc.close_dht_record(key).await?;
        }
        Ok::<(), Box<dyn Error>>(())
    }.await;
    responder.abort();
    api.shutdown().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_config_rejects_incomplete_and_malformed_inputs() {
        let mut config = VeilidConfig::new("probe", "hydra", "org", None, None);
        let incomplete = PrivateConfig {
            network_key_password: "secret".into(),
            bootstrap_keys: vec![],
            bootstrap_records: vec![],
            tcp_public_address: None,
            udp_public_address: None,
        };
        assert!(apply_private_config(&mut config, incomplete).is_err());
        assert!(
            serde_json::from_str::<PrivateConfig>(r#"{"network_key_password":"secret"}"#).is_err()
        );
        assert!(public_socket("127.0.0.1:5150").is_err());
        assert!(public_socket("8.8.8.8:0").is_err());
        assert!(public_socket("8.8.8.8:5150").is_ok());
    }

    #[test]
    fn call_token_only_accepts_bounded_synthetic_tokens() {
        assert_eq!(call_token(b"hydra-spike-v1:123"), Some("123"));
        assert_eq!(call_token(b"hydra-spike-v1:"), None);
        assert_eq!(call_token(b"hydra-spike-v1:12x"), None);
        assert_eq!(call_token(b"other:123"), None);
        assert_eq!(call_token(&[b'1'; 129]), None);
    }

    #[test]
    fn route_test_errors_are_classified_without_exposing_details() {
        assert_eq!(
            error_kind(&VeilidAPIError::try_again("allocated route failed to test")),
            "route_test_failed"
        );
        assert_eq!(
            error_kind(&VeilidAPIError::try_again(
                "allocated route could not be tested"
            )),
            "route_test_unavailable"
        );
        assert_eq!(
            error_kind(&VeilidAPIError::try_again("sensitive detail")),
            "try_again"
        );
    }

    #[test]
    fn payload_validation_rejects_untrusted_data() {
        let valid = serde_json::to_vec(&Payload {
            version: 1,
            counter: 7,
            published_ms: 1,
            route: vec![1, 2],
        })
        .unwrap();
        assert_eq!(parse_payload(&valid).unwrap().counter, 7);
        assert!(
            parse_payload(br#"{"version":2,"counter":0,"published_ms":1,"route":[1]}"#).is_err()
        );
        assert!(
            parse_payload(br#"{"version":1,"counter":0,"published_ms":1,"route":[]}"#).is_err()
        );
        assert!(parse_payload(&vec![b' '; 8193]).is_err());
    }
}
