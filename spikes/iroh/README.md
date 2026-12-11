# Iroh artifact transfer probe

The probe transfers one immutable file. The sender copies the file into its store and prints its BLAKE3 hash and ticket. The receiver stores verified ranges on disk and checks the exported file against the ticket hash.

## Network policy

Both commands require `--public-network`. The Iroh N0 preset permits direct connections, public discovery, and public relays. A connection can switch paths during a transfer. Direct peers can see each other's IP addresses. Relay operators can see connection metadata, and Iroh encrypts the payload end to end. The probe supports public-network operation only. [Iroh relay documentation](https://docs.iroh.computer/concepts/relays)

The ticket contains provider addressing information and the blob hash. Anyone with the ticket can request that blob while the sender runs. Share tickets through a trusted channel. Use a public file or a file that you have permission to share.

## Run on two machines

Build the probe on both machines. Use Rust 1.97.1 to reproduce the initial experiment.

```sh
cd spikes/iroh
cargo build --locked
```

Start the sender. Use a regular file and a new store directory. Leave the sender running for the experiment.

```sh
./target/debug/hydra-iroh-spike --public-network send /absolute/path/artifact.bin /absolute/path/sender-store
```

Copy the `ticket=` value to the receiver. Use a separate store and a new output path.

```sh
./target/debug/hydra-iroh-spike --public-network receive 'TICKET' /absolute/path/output.bin /absolute/path/receiver-store
```

Compare `verified_blake3` with the sender's `blake3` through a trusted channel. Press Ctrl-C to stop the sender.

The receiver stages the export beside the destination. It uses a hard link to publish the file without replacing an existing path. An abrupt process failure can leave the private staging directory behind.

## Read the measurements

- The sender waits up to 30 seconds to come online. It reports the selected path as `direct`, `relay`, or `unknown`.
- `retained_bytes` counts local data before the request. A complete cache needs no network request.
- `received_payload_bytes` and `protocol_other_bytes` count data the blob protocol reads in a completed request. Payload rate excludes wire overhead.
- `download_seconds` includes cache lookup and network setup through connection close. Export and file hashing follow this measurement.
- Path events identify the sender's selected path. Per-path byte counts require other instrumentation.

## Interrupt and retry

1. Start a transfer with an empty receiver store.
2. Press Ctrl-C on the receiver during the transfer. The receiver shuts down the store before it exits.
3. Run the same receive command with the same store and output path.
4. Make sure that the final hash matches the source hash.
5. Compare retained bytes and request payload bytes with a transfer from an empty store.

The receiver requests missing ranges. Abrupt termination can discard recent progress. A complete cache proves cache reuse. A partial resume requires retained bytes and a request for the rest of the file. If the sender restarts, use its new ticket after you make sure that both tickets identify the same hash.

## Dependency notes

- The probe pins `iroh` 1.0.0 and `iroh-blobs` 0.105.0. Both use MIT OR Apache-2.0. Upstream marks this blobs version experimental. [Iroh crate](https://docs.rs/crate/iroh/1.0.0) · [Blobs crate](https://docs.rs/iroh-blobs/0.105.0/iroh_blobs/)
- The probe leaves disk and bandwidth limits to the test environment. Public relays have rate limits and no uptime guarantee. [Iroh public relays](https://docs.iroh.computer/concepts/relays#public-relays)
- Run results are in the [Hydra handoff](../../docs/handoff.md).
