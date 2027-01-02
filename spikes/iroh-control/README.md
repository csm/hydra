# Iroh control-plane probe

This Phase 0 experiment uses a separate project key to sign synthetic records. It fetches the latest record over a custom Iroh protocol, watches a gossip topic and measures echo calls. It is not a production control plane.

## Build

Use Rust 1.97.1. All network runs require `--public-network` because they contact public relay infrastructure by default.

```sh
cargo build --locked --manifest-path spikes/iroh-control/Cargo.toml
```

## Lookup and exposure

The default `--lookup n0-dns` uses n0's public pkarr and DNS services. The `--lookup self-hosted --pkarr-url URL` option replaces all n0 address lookup with Iroh's HTTP pkarr publisher and resolver. Each endpoint must be able to find the other's published endpoint information. The default home relay is a public n0 relay. `--relay-url URL` sets the endpoint's home relay, and peer lookup can still supply a different peer relay. Give both peers the same relay URL for a trial with one relay operator.

The self-hosted pkarr publisher includes relay URLs only, under either path policy. The lookup operator can see request sources, published endpoint IDs and relay URLs, and which IDs clients request. The relay operator can associate connected endpoint IDs with source sockets and observe traffic timing and volume. Direct paths expose peers' addresses to each other. Use synthetic or public data only. The lookup server can withhold or return stale endpoint information. Readers verify project records against the separate project key. Verify the endpoint ID and project key through a trusted channel. See the [separate-network operator measurements](../../docs/handoff-history.md#iroh-separate-network-privacy-and-relay-only-recovery--december-12-2026).

`--path-policy relay-only` removes all IP transports at the endpoint. The probe checks observed custom-protocol connection paths and exits on a direct path or a missed path event. Gossip's internally opened connections do not expose a connection handle to this probe, so they are not individually observed; the same endpoint-level transport restriction applies to them. `any` permits direct and relay paths. Neither mode provides anonymity.

Iroh also provides `iroh-mainline-address-lookup` for Mainline DHT lookup. This probe does not implement it: it adds a separate DHT dependency and bootstrap/network behavior, and self-hosted pkarr is the primary experiment here. It remains a candidate for a separate experiment.

## Self-hosted local lookup

`iroh-dns-server` 1.5.0 is compatible. Its example config is for local testing only: it binds loopback, uses plain HTTP and disables write rate limits. Do not expose it as a production service. Install in the ignored tools directory from the repository root:

```sh
cargo install iroh-dns-server --version 1.5.0 --locked --root spikes/iroh-control/.tools --target-dir spikes/iroh-control/target
IROH_DNS_DATA_DIR=/tmp/hydra-dns-state spikes/iroh-control/.tools/bin/iroh-dns-server --config spikes/iroh-control/dns-server.example.toml
```

For remote hosts, serve pkarr over HTTPS. Without a DNS name, use `cert_mode = "manual"` in the `[https]` section, with the server's public IP as the only entry in `domains`. Place `<ip>.crt` and `<ip>.key` in `cert_cache` under the server's data directory. Issue the certificate from a private CA with an IP subject alternative name. Give each probe the CA certificate with `--lookup-ca PATH`. The probe adds it to the embedded web roots for lookup and relay TLS, and rejects the server without it. Let's Encrypt mode requires a DNS name and a contact email. Restrict the HTTPS port to the participating hosts; the test configuration disables publish rate limits.

For a loopback relay measurement, run `iroh-relay` 1.7.0 in `--dev` mode. Set `http_bind_addr` to a loopback socket and `relay_urls` to a list containing its complete HTTP URL, including the port. Give both probes that URL via `--relay-url` and the self-hosted lookup options. For a remote measurement, use a TLS-configured relay and restrict access to the trial participants.

`scripts/iroh-control-series` runs the separate-network baseline and recovery series against an [EC2 peer](../../docs/ec2-test-host.md). Its header states the pass thresholds. It keeps evidence logs, which contain endpoint IDs, in a private output directory.

## Run on two machines

Run the same binary on both hosts. The publisher keeps its project signing key and its endpoint key in mode 0600 files under the state directory. The endpoint ID therefore stays the same across restarts. Protect and back up that directory.

