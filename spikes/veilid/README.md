# Veilid control-plane probe

> **Archived.** The project dropped Veilid as the control plane on December 11, 2026. A keyed private Veilid 0.5.8 network could not cold-start, and the public-network runs missed the baseline gate. The probe and procedures remain as a record. See the [handoff](../../docs/handoff.md) and the [Iroh control-plane probe](../iroh-control/README.md).

The publisher writes a changing DHT record and includes a private-route descriptor. The reader opens the record with a shared key. It requests watch notifications, forces reads, and measures private-route calls.

## Run on two machines

Build on both machines. Use Rust 1.97.1 to reproduce the initial experiment.

```sh
cd spikes/veilid
cargo build --locked
```

Start the publisher with a new state directory. On macOS, use the per-user temporary directory.

```sh
publisher_state=$(mktemp -d "${TMPDIR:-/tmp}/hydra-veilid-publisher.XXXXXX")
./target/debug/hydra-veilid-spike publish "$publisher_state"
```

After the publisher prints `record_key=`, copy the key to the reader. Use a separate state directory.

```sh
reader_state=$(mktemp -d "${TMPDIR:-/tmp}/hydra-veilid-reader.XXXXXX")
./target/debug/hydra-veilid-spike watch "$reader_state" 'RECORD_KEY'
```

## Run a private Veilid network

Use Veilid Server 0.5.8 and the locked probes. Use a private directory for the configuration files and fresh state for each node. Use the same random network password for the seed and all peers. Limit inbound TCP and UDP port 5150 to the public IPv4 addresses of the test peers. [EC2 test host workflow](../../docs/ec2-test-host.md)

### Prepare the seed

