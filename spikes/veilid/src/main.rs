use serde::{Deserialize, Serialize};
use std::{
    error::Error,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use veilid_core::{
    CRYPTO_KIND_VLD0, DHTSchema, RecordKey, Target, VeilidConfig, VeilidUpdate, api_startup,
};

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
    if args.len() < 3
        || (args[1] != "publish" && args[1] != "watch")
        || (args[1] == "watch" && args.len() != 4)
        || (args[1] == "publish" && args.len() != 3)
    {
        eprintln!("Usage: hydra-veilid-spike publish STORAGE_DIR | watch STORAGE_DIR RECORD_KEY");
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
            if call_tx.try_send(c).is_err() {
                event("app_call dropped: responder queue full");
            }
        }
        VeilidUpdate::RouteChange(_) => event("route_change (route may have died)"),
        _ => {}
    });
    let api = api_startup(callback, config).await?;
    let reply_api = api.clone();
    let responder = tokio::spawn(async move {
        while let Some(call) = call_rx.recv().await {
            if call.route_id().is_none() || call.message().len() > 128 {
                continue;
            }
            let msg = call.message();
            let Some(token) = msg.strip_prefix(b"hydra-spike-v1:") else {
                continue;
            };
            if token.is_empty() || !token.iter().all(u8::is_ascii_digit) {
                continue;
            }
            event("app_call received");
            if let Err(e) = reply_api.app_call_reply(call.id(), msg.to_vec()).await {
                event(&format!("reply error={e}"));
            }
        }
    });
    let result = async {
        api.attach().await?;
        let start = Instant::now();
        loop {
            if api.get_state().await?.attachment.public_internet_ready { break; }
            if start.elapsed() > Duration::from_secs(120) { return Err("timed out waiting for public internet attachment".into()); }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        event(&format!("public_ready elapsed_ms={}", start.elapsed().as_millis()));
        let rc = api.routing_context()?;
        if args[1] == "publish" {
            let route = api.new_private_route().await?;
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
                    Err(e) => event(&format!("open_retry error={e}")),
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
                                        let msg = format!("hydra-spike-v1:{}", timestamp()).into_bytes();
                                        let start = Instant::now();
                                        match rc.app_call(Target::RouteId(route.clone()), msg.clone()).await {
                                            Ok(reply) if reply == msg => {
                                                event(&format!("app_call acknowledged request_bytes={} rtt_ms={}",
                                                    msg.len(), start.elapsed().as_millis()));
                                            }
                                            Ok(_) => event("app_call invalid response"),
                                            Err(e) => event(&format!("app_call error={e}")),
                                        }
                                        if let Err(e) = api.release_private_route(route) { event(&format!("route release error={e}")); }
                                    }
                                    Err(e) => event(&format!("route import error={e}")),
                                }
                            }
                            Err(e) => event(&format!("refresh rejected: {e}")),
                        }
                    }
                    Ok(None) => event("refresh empty"),
                    Err(e) => event(&format!("refresh error={e}")),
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
