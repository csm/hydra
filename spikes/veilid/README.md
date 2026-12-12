# Veilid control-plane probe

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

The probe uses Veilid's public bootstrap nodes and public DHT. Use synthetic or public data. Veilid uses safety routes for the sender and an imported private route for the receiver. Hydra still needs application-level authentication. [Routing context](https://docs.rs/veilid-core/0.5.8/veilid_core/struct.RoutingContext.html) · [Private routing](https://veilid.com/documentation/private-routing/)

The probe uses Veilid's insecure file-based store for disposable keys. Keep the state directory private. Use an independent directory for each process.

## Dependency notes

- The probe pins `veilid-core` 0.5.8 (MPL-2.0). [Veilid crate](https://docs.rs/crate/veilid-core/0.5.8)
- A DHT subkey holds up to 32,768 bytes. The per-record limit is 1,048,576 bytes. A call and a reply each hold up to 32,768 bytes. [DHT limits](https://docs.rs/veilid-core/0.5.8/veilid_core/constant.MAX_RECORD_DATA_SIZE.html) · [Routing context](https://docs.rs/veilid-core/0.5.8/veilid_core/struct.RoutingContext.html)
- A record has one watch per reader. Veilid requests the remote watch in the background. Remote watch capacity is limited. [Watch API](https://docs.rs/veilid-core/0.5.8/veilid_core/struct.RoutingContext.html#method.watch_dht_values)
- Veilid can queue writes offline. Read from a different host to measure remote visibility. [Write API](https://docs.rs/veilid-core/0.5.8/veilid_core/struct.RoutingContext.html#method.set_dht_value)
- Run results are in the [Hydra handoff](../../docs/handoff.md).
