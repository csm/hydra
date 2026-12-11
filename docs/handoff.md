# Hydra handoff

## Current state · December 11, 2026

Phase 0 covers control-plane and artifact-transfer feasibility. The project roadmap is in [DESIGN.md](../DESIGN.md).

- The repository has standalone, locked Rust probes for [Veilid](../spikes/veilid/README.md) and [Iroh](../spikes/iroh/README.md).
- The [experiment procedure](phase-0.md) defines the evidence for each candidate.
- The shared agent instructions refer to an optional, Git-ignored file for local Git setup.
- The test hosts were an Apple Silicon Mac with macOS 26.5.2 and an x86-64 Linux host with Ubuntu 22.04.5 LTS. Both used Rust 1.97.1.
- If the [local test host notes](test-hosts.local.md) exist, read them for host setup details.
- The recorded runs used a working tree based on `48e6198`. The source fingerprints are `b16f2dfca838a245a` for Veilid and `9da308180a8d7436` for Iroh.

## Single-host verification

On the Mac, `cargo build --locked --offline`, `cargo fmt --check`, and `cargo clippy --locked --offline -- -D warnings` passed for both packages. Veilid's payload validation test passed.

| Single-host check | Observation |
|---|---|
| Veilid DHT and private-route call | The reader opened the record in 541 ms. It acknowledged one 28-byte call in 494 ms and received a watch callback for sequence 1. |
| Iroh fresh transfer | One 64 MiB artifact transferred with a matching BLAKE3 hash and byte-for-byte equality. The request took 3.089 s. The sender selected a direct path. |
| Iroh cache and output protection | The second receive reused all 64 MiB. A receive to the existing output path failed and preserved the file. |
| Iroh process interruption | The receiver exited before publishing a file. The retry kept 20.25 MiB and fetched 43.75 MiB. The verified file was ready 2.701 s after interruption. |

## Two-host verification

The network topology for the probes is unclassified.

- **Veilid.** The locked Linux build passed. The Mac publisher attached in 6.020 s. The Linux reader attached in 6.189 s and opened the record in 73 ms. It received callbacks for sequences 1, 2, and 3. Three 28-byte calls took 350–423 ms round trip.
- **Veilid reader restart.** After a 17 s pause between processes, the reader reopened the same record from its local state. It fetched sequence 4 from the network, acknowledged a call in 372 ms, and received the sequence 5 callback.
- **Veilid with roles reversed.** The Linux host published. The Mac opened the record in 446 ms, received two watch callbacks, and completed two calls in 656 and 713 ms.
- **Iroh.** The locked Linux build passed. Five fresh 64 MiB transfers from the Mac to Linux all matched the source BLAKE3 hash. Requests took 10.125–14.890 s. Each request read 262,088 bytes of blob protocol overhead in addition to the payload.
- **Iroh with roles reversed.** One 64 MiB request from Linux to the Mac took 28.235 s. The result matched the source byte for byte. The sender selected a direct path.
- **Iroh receiver interruption.** The experiment stopped the Linux receiver after 4.63 s. On retry, it kept 20.16 MiB and fetched 43.84 MiB. The hash matched. The verified retry finished 10.062 s after the first receiver exited.
- **Iroh path.** The sender reported direct and relay selections during the Mac-to-Linux runs. The probe reports path selections without per-path byte counts.

The Veilid trials ran while the Linux host compiled Iroh. The reported times are smoke measurements.

## Phase 0 decision

Both candidates remain inconclusive for adoption. The tests establish two-host operation and process recovery. Link-loss recovery and address exposure across verified separate networks remain open. The Iroh probe uses the public-network policy, which permits both direct paths and public relays. Upstream marks the pinned `iroh-blobs` release experimental. [Iroh dependency notes](../spikes/iroh/README.md)

## Next actions

1. Measure link interruption and recovery on different networks. Preserve remote management during the interruption.
2. Record address exposure for the intended transfer policy.
3. Review the dependency licenses and release readiness before selecting packages for Phase 1.
