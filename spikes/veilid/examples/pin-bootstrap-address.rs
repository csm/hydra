use std::{
    io::{self, Read},
    net::Ipv4Addr,
    sync::Arc,
};
use veilid_core::{CRYPTO_KIND_VLD0, Crypto, PublicKey, Signature, VeilidConfig, api_startup};

fn rewrite(record: &str, ip: Ipv4Addr) -> Result<String, &'static str> {
    let mut fields: Vec<&str> = record.trim().split('|').collect();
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
        return Err("invalid bootstrap record");
    }
    fields.pop();
    let ip_string = ip.to_string();
    fields[3] = &ip_string;
    Ok(format!("{}|", fields.join("|")))
}

#[tokio::main]
async fn main() {
    if run().await.is_err() {
        eprintln!("bootstrap record conversion failed");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        return Err("expected storage directory and IPv4 address".into());
    }
    let ip: Ipv4Addr = args[2].parse()?;
    if ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
    {
        return Err("invalid public address".into());
    }
    let mut input = String::new();
    io::stdin().take(16385).read_to_string(&mut input)?;
    if input.len() > 16384 {
        return Err("record too long".into());
    }
    let unsigned = rewrite(&input, ip)?;
    let storage = std::fs::canonicalize(&args[1])?;
    let mut config = VeilidConfig::new(
        "hydra_veilid_pin",
        "hydra",
        "org",
        Some(storage.to_str().ok_or("invalid path")?),
        None,
    );
    config.protected_store.always_use_insecure_storage = true;
    config.network.routing_table.bootstrap.clear();
    config.network.routing_table.bootstrap_keys.clear();
    config.network.routing_table.bootstrap_records.clear();
    let api = api_startup(Arc::new(|_| {}), config).await?;
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let pair = Crypto::generate_keypair(CRYPTO_KIND_VLD0)?;
        let public = pair.key();
        let crypto = api.crypto()?;
        let signatures = crypto.generate_signatures(unsigned.as_bytes(), &[pair], |_, sig| sig)?;
        let signature = signatures.first().ok_or("signing failed")?;
        if crypto
            .verify_signatures(
                std::slice::from_ref(&public),
                unsigned.as_bytes(),
                std::slice::from_ref(signature),
            )?
            .is_none()
        {
            return Err("signature verification failed".into());
        }
        println!(
            "{}",
            serde_json::json!({"bootstrap_keys": [public.to_string()], "bootstrap_records": [format!("{unsigned}{signature}")]})
        );
        Ok(())
    })();
    api.shutdown().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_records() {
        assert!(rewrite("1|bad", "8.8.8.8".parse().unwrap()).is_err());
        assert!(rewrite("0|x|x|x|x|0|x", "8.8.8.8".parse().unwrap()).is_err());
    }
}