```sh
spikes/iroh-control/target/debug/hydra-iroh-control-spike --public-network --lookup self-hosted --pkarr-url http://127.0.0.1:8080/pkarr publish /tmp/hydra-publisher
```

Copy `endpoint` and `project` from `event=ready` to the reader. Use the same reachable lookup URL on each host. For the public control, omit both lookup options.

```sh
spikes/iroh-control/target/debug/hydra-iroh-control-spike --public-network --lookup self-hosted --pkarr-url http://127.0.0.1:8080/pkarr read ENDPOINT PROJECT --duration 60 --calls 5
```

Add `--path-policy relay-only` on both commands to require relays. `--timeout` and `--interval` are seconds and default to 15 and 5. The publisher updates at each interval. The reader retries fetches, calls and gossip joins each interval. Stop the publisher with Ctrl-C.

## Recovery and output

Run the reader with a long `--duration`, cut and restore its network link, and retain both sanitized output streams. `event=recovery` reports elapsed time from the first observed failure until the next successful fetch, call or watch callback. The [separate-network series](../../docs/handoff-history.md#iroh-control-plane-separate-network-series--december-11-2026) validated link-cut recovery for both path policies. The reader performs calls and fetches serially, so a cycle can extend beyond the requested duration by its operation deadlines. Gossip callbacks run on a separate task, so fetches and calls do not delay them.

`event=fetch outcome=verified` shows the record sequence. `connect_ms` is connection setup, including address lookup on the first connection. `elapsed_ms` covers the whole fetch. Each fetch and call opens a new connection, so call `rtt_ms` includes `connect_ms`. `event=watch_callback` shows the sequence, missing messages since the previous callback, `since_watch_ms` from the subscription request and `since_publish_ms` from the record's publisher timestamp. `since_publish_ms` compares two host clocks; correct it with a measured clock offset. The first callback has no known prior sequence. Rejected records report `outcome=rejected` with `reason=stale_or_duplicate`, `bad_signature`, `wrong_key_or_version`, `signature_length` or `decode`. Fetch and watch track replay state separately. Replay state is in memory only. `event=call` gives the call ID and RTT; publisher `event=call_received` confirms receipt. Path lines show only relay, direct or unknown, never addresses. Each line includes process elapsed milliseconds.

## Dependency notes

Direct dependencies and their declared licenses: `iroh` 1.5.0 and `iroh-gossip` 0.103.0 (MIT or Apache-2.0); `anyhow` 1.0.100, `clap` 4.5.53, `futures-lite` 2.6.1, `serde` 1.0.230, `serde_json` 1.0.149 and `url` 2.5.9 (MIT or Apache-2.0); `tokio` 1.54.2 (MIT); `blake3` 1.8.3 (CC0-1.0 or Apache-2.0 or Apache-2.0 with LLVM exception). The standalone server is MIT or Apache-2.0 and has its own lockfile and dependency graph.

The probe's locked `cargo metadata` graph includes `r-efi` with an LGPL-2.1-or-later alternative alongside MIT/Apache. Other declared licenses include BSD-2-Clause, BSD-3-Clause, ISC, Unicode-3.0, Zlib, Unlicense and CDLA-Permissive-2.0. No MPL-only dependency was found. This is an inventory, not legal advice; metadata includes target-specific crates.

Crates without a declared MIT or Apache option in that graph are:

- BSD-2-Clause: `arrayref`, `spez`.
- BSD-3-Clause: `curve25519-dalek`, `ed25519-dalek`, `sha1_smol`, `subtle`.
- ISC: `rustls-webpki`, `untrusted`.
- Zlib: `foldhash`, `slotmap`.
- Unlicense: `async_io_stream`, `pharos`, `ws_stream_wasm`.
- CDLA-Permissive-2.0: `webpki-root-certs`, `webpki-roots`.
- Unicode-3.0: `icu_collections`, `icu_locale_core`, `icu_normalizer`, `icu_normalizer_data`, `icu_properties`, `icu_properties_data`, `icu_provider`, `litemap`, `potential_utf`, `tinystr`, `writeable`, `yoke`, `yoke-derive`, `zerofrom`, `zerofrom-derive`, `zerotrie`, `zerovec`, `zerovec-derive`.