Extract the pinned server package into a private directory on the seed. On Ubuntu, use `dpkg-deb -x PACKAGE DIRECTORY`. Run the extracted binary as the test user. [Veilid Server release](https://gitlab.com/veilid/veilid/-/releases/v0.5.8)

Save this configuration as `seed.conf` in the seed's private working directory. Replace `SEED_PUBLIC_IPV4` and `NETWORK_PASSWORD`.

```yaml
client_api:
  ipc_enabled: false
  network_enabled: false
logging:
  terminal:
    enabled: true
    level: info
core:
  protected_store:
    directory: state/protected
  table_store:
    directory: state/table
  block_store:
    directory: state/block
  network:
    network_key_password: 'NETWORK_PASSWORD'
    address_types: [ipv4]
    upnp: false
    routing_table:
      bootstrap: []
      bootstrap_keys: []
      bootstrap_records: []
      serve_direct_bootstrap: false
    protocol:
      tcp:
        listen: true
        connect: true
        listen_address: '0.0.0.0:5150'
        public_address: 'SEED_PUBLIC_IPV4:5150'
      udp:
        enabled: true
        listen_address: '0.0.0.0:5150'
        public_address: 'SEED_PUBLIC_IPV4:5150'
      ws:
        listen: false
        connect: false
      wss:
        listen: false
        connect: false
```

From the seed's working directory, run the extracted `veilid-server`. Set `VEILID_SERVER` to its absolute path. Reuse the same state directories to preserve the node identity in the record.

```sh
umask 077
"$VEILID_SERVER" --config-file seed.conf --generate-key-pairs=VLD0 > signing.key
"$VEILID_SERVER" --config-file seed.conf --dump-txt-record < signing.key > bootstrap.txt
rm signing.key
```

Copy `bootstrap.txt` over SSH to the machine that builds the probe. Run the address helper from `spikes/veilid`. Supply the seed's public IPv4 as `SEED_PUBLIC_IPV4`.

```sh
umask 077
cargo build --locked --example pin-bootstrap-address
signing_state=$(mktemp -d "${TMPDIR:-/tmp}/hydra-veilid-signing.XXXXXX")
awk '/^1\|/{print}' bootstrap.txt |
  ./target/debug/examples/pin-bootstrap-address "$signing_state" "$SEED_PUBLIC_IPV4" > bootstrap.json
```

On EC2, reverse-DNS names can resolve to private addresses inside the VPC. The helper replaces the hostname with the literal address and signs the new record. It trusts the node identity from the input file. Copy the input directly from the seed over SSH.

Copy `bootstrap_keys` and `bootstrap_records` from `bootstrap.json` into the seed configuration. Set `serve_direct_bootstrap: true` on the seed. Start the seed with `"$VEILID_SERVER" --config-file seed.conf`.

For each additional server peer, use the same configuration with fresh state and its own public address. Set `serve_direct_bootstrap: false` on these peers. Make sure that each peer can reach the seed over TCP and UDP. Use distinct reachable addresses for the peers. The default DHT read and write counts are three and five.

If the probes see too few peers, generate a signed record for each server peer. Add each record and its signing public key to every node's configuration. Keep each server's state directories when you restart it.

### Run the keyed probes

Copy `bootstrap.json` to a mode `0600` file named `private.json` on each probe host. Add `network_key_password` as a top-level string with the same password as the seed. For a probe with reachable ingress, set `tcp_public_address` and `udp_public_address` to its public socket address. On the Mac behind NAT, omit these fields for automatic address detection.

```sh
umask 077
state_dir=$(mktemp -d "${TMPDIR:-/tmp}/hydra-veilid-private.XXXXXX")
./target/debug/hydra-veilid-spike attach "$state_dir" --private-config private.json
```

The `attach` command waits up to 120 seconds for Veilid readiness. At readiness or timeout, it reports the number of peers visible to the probe. Press Ctrl-C after the readiness check. Use fresh state for each publisher and reader. Append `--private-config private.json` to the `publish` and `watch` commands.

### Inspect relay eligibility and published peer information

After the readiness gate, run `inspect` on each probe host. The `--private-config` flag is optional, so the same command works on the public network and on a keyed private network.

```sh
state_dir=$(mktemp -d "${TMPDIR:-/tmp}/hydra-veilid-inspect.XXXXXX")
./target/debug/hydra-veilid-spike inspect "$state_dir" [--private-config private.json]
```

List each server's dial URL in the `bootstrap` array of every probe and peer configuration (for example `tcp://SEED_PUBLIC_IPV4:5150` and `udp://SEED_PUBLIC_IPV4:5150`), in addition to `bootstrap_keys` and `bootstrap_records`. Without a dial URL the node never performs a direct bootstrap fetch, so it never receives the served records and peer list. The records alone only supply unsigned peer information, which the readiness gate does not accept.

`inspect` attaches, waits up to 120 seconds for readiness, then queries the Veilid debug interface for routing-table entries, dial information, published peer information, and node information. Raw debug text can contain node identifiers and socket addresses, so it is written to a mode-`0600` file inside the private storage directory. Stdout reports only sanitized counts:

- `inspect entries` with `header_total`, `parsed`, `relay_selected` (tag `R`), `relay_eligible` (tag `r`), `relaying_for_us` (tag `>`), and `relay_capable` (`RLAY` capability), plus per-state entry counts.
- `inspect dialinfo` with per-routing-domain dial-detail and relay counts. A zero relay count on a domain means the probe has no relay assigned there.
- `inspect peerinfo_bytes` and `nodeinfo_bytes` confirm the published peer information and node snapshot were captured to the raw file. Read the raw file on the host to check the signed peer information; do not copy addresses or node identifiers into shared evidence.

Record the counts for every host before comparing call delivery across topologies. A private network with no relay-eligible peers cannot support nodes that need relayed routes; add peers with distinct reachable addresses and rerun `inspect` before the application baseline.

On the private network, `public_ready` names the Veilid routing domain. The private probe uses the supplied bootstrap records and keys over TCP and UDP. It disables UPnP. Keep passwords, state, and raw logs private. Delete the temporary hosts after the run.

## Read the measurements

- `public_ready` and `opened` report elapsed attachment and discovery times. Other log timestamps are Unix milliseconds.
- The publisher writes every 15 seconds. The reader forces a read every 20 seconds.
- `watch_requested` reports the local request. `watch_callback` reports delivery. Compare its sequence and counter with the publisher's updates.
- `app_call acknowledged` reports a matching echo and elapsed round-trip time from the reader's monotonic clock. The echo supplies delivery evidence.
- `private_route_create` records the start, duration, and outcome of Veilid's allocation and reachability test. `route_test_failed` and `route_test_unavailable` are the two test errors that Veilid 0.5.8 identifies. A generic `try_again` leaves the internal stage unknown.
- `route_import`, `app_call started`, `app_call received`, and `reply submitted` identify the last observed stage. The publisher records `reply submitted` when the local API accepts the reply. The reader records delivery as `app_call acknowledged`.
- The synthetic digit token is logged as `call_id` on both hosts. Match it across call, reply, queue-drop, and route-release events. The publisher reports callback wall time as `callback_ms`. It reports monotonic responder queue time as `queue_ms`. Each event also has a wall-clock timestamp. Measure host clock offset before comparing times across hosts. These timestamps alone do not establish network latency.
- `route_change` counts dead local and remote routes. The remote count can include a route that the probe released during cleanup. Error categories omit raw library details.

Press Ctrl-C to stop either process. If a publisher route dies, restart the publisher and give the reader the new record key. If the watch dies, restart the reader. The reader retries its first open and continues after route import or call errors.

## Network and storage policy

By default, the probe uses Veilid's public bootstrap nodes and public DHT. Use synthetic or public data. Veilid uses safety routes for the sender and an imported private route for the receiver. Hydra still needs application-level authentication. [Routing context](https://docs.rs/veilid-core/0.5.8/veilid_core/struct.RoutingContext.html) · [Private routing](https://veilid.com/documentation/private-routing/)

The probe uses Veilid's insecure file-based store for disposable keys. Keep the state directory private. Use an independent directory for each process.

## Dependency notes

- The probe pins `veilid-core` 0.5.8 (MPL-2.0). [Veilid crate](https://docs.rs/crate/veilid-core/0.5.8)
- A DHT subkey holds up to 32,768 bytes. The per-record limit is 1,048,576 bytes. A call and a reply each hold up to 32,768 bytes. [DHT limits](https://docs.rs/veilid-core/0.5.8/veilid_core/constant.MAX_RECORD_DATA_SIZE.html) · [Routing context](https://docs.rs/veilid-core/0.5.8/veilid_core/struct.RoutingContext.html)
- A record has one watch per reader. Veilid requests the remote watch in the background. Remote watch capacity is limited. [Watch API](https://docs.rs/veilid-core/0.5.8/veilid_core/struct.RoutingContext.html#method.watch_dht_values)
- Veilid can queue writes offline. Read from a different host to measure remote visibility. [Write API](https://docs.rs/veilid-core/0.5.8/veilid_core/struct.RoutingContext.html#method.set_dht_value)
- Run results are in the [Hydra handoff](../../docs/handoff.md).
