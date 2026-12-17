# Hydra experiment history

See the [current handoff](handoff.md) for project status and next steps. Entries here record the results and follow-up plans at the time of each run.

## Phase 3 owner review · December 14, 2026

The two Mac–NUC pilots meet the Phase 3 exit criterion for coordinator process loss. Both batches finished from the recovered catalog and scheduler state, preserved acknowledged signed results, and ended with verified, byte-identical heads on independent storage. The synthetic batch recorded its first new result acknowledgment 4.046 s after the fault. The GSM8K batch reached consensus on both rows after a cold worker resumed retrieval of the pinned model and verified BLAKE3 and SHA-256. [Roadmap](../DESIGN.md#development-roadmap) · [Measured process recovery](#phase-3-measured-process-recovery--december-14-2026) · [Pinned-model pilot](#phase-3-replacement-standby-and-replication-measurements--december-13-2026)

The six loopback gates have test coverage. The push workflow passed at `759e8e4` on Ubuntu 24.04 x86-64 with Rust 1.97.1, Hydra 0.1.0, and Iroh 1.5.0. The standby write gate uses artifact write rejection and recovery from a simulated stale active head. The separate-host pilots kept the Mac relay and lookup services available over a shared LAN and left host power loss and WAN partition recovery untested. Cold pinned-model retrieval ran on the worker. Standby promotion separately rejected corrupt model bytes. [Fault gates](phase-3.md#implementation-and-fault-gates) · [Loopback evidence](#phase-3-loopback-fault-gates--december-14-2026) · [GitHub Actions run](https://github.com/csm/hydra/actions/runs/49315850645)

The M3 Max Mac ran the following checks at `759e8e4` with macOS 26.5.2 arm64, Rust 1.97.1, Hydra 0.1.0, and Iroh 1.5.0.

- `cargo fmt --all --check`
- `cargo test --workspace --all-features --locked --offline` (91 passed)
- `cargo test -p hydra --no-default-features --locked --offline` (17 passed)
- `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`

The first all-feature run overlapped with the no-default-feature build, which replaced the shared CLI binary during two replication tests. The all-feature rerun passed after the no-default-feature run completed.

## Phase 3 measured process recovery · December 14, 2026

The Mac and NUC completed a three-task synthetic BLAKE3 batch using independent coordinator storage and relay-only transport. The Mac hosted an allowlisted Iroh relay 1.7.0 and pkarr lookup 1.5.0 with a private CA and Mainline disabled. The NUC reached these pilot services through SSH reverse forwards. The fault killed the active coordinator process while the relay and lookup stayed up. The earlier GSM8K pilot below covers the cold pinned-model download.

Both hosts ran Hydra 0.1.0 release builds from `8b47f6e` plus the `--observe-claims` change, with Rust 1.97.1 and Iroh 1.5.0. The active started on an M3 Max Mac (macOS 26.5.2 arm64). The standby ran on a Celeron N4020 NUC (Ubuntu 22.04.5 LTS x86-64, kernel `5.8.18-glk`). Binary SHA-256 was `752b3df9e1318820549944d32d343d2b8c47900d82d34f04f6bc0ae3326b2882` on the Mac and `b324b9e4a1d2ea77ffae7e6d4fb2afc8475b9530686961c812d1aedea7ff14ec` on the NUC.

The Mac collector used one monotonic clock for the signal, the promotion command response, and the worker's claim and result reports. These are observation times. Promotion includes SSH response time, and worker reports include local output delivery and, for results, outbox clearing. The restarted worker resumed the task input at byte 1,423.

| Milestone | Since fault | Revision | Attempt |
| --- | ---: | ---: | ---: |
| Collector sent `SIGKILL` after confirming matching heads | 0.000 s | 5 | 3 |
| Signed promotion returned successfully | 0.413 s | 6 | |
| First successful claim reply after promotion | 3.850 s | 7 | 4 |
| First new result acknowledged | 4.046 s | 8 | 4 |
| Both copies verified after replacement | 16.484 s | 11 | |

The controlled run recorded one expiry, one live promotion retirement, and one exact duplicate submission. Task 41's 30 s lease expired before attempt 2 replaced attempt 1. Promotion cleared task 42's attempt 3 with at least 28.3 s left after allowing for clock offset. The collector restored the already acknowledged task 41 result to the stopped worker's outbox and restarted it once. The exact signed replay succeeded, cleared the outbox, and left revision 8 byte-identical. The worker reported zero upload retries.

Six replicated lease and result commits sent 13,795 application bytes and received 698, with acknowledgment latency from 12.358 to 22.662 ms. Two result uploads each sent 313 application bytes and received 6, acknowledged in 35.881 and 48.881 ms. Across the run, relay counters increased by 665,539 sent and 670,339 received bytes. Both hosts passed `verify-recovery` against byte-identical revision 11 heads. Pilot services stopped and the NUC staging directory was removed.

| Task | Accepted attempt | Result bytes | BLAKE3 |
| --- | ---: | ---: | --- |
| 41 | 2 | 65 | `9024d6f682ac7b2f079c7906b8d63fb5eef279b6cca0c89fb097ec9beef520cf` |
| 42 | 4 | 65 | `ef173048739950638b718d4aa75a0b731212996e0fbaa467ed9178166baaad17` |
| 43 | 5 | 65 | `f44ea99e7d997f8dd687dd4a91f2fbc05f3340e8df53dfea4569ef0b9e70bc22` |

The observation change passed `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline` (91 tests), `cargo test -p hydra --no-default-features --locked --offline` (17 tests), and `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings` on the Mac. Both release builds passed, using `cargo build -p hydra --release --features network --locked --offline` for macOS and `cargo zigbuild -p hydra --release --features network --target x86_64-unknown-linux-musl --locked --offline` for Linux.

## Phase 3 loopback fault gates · December 14, 2026

Two loopback CLI tests kill the active process at controlled points in a result commit. Before standby publication, the worker receives no success reply and keeps its signed result in the outbox. Promotion retires the lease and the worker completes a higher attempt. After durable standby publication, the worker again receives no success reply. The promoted coordinator accepts the exact signed replay, clears the worker outbox, and preserves the promoted head byte for byte. The fault hook requires explicit opt-in in a debug loopback run. [Process-loss tests](../tests/replication_process_loss.rs)

Both active heads were at revision 2 when the processes were killed. The standby held revision 2 in the first test and revision 3 in the second. Promotion advanced each standby by one revision. The exact replay preserved revision 4 and the 65-byte output with BLAKE3 `23425938e5e4d1339597174acac1e9f65e09c8f8e24209bdff84ba6164572611`.

During signed promotion, standby recovery verification rejects same-sized corrupt bytes at the model address in a valid signed inference catalog. The rejection preserves the durable head and authority. The test uses a sparse file to exercise the fixed v1 model pin without a download. The separate-host pilot below covers recovery with the real model. [Pinned-model test](../src/coordinator/replication/tests.rs)

On GitHub Actions, Ubuntu 24.04.5 x86-64 passed all 91 tests with Rust 1.97.1, Hydra 0.1.0, and Iroh 1.5.0 on `main` at `8b47f6e`. The review confirmed both process-loss windows, standby write rejection, former-active fencing, damaged pinned-model rejection, interrupted input recovery, and simulated expiry of initial and tiebreak leases. The workflow uses checkout v7.0.1 for SHA-256 repository support after the initial v4 checkout failed. [Main loopback fault matrix](https://github.com/csm/hydra/actions/runs/49275070349) · [First passing run](https://github.com/csm/hydra/actions/runs/49272220719)

On the M3 Max Mac (macOS 26.5.2 arm64, Rust 1.97.1), the Hydra 0.1.0 workspace with Iroh 1.5.0 passed these checks:

- `cargo test --workspace --all-features --locked --offline` (91 tests)
- `cargo test -p hydra --no-default-features --locked --offline` (17 tests)
- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`
- `cargo check -p hydra --release --features network --locked --offline`
- `actionlint` 1.7.7 on the workflow

## Phase 3 sign-off review · December 13, 2026

The Mac–NUC GSM8K pilot met the separate-host recovery goal. Both rows reached consensus on the same catalog after the Mac coordinator process was killed. The saved heads showed that the signed row 55 result from revision 3 survived promotion at revision 5 and remained unchanged at revision 12. Both final heads were byte-identical after the replacement standby joined. A cold worker resumed the interrupted pinned-model transfer and verified both hashes before claiming work. The harness configured relay-only transport and recorded relay traffic. The relay stayed on the Mac during the coordinator process fault.

Promotion retired one outstanding lease, attempt 2, and the promoted coordinator reissued the work as attempt 3. The final heads hold one accepted result per finalized slot, covering attempts 1, 3, 4, and 5. Duplicate submission and lease expiry counts remain unknown. The harness observed both the reissued claim and the new commit reply by about 849.6 s. It polled the coordinator head and reconstructed elapsed time across the harness restart, so the two observations bound recovery time without resolving the claim-to-commit interval. The working-tree base and component versions below are the available build identifiers.

| Fault gate | Reviewed evidence |
| --- | --- |
| Active loss before standby commit | The December 13 loopback test blocked the standby artifact, observed no success reply, then promoted and reissued with a higher attempt. The separate-host pilot killed the active after interrupting the worker's input transfer and before a result submission began. [Promotion integration test](../tests/replication.rs#L386) |
| Active loss after commit before reply | The December 13 loopback test restored the saved pre-reply outbox after a successful commit. The promoted service accepted the exact signature, cleared the outbox, and left the head bytes unchanged. [Replay integration test](../tests/replication.rs#L297) |
| Standby write failure | The rejected artifact leaves both heads at the preceding revision and the worker with a pending result. The retry publishes matching heads and verified bytes. A separately restored stale active head tests reconciliation against the standby. [Standby integration test](../tests/replication.rs#L11) |
| Former active returns | The live former active cannot acknowledge work after promotion. When the promoted service stops, the worker retains its higher epoch and pending result on a failed reconnect to the former active's socket. The promoted service retires an uncommitted old result and accepts a higher attempt in the other test. [Fencing and reconnection](../tests/replication.rs#L576) · [Worker epoch check](../tests/replication.rs#L338) |
| Cold or damaged recovery data | Corrupt accepted bytes block promotion. A worker resumes interrupted input and rejects corrupt retained data in separate loopback tests. The two-host pilot covers cold pinned-model retrieval by the worker. [Promotion verification](../tests/replication.rs#L554) · [Input transfer tests](../tests/remote_execution.rs#L300) |
| Worker disappears with an initial or tiebreak lease | The four-worker test uses synthetic lease expiry for both cases, rejects late submissions, preserves distinct voters, and verifies replay after restart. [Elastic replica test](../src/coordinator.rs#L1339) |

On the M3 Max Mac (macOS 26.5.2 arm64, Rust 1.97.1), Hydra 0.1.0 with Iroh 1.5.0 at `05f4cf2` passed `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline` (88 tests), `cargo test -p hydra --no-default-features --locked --offline` (16 tests), and `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`. At the time of this review the checkout lacked a tracked workflow, and GitHub returned no push workflow runs or commit statuses for `05f4cf2`. [Implementation and fault gates](phase-3.md#implementation-and-fault-gates)

## Phase 3 replacement standby and replication measurements · December 13, 2026

`bootstrap-standby` now installs a replacement for a promoted coordinator under a new signed epoch. It preserves the scheduler state and signed result evidence, fences single-copy writes, and verifies the replacement before publishing its head. If seeding is interrupted, retry with the same directories and authority. The loopback CLI test covered an interrupted seed and retry, a live lease carried into the restored pair, a synchronous result commit, and worker reconnection after a second promotion. The active now logs application-stream bytes and acknowledgment latency for replication RPCs and result uploads. [Replacement run guide](phase-3.md#restore-two-copy-durability)

The separate-host pilot used an M3 Max Mac (macOS 26.5.2 arm64) and a Celeron N4020 NUC (Ubuntu 22.04.5 LTS x86-64, kernel `5.8.18-glk`). Both ran Hydra 0.1.0 release builds from the working tree based on `7ee3b25`, built with Rust 1.97.1 and Iroh 1.5.0. The allowlisted Iroh relay 1.7.0 and pkarr lookup 1.5.0 used a private CA, with Mainline disabled. The NUC reached the HTTPS services through SSH reverse forwards over the shared LAN. The pilot killed the active process while retaining the Mac as a relay host.

Before the fault, the Mac replicated a GSM8K row 55 result at revision 3. Its lease commit sent 3,664 application bytes and received 116 in 34.359 ms. The result upload sent 571 bytes, including the 322-byte artifact, and received 6 in 115.091 ms. The result commit sent 4,027 bytes and received 116 in 17.663 ms. The relay saw 135,764 datagram payload bytes in each direction over that interval, including worker traffic and connection setup. A second worker stopped mid-input transfer at revision 4. After the active process was killed, promotion published revision 5 in 9.225 s, retained the acknowledged evidence, and fenced a restart of the former active.

The cold Mac worker downloaded and verified the pinned 1,055,609,536-byte SmolLM2 model from the promoted NUC. It retained 134,218,153 bytes at the injected interruption. The pilot's 620 s wait limit stopped the first retry at 956,538,693 bytes. After the private HTTPS services and worker restarted, the final 99,070,843 bytes took 83.678 s to transfer and sync. The worker verified the model's BLAKE3 and SHA-256 and ran llama.cpp `b13171` (`88405c1`) with Metal and two threads. The first reissued claim and result acknowledgment were both observed by 849.6 s after the fault, including the test restarts. Hydra replaced attempt 2 with attempt 3 and accepted the new signed result at revision 7.

Replacement bootstrap seeded revision 8 under epoch 3 in 20.0 s on the NUC. The Mac rejoined with its original endpoint key and a fresh coordinator directory. The restored pair acknowledged two additional replicas for row 166. Its four lease and result commits sent 20,236 application bytes and received 467, with acknowledgments from 25.907 to 36.881 ms. The 321-byte result upload sent 570 bytes and received 6 in 61.832 ms. The second result reused the same artifact bytes. Both rows reached consensus. Both hosts passed `verify-recovery` with byte-identical revision 12 heads 97.0 s after replacement bootstrap began.

| GSM8K row | Accepted attempts | Result bytes | BLAKE3 |
| --- | --- | ---: | --- |
| 55 | 1, 3 | 322 | `4c3b68b5fcd0989d35f0b33601261fc048e444a9dda06fabeae435a0dd3e70b4` |
| 166 | 4, 5 | 321 | `6df945e12019400c1c47a25149f91137409ea252c2b0a840a96d5c31ca1b43c6` |

- `cargo fmt --all --check`
- `cargo test --workspace --all-features --locked --offline` (88 passed)
- `cargo test -p hydra --no-default-features --locked --offline` (16 passed)
- `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`

## Phase 3 promotion, worker recovery, and elastic replicas · December 13, 2026

`promote-standby` applies an owner-signed epoch change under the replication lock. It verifies the recovery set, preserves committed evidence and the attempt counter, and retires outstanding leases. The promoted host serves from the persisted head with single-copy durability. The worker discovers the active through the signed candidate identities, persists its highest epoch and exact pending result, and replays pending evidence before claiming. The worker discards an obsolete result only after the current coordinator confirms that it cannot be committed or replayed. [Promotion and worker commands](phase-3.md#promote-and-reconnect)

Catalog v2 supports elastic GSM8K replicas with three or more enrolled keys. A worker can take an open slot or replace an expired attempt. The initial and tiebreak replacements passed the synthetic four-worker test, including stale attempts, distinct votes, and exact replay after restart. Catalog v1 keeps its signed bytes and fixed rotation.

The Mac loopback CLI tests exercised standby artifact write failure, retained transfer bytes, reconciliation of a stale active head, rejection of wrong or corrupted promotions, fencing of a live former active, and a restart of the promoted coordinator. The replay test restored the actual durable worker outbox from before the acknowledged commit to simulate a lost reply. The identical result cleared the outbox after promotion, persisted epoch 2, and left the promoted head byte-for-byte unchanged.

On the M3 Max Mac (macOS 26.5.2 arm64, Rust 1.97.1, Hydra 0.1.0 debug with Iroh 1.5.0), a second loopback run used relay-only transport through local iroh-relay 1.7.0 and iroh-dns-server 1.5.0 with a private CA, disabled Mainline, and an endpoint allowlist. Killing the active left the last replicated head at revision 4. Promotion published revision 5 in 0.068 s. The replacement claim used attempt 3 instead of 2 after 0.979 s, reused 2,845 retained input bytes, and returned its signed result after 3.995 s from the fault. A cold worker used the original candidate list and completed a third task in 3.584 s. Recovery verification passed at revision 9. The initial replicated task completed in 0.441 s. This run used the Copy recipe, so the standby already held the result bytes as staged inputs.

| Verified output | Bytes | BLAKE3 |
| --- | ---: | --- |
| Before the fault | 1,048,576 | `0935b6ecd9de294eb1861eac7864a63c782c73b7e20de62c88671af09bf472ff` |
| Reissued after promotion | 1,048,577 | `fdbbe898ffd31392932bde71d1be1833faae587064b5d9b485fcb4ff609fe3d7` |
| Cold worker | 1,048,578 | `faad7183d451a5d21b65fba9356ef9f7aa15c92b579ce1851939db8cc348e486` |

- `cargo fmt --all --check`
- `cargo test --workspace --all-features --locked --offline` (88 passed)
- `cargo test -p hydra --no-default-features --locked --offline` (16 passed)
- `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`

The relay-only run above used separate directories on one host. It predates replacement bootstrap and replication measurements.

## Phase 3 standby replication · December 13, 2026

`sign-authority` binds the project, generation, epoch, and coordinator endpoint keys. `bootstrap-standby` freezes the standalone coordinator at revision 1 and verifies the recovery set on both copies. `serve-standby` accepts replication only from the authorized active. The normal `serve-coordinator` and `work-remote` path synchronously replicates lease claims and accepted results. It publishes the active's next revision after the standby confirms the exact durable revision and digest. The active checks the standby before serving work and reconciles when its local head is behind. [Run guide](phase-3.md#run-with-a-standby)

On the M3 Max Mac (macOS 26.5.2, arm64, Rust 1.97.1), Hydra 0.1.0 with Iroh 1.5.0 passed the loopback replication test using separate coordinator directories. Bootstrap preserved a previously accepted result and its signed evidence. A blocked standby output write left both heads at revision 2 with the faulted task still pending. The retry used a retained 17-byte prefix, committed revision 3, and left identical heads and a verified 65-byte output with BLAKE3 `2716b488df8e975ada80deeeb3961e2a3de87d22177b64141eadad2616a3ea50`. Restarting the active with a valid revision 2 head recovered revision 3 from the live standby. The test also rejects the wrong standby endpoint key and detects revision metadata damage during offline recovery verification.

- `cargo fmt --all --check`
- `cargo test --workspace --all-features --locked --offline` (80 passed)
- `cargo test -p hydra --no-default-features --locked --offline` (14 passed)
- `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`

Bootstrap seeds the standby on disk before deployment.

## Phase 3 kickoff · December 13, 2026

The design starts with one active coordinator, one synchronously replicated standby, and operator-triggered promotion. The standby serializes replication and the epoch change so acknowledged results survive promotion and the former primary cannot commit after it. A promoted coordinator reports single-copy durability until a verified replacement standby is installed. The design also specifies worker reconnect and result replay, reassignable inference replica slots, and the fault matrix for sign-off. [Phase 3 design](phase-3.md)

`hydra verify-recovery <coordinator> <project_key>` checks one locked disk snapshot. It verifies the signed catalog, task inputs, pinned models, leases, accepted result evidence and artifacts, and stored inference decisions. The CLI integration test copies the coordinator directory and removes the source, then checks a healthy snapshot, missing files, same-size artifact corruption, and a damaged result signature. Each check preserves state and artifact bytes. The command verifies contents. Authority and freshness checking belong to the next implementation step.

On the M3 Max Mac (macOS 26.5.2, arm64, Rust 1.97.1), the following checks passed on Hydra 0.1.0:

- `cargo fmt --all --check`
- `cargo test --workspace --all-features --locked --offline` (76 tests, including local Iroh 1.5.0 loopback)
- `cargo test -p hydra --no-default-features --locked --offline` (14 tests)
- `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`

## Phase 2 sign-off · December 13, 2026

Reviewed and signed off by the project owner at commit `743725a` against the [Phase 2 exit criterion](../DESIGN.md#development-roadmap) ("Multiple heterogeneous machines complete a shared batch with validated, deduplicated results"), the [first concrete experiment](../DESIGN.md#first-concrete-experiment), and the Phase 2 architecture invariants (`hydra-protocol` has no networking or ML runtime dependencies; `Transport::call`, `bulk_connection`, `upload_bulk`, and `FilteredLookup` enforce the configured `Policy` and relay allowlist across reconnects). All local checks passed on the Mac (macOS 26.5.2, arm64, Rust 1.97.1): `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline` (76/76), `cargo test -p hydra --no-default-features --locked --offline` (14/14), `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, `python3 -B scripts/hydra-services-test.py` (131/131), `python3 -B scripts/p1-separate-uplink-test.py`, and `python3 -m py_compile spikes/phase2-inference/benchmark.py`. `cargo zigbuild` was not re-run during this review (last passed on the `743725a` tree during [cold transfer verification](#phase-2-cold-model-transfer--december-13-2026)).

- **Phase 2 deliverable and exit criterion satisfied.**
  - **Supported model and inference backend.** Pinned `SmolLM2-1.7B-Instruct` Q4_K_M GGUF (`1,055,609,536` bytes, verified by BLAKE3 and SHA-256) and locally installed, operator-approved `llama.cpp` `b13171` (`88405c1`) `llama-server` subprocesses verified by SHA-256 before execution.
  - **Heterogeneous batch execution with validation and deduplication.** Three distinct architectures/backends (Metal Mac, SSE4.2 NUC without AVX, arm64 NEON EC2) completed both the [12-shard GSM8K pilot](#phase-2-three-host-pilot--december-12-2026) (28 accepted completions, 18 min 17.5 s) and the [36-shard longer-generation batch](#phase-2-sustained-throughput--december-13-2026) over `hydra.metastatic.org` (105 accepted completions, 1 h 30 min 50 s, 0 deadline hits), with 2-of-3 quorum/tiebreak consensus, independent GSM8K scoring, live process-group lease recovery, and live exact-replay deduplication.
  - **Cold model distribution and resume.** `work-remote` fetched the `1,055,609,536`-byte GGUF over `hydra/bulk/1` from Mac to NUC (`309.872 s` cold transfer), resumed from `134,231,612` retained bytes after interruption (`285.202 s` suffix), verified size, BLAKE3, and SHA-256 before publishing, reused the warm cache (`0` bytes in `3.499 s`), and left one accepted result across restarts.
  - **Measurements vs. single-machine baseline.** Serial Mac baselines (`42.7 s` for 12 shards; `141.59 s` for 36 shards), NUC thermals (`70 °C` peak), EC2 Standard CPU credit exhaustion and recovery, and relay socket byte counters (`>= 9,113,494` sent / `>= 7,678,532` received) are recorded.
- **Carried-forward items (non-blocking for Phase 2 sign-off).**
  - **Single-authority and static replica slots (Phase 3 scope).** `ReplicaSet` binds each shard to fixed slots (`rotating_workers`), so a permanently offline worker stalls its assigned shards, and the coordinator has no failover or artifact replication yet.
  - **Catalog RPC size limit.** The 1 MiB response limit prevents publishing all 1,319 GSM8K shards with embedded v1 recipes in one catalog.
  - **LAN public-address catalog timeouts and signal handling.** Mac and NUC hit catalog timeouts against `hydra.metastatic.org` over the public address on the shared LAN (worked around via local TLS forwarders during the sustained run), and stopping a running worker cleanly requires signaling its process group so `llama-server` exits immediately.
  - **Accuracy / quorum tuning (Phase 4+ scope) and Phase 1 carry-forwards.** SmolLM2-1.7B GSM8K exact match (`1/12` and `5/36`) and cross-hardware agreement (`8/12` and `3/36` initial) reflect model/recipe behavior on greedy cross-backend inference; Phase 1 carry-forwards (worker resource policies, CLI gossip refresh, partial-byte chunk verification) remain open.

## Phase 2 sustained throughput · December 13, 2026

The distributed batch reached terminal decisions on all 36 GSM8K shards in 5,450.23 s (1 h 30 min 50 s). The coordinator verified and accepted 105 signed completions, comprising 72 initial replicas and 33 tiebreaks. Three initial pairs agreed. The final report contains 13 consensus decisions and 23 unresolved shards. Five consensus answers matched the dataset references. Every execution completed within its deadline.

The Mac screened all 1,319 prompts with the pinned v1 recipe and generated completions for all 1,207 within the 160-token prompt cap. Six reached at least 160 generated tokens and two reached the 192-token limit. The workload included all six and the next 30 longest observed rows. In the distributed run the Mac generated up to 192 tokens, the NUC up to 135, and EC2 up to 151. The longest-output selection stresses throughput and yields a workload-specific agreement and accuracy result.

The ordered zero-based rows were `409,825,746,242,586,110,533,167,1040,31,350,228,289,1202,818,250,903,295,513,132,1238,299,528,1123,441,666,1072,470,787,1044,116,402,1003,509,1157,254`.

The coordinator and all workers used `hydra.metastatic.org` with relay-only Iroh, HTTPS relay 1.7.0, and pkarr lookup 1.5.0. The first launch stopped after Mac and NUC catalog requests timed out via the public address. The measured batch started with a fresh signed catalog and empty result state. Scoped loopback CONNECT forwarders sent the Mac's TLS connections to the NUC over the LAN and the NUC's own TLS connections to its local listeners. EC2 connected directly to the public hostname on its separate uplink. All four Iroh endpoints stayed on the participant relay. The Mac and NUC benchmark builds enabled Iroh's process-local proxy support in a scratch source copy. All hosts used Hydra 0.1.0 based on `b725e22`, Rust 1.97.1, Iroh 1.5.0, and the verified warm SmolLM2-1.7B-Instruct Q4_K_M GGUF.

| Worker | Platform and backend | Accepted initial + tiebreak | Median execution (range) | Generated tokens median (max) | Peak sampled RSS |
| --- | --- | ---: | ---: | ---: | ---: |
| M3 Max Mac | macOS 26.5.2 arm64, Metal, 99 GPU layers | 24 + 9 | 0.953 s (0.786–1.420) | 116 (192) | 1,230 MiB |
| Celeron N4020 NUC | Ubuntu 22.04.5 LTS, `5.8.18-glk`, x86-64 SSE4.2 | 24 + 12 | 136.400 s (90.813–254.274) | 21.5 (135) | 1,155 MiB |
| EC2 Graviton2 `t4g.small`, `us-west-2` | Ubuntu 24.04.5 LTS, `7.0.0-1021-aws`, arm64 NEON | 24 + 12 | 39.136 s (11.860–103.846) | 15 (151) | 1,616 MiB |

Each worker ran llama.cpp `b13171` (`88405c1`) with two threads. The binary SHA-256 values were `23be56d1b83d4d1ee82befd35e1f24340e601e9e3aae4121b4c58eb1ad5f1932` (Mac), `f4c169e398d1f640438fbb388d922fe2b4110c2a54b1f0cc453f141ae95e1bfc` (NUC), and `6cd3f2c1bef7ff072dd56b9f7fc9059f109db5886ff6891ccce2fc8322bfb7d7` (EC2).

The NUC executed for 5,395.850 s of the batch and set the completion pace. Five-second samples during inference put its package temperature at 52–70 °C, with a 61 °C median, and CPU use averaged 1.96 cores across consecutive samples of the same process. Available memory reached a sampled minimum of 2,846 MiB on the NUC and 399 MiB on EC2. Generated tokens divided by execution time, including model startup and prompt evaluation, were 123.831/s on the Mac, 0.288/s on the NUC, and 1.155/s on EC2.

EC2 ran on Standard CPU credits. The CloudWatch 5-minute balance fell from 2.106 credits in the 19:50 UTC bucket to zero at 19:55 UTC, while queued work remained. Mean CPU utilization fell from 35.7% in the 19:50 bucket to 19.9%, 19.9%, and 19.9% in the next three buckets. The balance rose as EC2 became intermittently idle between tiebreaks and reached about 23.3 credits at 21:20 UTC.

The accepted replicas account for 27,956 bytes of logical shard input and 50,478 bytes of signed output. Five-second samples of the four long-lived TLS sockets at the relay counted at least 9,113,494 acknowledged bytes sent and 7,678,532 bytes received. These counters include both relay legs, keepalives, protocol traffic and coordinator polling. Sampling excludes short connections and bytes outside the sampled intervals, and the aggregate gives no per-operation overhead. The coordinator's three-second status polling measured median lease issue to observed acceptance of 3.70 s on the Mac (16 observed leases), 137.84 s on the NUC (36), and 42.39 s on EC2 (36).

The same 36 rows completed serially on the Mac in 141.59 s. The baseline used one result per row and included one local coordinator setup and warm-cache verification per command. Median execution was 0.968 s, and total execution time was 35.948 s. The distributed wall time was 38.5 times the serial wall time with three hosts, signed replicas and quorum decisions. Median Mac execution stayed near the serial baseline during the distributed run.

The participant relay configuration and manifest matched their preflight SHA-256 values after restoration, and the relay and lookup services were active. The NUC test directory was removed. AWS confirmed the temporary stack was absent, the instance was terminated, and its root volume and security group were removed.

## Phase 2 cold model transfer · December 13, 2026

`work-remote` can fetch the pinned GGUF over `hydra/bulk/1` before claiming a lease. The coordinator authorizes the request against the signed project generation and enrolled Iroh identity. The worker resumes from retained bytes and verifies the exact size, BLAKE3 and SHA-256 before publishing the model. It verifies the published model during executor preflight. [Coordinator staging and worker commands](phase-2.md#run-a-live-batch)

The coordinator ran on the M3 Max Mac (macOS 26.5.2, arm64). The worker ran on the Celeron N4020 NUC (Ubuntu 22.04.5 LTS, kernel `5.8.18-glk`, x86-64 SSE4.2). Both ran release builds of Hydra 0.1.0 from the working tree based on `b725e22`, with Rust 1.97.1 and Iroh 1.5.0. The Mac's private allowlisted Iroh relay 1.7.0 and pkarr lookup 1.5.0 used HTTPS with a test CA. The NUC reached the loopback services through SSH reverse forwards on the shared LAN with Iroh set to relay-only.

The test hook (`--interrupt-model-after 134217728`) stopped the receiver after 134,231,612 bytes. The coordinator had issued no lease. The restarted worker requested the suffix at that offset, received 921,377,924 bytes, verified the model, and submitted a signed completion for GSM8K row 55. The NUC used llama.cpp `b13171` (`88405c1`, binary SHA-256 `f4c169e398d1f640438fbb388d922fe2b4110c2a54b1f0cc453f141ae95e1bfc`), with two threads and zero GPU layers.

| Trial | Starting offset | Model payload received | Transfer and staging sync |
| --- | ---: | ---: | ---: |
| Uninterrupted cold cache | 0 | 1,055,609,536 bytes | 309.872 s |
| Interrupted | 0 | 134,231,612 bytes | 43.913 s |
| Restart and resume | 134,231,612 | 921,377,924 bytes | 285.202 s |
| Warm cache | — | 0 bytes | 0 s |

The uninterrupted cold command exited in 328.301 s. The warm restart verified the cached model in 3.499 s. Transfer timings include opening the bulk stream and syncing staged bytes. Hash verification and inference are outside the transfer timing. `hydra inference verify-model` passed independently on both NUC caches. The coordinator retained exactly one accepted result across the repeated starts. The temporary services, tunnel, and NUC test directory were removed. The NUC participant relay and lookup stayed active.

Local verification on the M3 Max Mac passed `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline` (76 tests), `cargo test -p hydra --no-default-features --locked --offline` (14 tests), and `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`. `cargo build --release --locked --offline --features network` passed, as did `cargo zigbuild --release --locked --offline --features network` for `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`. The service and separate-uplink harness checks passed (`python3 -B scripts/hydra-services-test.py` and `python3 -B scripts/p1-separate-uplink-test.py`).

## Phase 2 exit evidence review · December 12, 2026

Reviewed at commit `edf9230` against the [Phase 2 exit criterion](../DESIGN.md#development-roadmap) ("Multiple heterogeneous machines complete a shared batch with validated, deduplicated results") and the [first concrete experiment](../DESIGN.md#first-concrete-experiment). All local checks passed on the M3 Max Mac (`cargo test --workspace --all-features --locked --offline` 73/73, `cargo test -p hydra --no-default-features --locked --offline` 14/14, `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, `cargo fmt --all --check`, `python3 -B scripts/hydra-services-test.py` 131/131, `python3 -B scripts/p1-separate-uplink-test.py`, and `python3 -m py_compile spikes/phase2-inference/benchmark.py`).

- **Covered by the pilot and test suite.** Three heterogeneous hosts (Metal Mac, SSE4.2 NUC, arm64 EC2) completed the 12-shard GSM8K batch using pinned `SmolLM2-1.7B-Instruct` Q4_K_M and `llama.cpp` `b13171`, with signed output validation, 2-of-3 quorum and tiebreaks, single-worker serial baseline comparison, NUC lease recovery after process-group interruption, and live exact-replay deduplication. Unit and Iroh loopback integration tests cover replica rotation, lease fencing, tiebreak gating, coordinator restart persistence, conflicting/foreign/corrupt rejections, and binary/model preflight checks.
- **Unmeasured or unimplemented items.**
  - **Cold model transfer (`1,055,609,536` bytes).** The pilot pre-staged the model locally. The [cold-transfer follow-up](#phase-2-cold-model-transfer--december-13-2026) covers this gap.
  - **Sustained heterogeneous throughput.** The 12 pilot shards generated 2–38 tokens, and EC2 `t4g.small` credits rose while waiting on the NUC. The [sustained follow-up](#phase-2-sustained-throughput--december-13-2026) measured a longer workload and credit exhaustion.
  - **Pilot topology and resilience limits.** The 3-host pilot reached Mac-hosted relay and lookup services over SSH reverse forwards rather than `hydra.metastatic.org`. In `ReplicaSet`, each enrolled worker is pinned to a fixed slot per shard (`rotating_workers`), so one permanently offline worker stalls any shard where it holds an initial or needed tiebreak slot. The 1 MiB catalog RPC limit prevents publishing all 1,319 GSM8K rows with embedded recipes in one batch, and `hydra` still expects process-group termination signals so `llama-server` does not stay running.

**Decision (December 12, 2026):** Measure the remaining Phase 2 gaps before Phase 2 sign-off rather than signing off on the 12-shard pilot alone.

## Phase 2 three-host pilot · December 12, 2026

The Mac coordinator ran the twelve default GSM8K shards with three enrolled workers. Each machine ran Hydra 0.1.0 from the working tree based on `4e54715`, built with Rust 1.97.1 and Iroh 1.5.0. The workers verified the pinned SmolLM2 GGUF before claiming. The Mac hosted an allowlisted Iroh relay 1.7.0 and pkarr lookup 1.5.0 with a private CA and Mainline disabled. The NUC and EC2 reached the services through SSH reverse forwards to local sockets. All work used relay-only Iroh. The participant relay stayed outside the pilot.

| Worker | OS and backend | Threads / GPU layers | llama.cpp `b13171` binary SHA-256 |
| --- | --- | --- | --- |
| M3 Max Mac | macOS 26.5.2, arm64, Metal | 2 / 99 | `23be56d1b83d4d1ee82befd35e1f24340e601e9e3aae4121b4c58eb1ad5f1932` |
| Celeron N4020 NUC | Ubuntu 22.04.5, kernel `5.8.18-glk`, x86-64 SSE4.2 without AVX | 2 / 0 | `f4c169e398d1f640438fbb388d922fe2b4110c2a54b1f0cc453f141ae95e1bfc` |
| Graviton2 `t4g.small`, `us-west-2` | Ubuntu 24.04.5, kernel `7.0.0-1021-aws`, arm64 NEON | 1 / 0 | `6cd3f2c1bef7ff072dd56b9f7fc9059f109db5886ff6891ccce2fc8322bfb7d7` |

The batch reached a terminal decision on all twelve rows in 1,097.5 s after starting the workers. The coordinator accepted 24 initial executions and four tiebreaks. Eight initial pairs agreed. The tiebreak on row 385 reached consensus, while rows 715, 1045, and 1265 remained unresolved. Of the nine consensus answers, only row 166 matched the GSM8K reference. All 28 completions hit EOS, with 104–159 prompt tokens, 2–38 generated tokens, and zero deadline hits.

| Worker | Initial + tiebreak | Cache verification | Median server startup | Median execution (range) | Peak sampled RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mac | 8 + 0 | 2.80 s | 0.23 s | 0.393 s (0.319–0.484 s) | 1,230 MiB |
| NUC | 8 + 1 | 9.60 s | 4.03 s | 113.74 s (94.96–145.16 s) | 1,155 MiB |
| EC2 | 8 + 3 | 5.51 s | 8.09 s | 21.84 s (17.46–24.20 s) | 1,612 MiB |

Initial leases were issued up to 9.1 s after batch start on the Mac, 161.1 s on EC2, and 865.4 s on the NUC. The NUC figure excludes the recovered lease, which was issued during the interruption check before batch start. Acceptance sampled every three seconds gave median lease-to-observed-acceptance times of 3.17 s on the Mac (three samples), 125.11 s on the NUC (eight samples), and 24.42 s on EC2 (eleven samples). EC2 used Standard CPU credits. The latest available pre-run sample averaged 2.42 credits. Four five-minute samples during the batch averaged 1.87, 3.47, 5.07, and 6.75 credits. Available memory reached a sampled minimum of 400 MiB on EC2 and 2,868 MiB on the NUC. The unique executions used 7,933 bytes of shard input and 9,268 bytes of signed output artifact payload. The exact replay added 322 output bytes. These figures exclude protocol overhead and pre-staged model transfers.

The single-worker Mac baseline completed the same twelve prompts serially and took 42.7 s including cache verification before each command and local coordinator setup. Median execution was 0.395 s, with a range of 0.378–1.288 s. The distributed batch's elapsed time reflects replica scheduling and the NUC's longer inference times, while the Mac's median execution stayed close to the serial baseline.

The NUC process group was stopped after llama.cpp was ready on row 55. The restarted worker recovered the original 15-minute lease and the coordinator committed one result for that replica. After all rows reached a decision, an enrolled Mac endpoint replayed one exact signed result and artifact over the live relay. The coordinator acknowledged it, with identical status and verified observations before and after the replay. The Mac-hosted pilot services stopped and the NUC pilot directory was removed. The NUC's participant relay and lookup units were active afterward.

The AWS CLI session expired during teardown. The guest accepted a poweroff command over SSH after the instance identity was verified. After the owner signed in, the stack was deleted: the stack is absent, the instance is terminated, and the root volume and security group return NotFound.

## Phase 2 backend and model research · December 12, 2026

These notes are from a research subagent run on December 12, 2026. It checked primary sources but could not verify some items, which are marked below.

- **llama.cpp.**
  - Release tags look like `b13171` (December 11, 2026) and are cut several times a day. Pin an exact tag.
  - A default build targets the build machine's CPU. A portable build needs `-DGGML_NATIVE=OFF`. A build without AVX for SSE4.2-only CPUs is expected to work but was not verified.
  - There is no documented deterministic mode. Greedy outputs can vary with thread count, BLAS threading, batch size, and hardware.
- **Rust bindings.** The `llama-cpp-2` crate was at 0.1.161 (November 3, 2026). It is active but pre-1.0, and it vendors llama.cpp. The project chose a subprocess instead, to keep C++ out of the Rust build and to isolate crashes.
- **Model candidates, all Apache-2.0.**
  - SmolLM2-1.7B-Instruct: official Q4_K_M of 1,055,609,536 bytes. Its data is public, including FineWeb-Edu, DCLM, The Stack, smoltalk, and UltraFeedback.
  - SmolLM2-360M-Instruct: official Q8_0 of 386,404,992 bytes.
  - Qwen3-1.7B: official Q8_0 of 1,834,426,016 bytes. Its training data is undisclosed.
  - Qwen3.5-0.8B and 2B: released in 2026.
  - Granite 4.0 350M and 1B: no official GGUF, and they use the `granitemoehybrid` architecture.
  - OLMo 2 0425 1B: fully open data. Its GGUF availability was not verified.
  - Gemma and Llama 3.2 were excluded because their licenses are not OSI-style.
- **Dataset.** GSM8K (`openai/gsm8k`) is MIT-licensed. It has 7,473 train and 1,319 test problems, and each answer ends with `#### <number>`.
- **Hosts.** The NUC has a Celeron N4020 with 2 cores, 4 GB of RAM, and SSE4.2 only. The maintainer Mac has an M3 Max with 48 GB of RAM. A `t4g.nano` is too small for inference, and a `t4g.small` (2 GB) is the smallest practical EC2 worker.

## Phase 2 decisions · December 12, 2026

The project owner chose these:

- **Backend: llama.cpp as a subprocess.**
  - Pin a llama.cpp release tag. Build a binary for each platform: Metal on Apple Silicon, NEON on arm64 Linux, and a build with AVX, AVX2, FMA, and F16C off for the Celeron N4020 NUC, which has SSE4.2 only.
  - Verify each binary by SHA-256. Workers run only a locally installed, approved binary, and never a binary supplied by the project.
  - Enforce local limits by managing the child process.
- **Model: SmolLM2-1.7B-Instruct, GGUF Q4_K_M,** from the official `HuggingFaceTB/SmolLM2-1.7B-Instruct-GGUF` repository. The file is about 1.06 GB, under Apache-2.0, with published pretraining and post-training data. Pin the model file by SHA-256 and distribute it as a content-addressed artifact.
- **Dataset: GSM8K test split,** with 1,319 problems under the MIT license. Use greedy decoding. Validation and deduplication compare the final number extracted from each replica, not the generated text.
  - llama.cpp gives no guarantee of bitwise reproducibility across thread counts, CPU architectures, or Metal and CPU. So a token-level match across hardware is not expected.

The [research notes](#phase-2-backend-and-model-research--december-12-2026) list the alternatives that were considered.

## Phase 2 feasibility · December 12, 2026

SmolLM2-1.7B Q4_K_M ran under pinned llama.cpp `b13171` on the Metal Mac, the no-AVX NUC, and an arm64 `t4g.small`. The NUC took 82.6–144.9 seconds per matched prompt, so the matched comparison used two rows with two repeats per thread count. The Mac and EC2 also completed all eight rows. All hosts repeated their output across thread counts. Across hosts, only one of the two matched answers agreed everywhere, and both answers were wrong. [Build hashes, timings, memory, and agreement](../spikes/phase2-inference/README.md#december-12-2026-run)

Start the distributed test with one prompt per shard, a cached model, a 10-minute execution deadline, and a 15-minute lease. Run two replicas and use a third on disagreement or invalid output. Score against the GSM8K references independently of consensus. The timings do not include network transfer. Sustained throughput and a production quorum still need larger samples. [Initial distributed settings](../spikes/phase2-inference/README.md#initial-distributed-settings)

## Phase 2 recipe and validation · December 12, 2026

The v1 inference types pin llama.cpp, the exact GGUF, the GSM8K test split, and greedy generation. The `hydra inference` subcommands verify and pre-stage the model, prepare a twelve-shard pilot, and score trusted replica evidence offline. The verified cache handles the 1,055,609,536-byte GGUF. The pilot pre-stages it outside the Phase 1 per-input transfer limit. The report shows initial replica agreement, tiebreaks, and unresolved rows alongside separately scored GSM8K accuracy. [Recipe and pilot guide](phase-2.md)

On the M3 Max Mac (macOS 26.5.2, arm64, Rust 1.97.1), the CLI staged and reopened the full pinned GGUF, checked its BLAKE3 and SHA-256, and built the plan from the pinned dataset. A loopback smoke test used Metal llama.cpp `b13171` (`88405c1`, binary SHA-256 `e120ac259b13d95cdde94ef4aeab06265b448c17d182aa62e2e26809c828ca7e`). The twelve pilot prompts fit at 104–159 tokens after replacing two over-cap candidates. The offline validator processed one completion per row, with ten valid numbers, one malformed answer, one token-limit stop, and one correct vote. The smoke supplied no cross-worker agreement evidence.

The CLI also parsed all 1,319 GSM8K references and passed an offline replay and quorum check with synthetic replicas. `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline`, and `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings` passed on that Mac. The existing Phase 1 network checks in the workspace suite use local peers.

## Phase 2 execution and replica scheduling · December 12, 2026

`hydra inference publish` signs a batch from the pinned dataset and initializes the coordinator. `work` and `work-remote` verify the pre-staged GGUF before claiming, use a locally approved `llama-server`, and reserve cleanup time within a 10-minute execution deadline. The coordinator uses a 15-minute lease and rotates the two initial assignments among the three enrolled workers. If the first two votes disagree or either is invalid, the third worker gets the tiebreak. The coordinator verifies signed output artifacts and records at most one terminal decision per generation and row. `hydra inference observations` exports verified evidence for the offline GSM8K scorer. [Live batch commands](phase-2.md#run-a-live-batch)

The signed Iroh loopback test uses three synthetic rows. It verifies replica rotation, a tiebreak after a coordinator restart, exact replay after a second restart, and refusal of conflicting results, foreign identities, and bad artifacts. A separate CLI test confirms that a missing or corrupt GGUF or an executable hash mismatch leaves the work unclaimed. The tests ran on the M3 Max Mac (macOS 26.5.2, arm64, Rust 1.97.1, Iroh 1.5.0).

On the same Mac, Hydra 0.1.0 release builds ran the twelve-shard GSM8K batch through Iroh loopback with three enrolled worker processes. Each used the pinned GGUF and Metal llama.cpp `b13171` (`88405c1`, binary SHA-256 `23be56d1b83d4d1ee82befd35e1f24340e601e9e3aae4121b4c58eb1ad5f1932`), with two threads and 99 GPU layers. Polling through the terminal decisions took 22.4 s. All 26 signed executions completed, with 23 EOS stops and three token-limit stops. Ten initial pairs agreed. Two rows used a tiebreak and remained unresolved. One of the ten consensus answers matched its GSM8K reference. In the interrupted-input check, the worker retained 181 bytes, recovered the original lease, and finalized that attempt after restart.

The same release build without network support completed two local replicas and committed consensus for row 55. The existing gossip test timed out in the combined suite during review. Its fixture now binds and advertises explicit IPv4 loopback sockets. Verification on the Mac passed these commands:

```sh
cargo test --workspace --all-features --locked --offline
cargo test -p hydra --no-default-features --locked --offline
cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings
cargo fmt --all --check
cargo zigbuild --release --locked --offline --features network \
  --target x86_64-unknown-linux-musl --target aarch64-unknown-linux-musl
```

Both Linux binaries printed `work-remote --help` in Docker on the Mac. A worker interrupted during inference should receive the stop signal as a process group. A signal sent only to Hydra can leave its subprocess running.

## NUC services host · December 12, 2026

**The NUC serves `hydra.metastatic.org` with a production Let's Encrypt certificate and passed all 24 audit checks. An EC2 worker outside the home network completed relay-only work through it.**

**Certificate and external run.**
- **DNS and forwards.** The owner added the A record and forwarded TCP 80, 443, and 8443. DreamHost's authoritative server and Google's resolver answered at once. Cloudflare's resolver still held its negative-cache entry.
- **Staging test.** A certbot-mode install with `--staging` got a staging certificate through HTTP-01. That proved the port 80 forward and the pre and post hooks. The audit passed 24/24.
- **Renewal dry run.** `certbot renew --dry-run` succeeded and left no `hydra-acme` rule behind. Without a terminal, certbot waits a random delay first, 411 s in this run.
- **Production.** After `certbot delete`, the production install got a certificate that expires March 12, 2027. The audit passed 24/24. `curl` reached `/ping` and `/healthz` with public trust.
- **Firewall.** The nftables backend ran with `--allow-any` and `--no-quic-addr-discovery`. The relay endpoint allowlist held two test keys.
- **NAT loopback.** The home router supports it, so the Mac reached the services by the public name.
- **External workload.** The coordinator ran on the Mac with no `--ca`, using a debug build of this tree. The worker ran on a `t4g.nano` in `us-west-2` with Ubuntu 24.04.5 and kernel `7.0.0-1021-aws`. It used a `hydra` arm64 musl build made by `cross-build` from this dirty tree, based on `acac3a7`. The project had two `Copy` tasks with 32 MiB synthetic inputs, relay-only.
  - The allowlisted worker completed task 1. The first run took 49 s, including SSH and process startup, with input and output both passing through the home uplink.
  - A worker key that was enrolled in the catalog but not on the relay allowlist timed out after 35 s and got no lease. The relay logged 12 `not authorized` rejections.
  - The allowlisted worker then completed task 2. `cache-get` followed by `cmp` matched both outputs to their inputs.
- **Teardown.** `ec2-test --name p1wk down` reported the stack absent, and AWS listed no running Hydra instances. The test keys, inputs, and bundles in the session scratchpad were deleted.

**Earlier on December 12: manual-cert test install.** This install passed all 21 audit checks.

- **Host.** x86-64 NUC with Ubuntu 22.04.5 LTS (desktop), systemd 249, and kernel `5.8.18-glk`. It is reached at its Tailscale address as user `atuonuc` with a sudo password. The NUC is shared: PostgreSQL, MinIO, vsftpd, Samba, and Tailscale also run on it. ufw is installed but inactive, and every netfilter chain accepts. Its other services rely on the home router's NAT. The owner keeps ufw off.
- **Binaries.** `iroh-relay` 1.7.0 and `iroh-dns-server` 1.5.0 come from `target/dist/amd64`, built by `scripts/cross-build` at commit `20f30b7`.
- **Bundle.** The test bundle had these settings: `--host hydra.metastatic.org`, manual mode with a 2-day private-CA certificate, `--firewall nftables`, `--allow 192.168.1.0/24`, `--no-quic-addr-discovery`, and two test endpoint keys.

**Changes for shared hosts.**
- `install` and `audit` accept `--ssh USER@HOST` and `--sudo-password-file`. The password goes only to the standard input of `sudo -S` and is removed from output. Remote commands run under `sh -c`, because the NUC login shell is zsh.
- The services log to their own journal namespace, `hydra-services`. Its limits are 6 days of retention, daily files, no syslog forwarding, and a daily rotate-and-vacuum timer. The host-wide journald configuration is no longer changed. The audit checks that it is untouched.
- `hydra-nftables.service` loads only `table inet hydra_services`. The installer no longer enables `nftables.service` and no longer edits `/etc/nftables.conf`. Ubuntu's stock file starts with `flush ruleset`, so that unit would remove other software's rules at each boot.
- There is a ufw firewall backend. It refuses to run when ufw is inactive, and it never enables or resets ufw.
- `--no-quic-addr-discovery` turns off QUIC address discovery. The audit checks only the sockets of the two services.
- `--cert-mode certbot` issues one certificate for both services with HTTP-01. Port 80 opens only while certbot runs. The deploy hook installs the certificate and restarts both services, and `certbot.timer` renews it. The Let's Encrypt account has no contact email. This mode has offline tests only.

**Review findings sent back to the subagent.** The ufw-only plan failed because ufw is inactive on the NUC. Enabling `nftables.service` was a ruleset-flush hazard. The remote commands needed to work under zsh.

**Observed on the NUC.**
- The first install attempt refused ufw and changed nothing.
- The nftables install passed all 21 checks, including `host-journald-untouched`. Tailscale's `ts-input` chain and the other tables stayed in place.
- The namespace journal and the vacuum timer worked on systemd 249.
- `/var/log/syslog` received only systemd lifecycle lines about the Hydra units, with no service output.
- `python3 -B scripts/hydra-services-test.py` ran 131 tests and all passed.

## Phase 1 policy-compliant services · December 12, 2026

**A self-hosted relay and lookup host passed all 19 policy audit checks and carried a relay-only `Copy` workload.** [Service guide](services.md) · [n0 findings](operator-policy.md#n0-public-services)

**Changes.**
- `scripts/hydra-services` has three commands, `render`, `install`, and `audit`. The templates are in `infra/services/`. The deployment has these features:
  - `iroh-relay` serves on TCP 443 and UDP 7842, and `iroh-dns-server` serves on TCP 8443. The DNS listener and the relay HTTP port are on loopback, and metrics are off.
  - Mainline is off and `RUST_LOG=info` is set.
  - Journald keeps entries for 6 days, rotates files daily, and runs a daily rotate-and-vacuum timer. Together these keep entries for 7 days at most. Forwarding to syslog is off.
  - An nftables source allowlist is required, or an explicit `--allow-any`.
  - The relay has an endpoint-ID allowlist (`access.allowlist`). It is required, or an explicit `--relay-open-access`.
- `audit` collects facts on the host without changing anything. It then evaluates them on the Mac against policy rules 1–6. `scripts/hydra-services-test.py` has 72 offline tests.
- `HYDRA_EC2_SERVICE_PORTS=open` opens the three service ports in the `ec2-test` security group. The host firewall applies the allowlist. The default stays SSH-only.
- `hydra` rejects relay and lookup URLs under `iroh.link` unless `--allow-public-services` is given for a synthetic control run. The check runs before any network activity.
- `scripts/__pycache__` is no longer tracked.

**Subagent output rejected in review.** The first journald settings allowed entries to live about 8 days, and the audit accepted that. The first relay accepted any endpoint. The n0 guard matched only three subdomains of `iroh.link`. All three were fixed before the live run.

**Live run.**
- **Hosts.** The coordinator and workers ran on the arm64 maintainer Mac (macOS 26.5.2, Rust 1.97.1). They used a debug `hydra` with the `network` feature, built from `acac3a7` plus this change. The services ran on one `t4g.nano` with the Ubuntu Server Minimal 24.04 arm64 AMI in `us-west-2`. The host had `iroh-relay` 1.7.0 and `iroh-dns-server` 1.5.0 from `scripts/cross-build` (commit `20f30b7`, hash-verified by `install`). A 2-day private-CA certificate named the host's IP address.
- **Install defects found and fixed.** The live install found two defects:
  1. Ubuntu Server Minimal has no `/etc/sysusers.d`. The installer now creates every parent directory and uses `useradd`.
  2. The packaged `/usr/lib/systemd/journald.conf.d/syslog.conf` sorted after the Hydra drop-in and set `ForwardToSyslog=yes` again. The audit detected this. The drop-in is now `zz-hydra-services.conf`.
- **Audit.** After both fixes, all 19 checks passed.
- **Workload.** The project had two `Copy` tasks with 8 MiB synthetic inputs and relay-only policy. The allowlisted worker completed both tasks. `cache-get` followed by `cmp` matched both outputs to the inputs.
- **Refused endpoint.** A second worker key was enrolled in the catalog but was not on the relay allowlist. It timed out after 33 s and got no lease. The relay logged `The relay denied our authentication (not authorized)` for its attempts.
- **Refused address.** A reinstall with an allowlist that excluded the Mac made TCP 443 and 8443 unreachable from the Mac, and SSH still worked. The audit passed against the new bundle. Against the previous bundle, it failed exactly the four checks for config, relay access, firewall allowlist, and bundle match.
- **Log finding.** At the default `info` level, the relay's warnings record the source socket for refused and errored connections. Some of these also carry an endpoint ID prefix. The DNS server logged no client addresses at `info`. The service guide and policy rule 3 now say this. The 7-day journal limit applies to these logs.

**Checks.** These checks passed on the maintainer Mac:
- `cargo fmt --all --check`
- `cargo test --workspace --all-features --locked --offline` (51 tests)
- `cargo test -p hydra --no-default-features --locked --offline` (2 tests)
- `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`
- `cargo build --features network --locked --offline`
- `python3 -B scripts/hydra-services-test.py` (72 tests)
- `python3 -B scripts/p1-separate-uplink-test.py`

`Cargo.lock` did not change. The rendered configs also started the real arm64 binaries in a `--network none` container. Both services answered HTTPS there.

**Not verified.**
- Let's Encrypt mode was not run.
- Manual certificates do not reload, so a renewal needs a restart.
- The `journalctl` flags of the vacuum timer ran on the host only once, at install.
- Host SSH records in `/var/log/wtmp` and `/var/log/btmp` are outside the deployment.

**Teardown.** `./scripts/ec2-test --name p1svc down` reported the stack absent. AWS reported that the security group no longer exists and listed no running Hydra instances. The keys, CA, bundles, and raw audit output were in the session scratchpad and were deleted.

## Phase 1 bulk result upload · December 12, 2026

- Workers send signed result metadata and stream the raw output over Iroh ALPN `hydra/upload/1`. Before upload, the coordinator checks the authenticated worker, recipe output, declared size, and live lease or exact replay. It verifies the transferred artifact and rechecks the lease before it durably accepts a new result. An exact replay verifies the complete bytes and returns the existing acknowledgment. [Run guide](phase-1.md#run-a-coordinator-and-worker-over-iroh)
- `Copy` uses the verified input as the deterministic output. `Blake3` keeps its existing output and signing encoding. New coordinators accept the legacy inline submission RPC. Upgrade coordinators before workers.
- The upload limit defaults to 128 MiB per artifact and is configurable with `serve-coordinator --max-output-bytes`. A coordinator permits four concurrent uploads. Uploads stage in anonymous files and start again at offset 0 after interruption. Cache import writes a second temporary copy before publishing. A complete upload can commit if an acknowledgment is lost, and an exact replay recovers the acknowledgment.
- On the arm64 maintainer Mac (macOS 26.5.2, Rust 1.97.1, Iroh 1.5.0), direct loopback CLI tests accepted and verified synthetic `Copy` outputs of 0 bytes and 2,109,497 bytes. Transport and coordinator tests covered interruption before the end of the stream, retry, short or trailing payload rejection, stale leases, malformed or oversized requests, and corrupt and exact replays.
- `./scripts/cross-build check` passed the local and four remote CLI tests on both Linux `amd64` and `arm64` in isolated `python:3.13-slim` containers with Colima Docker 24.0.9. An additional relay-only `Copy` completed on arm64 Linux kernel `6.5.0-15-generic` with no external network, using a Rust 1.97.1 release build, `iroh-relay` 1.7.0, and `iroh-dns-server` 1.5.0 with a private test CA and Mainline disabled. The worker submitted 8,388,671 bytes in 0.24 s including process startup and input download. The coordinator recorded one accepted signed result, and `cache-get` returned matching bytes. The container and test files were removed.
- `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline` (43 tests), `cargo test -p hydra --no-default-features --locked --offline` (2 tests), `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, and `cargo build --features network --locked --offline` passed. [Separate-uplink recovery results](#phase-1-separate-uplink-upload-recovery--december-12-2026)

## Phase 1 separate-uplink upload recovery · December 12, 2026

The coordinator ran on the arm64 maintainer Mac (macOS 26.5.2, Rust 1.97.1), with two `t4g.nano` workers and a third `t4g.nano` for services in `us-west-2`. All three EC2 hosts ran Ubuntu 24.04.5 LTS, kernel `7.0.0-1021-aws`. Hydra release builds used commit `20f30b7` and Iroh 1.5.0. `./scripts/cross-build build --arch arm64` and `./scripts/cross-build push` built and hash-verified the worker binaries. The services ran `iroh-relay` 1.7.0 and `iroh-dns-server` 1.5.0 with a temporary private CA, Mainline disabled, and relay-only policy on all Hydra endpoints. Service ports accepted traffic only from the Mac and the two workers' IPv4 `/32` addresses.

Each project ran one `Copy` task with a synthetic 128 MiB artifact. Worker A's egress was shaped to 48 Mbit/s so the cut could target an observed upload. The Mac measured bytes staged in the coordinator's anonymous file. A `/32` blackhole on worker A cut its route to the relay and lookup host while preserving SSH. Each cut had a detached restore timer, and the controller verified the route state before and after.

| Trial | Bytes staged at the cut | Observed outcome |
| --- | ---: | --- |
| Baseline | — | Worker A completed attempt 1. The worker downloaded the input and submitted the result in one run. |
| 42.9 s outage | 23,418,794 | The coordinator discarded the interrupted upload. The same worker process started a fresh upload and completed attempt 1. Verification finished 32.5 s after restoration. |
| 79.9 s outage | 23,740,817 | The worker exhausted its upload retry and exited. A new process reused the live lease and uploaded again from byte zero. Verification finished 27.7 s after restoration. |
| 92.1 s outage, 55 s lease | 24,002,449 | Worker B took attempt 2 after lease expiry and finished verification about 28 s before worker A's link returned. |

Every trial left exactly one accepted result. OpenSSL independently verified each Ed25519 signature, and `hydra cache-get` followed by `cmp` verified the bytes against the synthetic input. After restoration, a fresh worker A claim returned no task in all three outage trials. The recorded times include the test's bandwidth cap and local verification.

`./scripts/ec2-test down` and `status` confirmed all three test stacks absent. EC2 confirmed termination of all three instances and deletion of their root volumes and security groups. The temporary keys, inputs, and raw run evidence were removed.

## Phase 1 separate-uplink execution · December 12, 2026

**Remote execution, bulk input, and link-cut recovery passed between separate uplinks.** All 8 tasks were accepted with verified signed outputs. Two link cuts resumed from retained bytes without downloading them again.

**Setup.**
- **Coordinator:** the arm64 maintainer Mac (macOS 26.5.2, Rust 1.97.1, release build of `021becf`) on its home uplink.
- **Worker:** a `t4g.nano` on its own public IPv4 in `us-west-2`, running Ubuntu 24.04.5 LTS, kernel `7.0.0-1021-aws`, 2 vCPU and 406 MiB of memory.
- **Services:** a second `t4g.nano` ran `iroh-relay` 1.7.0 on HTTPS 443 with QUIC address discovery on UDP 7842, and `iroh-dns-server` 1.5.0 on HTTPS 8443. Both used a private CA certificate for the host's IP. Mainline was off, DNS stayed on loopback, and the services ran at the default log level. Their security group allowed those ports only from the Mac and worker `/32` addresses.
- **Builds:** the hosts ran static musl binaries from `scripts/cross-build`, with `hydra` SHA-256 prefix `af97bc8c6706e3d4`. `cross-build push` copied them and verified the hashes on both hosts.
- **Workload:** synthetic 128 MiB random inputs with the `Blake3` recipe and a 900 s lease.

**Relay-only baselines (3 tasks).** Each worker run fetched the catalog, claimed a task, downloaded and verified the input, and submitted a result. The runs took 5.10, 4.67, and 10.47 s, which is about 210, 230, and 103 Mbit/s of payload including process start. The worker interface received about 153 MB for each 134 MB input. After the first run, the relay counters showed 138 MB relayed in each direction. So the bulk data used the relay path.

**Process interruption.** A run stopped by `--interrupt-input-after 64 MiB` retained 67,153,432 bytes. The next run printed `resuming input … at offset 67153432`, received 75.8 MB, and its result was accepted after 18.5 s.

**45 s link cut.** A blackhole route to the services host was added after 33,568,622 bytes were staged and removed 45.0 s later. SSH from the Mac stayed up. The bulk stream hit its 30 s idle timeout, and the first in-process retry resumed at 34,424,900 bytes. The result was verified 19.5 s after restoration in the same process. The run received 153.3 MB in total, so no retained bytes were downloaded again.

**Long link cut.** The cut started after 33,572,879 bytes. The planned outage was 150 s, but the test harness failed. It read the interface from the route to the cut host, and the blackhole route left that lookup empty. The controller crashed and its restore thread stopped. The route was removed manually after 134.0 s. During the outage the worker process used all 3 retries: one idle timeout, then two 30 s open timeouts. It exited after 126.0 s with 34,719,681 bytes retained. A second process failed because the address lookup could not be reached. A third run, started manually 10.6 s after restoration, resumed at 34,719,681 bytes. Its result was verified 19.3 s after restoration. **This trial shows process-level resume, not unattended recovery.**

**Direct path.** With `--path-policy any` on both peers, under a second project with 2 tasks, the runs took 4.84 and 4.81 s. The relay forwarded only 418,779 bytes in total, so the data used a hole-punched direct path. The similar throughput suggests that the Mac uplink limited both policies.

**Operator view.** Over the session, the relay accepted 13 connections and sent 830,353,685 bytes. The lookup service recorded 4 pkarr publications and 14 successful HTTP requests. The one HTTP error was a manual probe.

**Teardown.** Both coordinators and both services were stopped. `./scripts/ec2-test --name p1svc down` and `--name p1worker down` reported both stacks absent. AWS listed no running Hydra instances, and both security groups were gone. Both coordinator processes exited with empty stderr. Their wrapper shells reported status 1 because they also received the SIGINT. Raw evidence, the CA, and the per-run keys stayed in the session scratchpad and are not in the repository.

## Phase 1 automated link-cut series · December 12, 2026

**The automated harness passed a 180 s outage with lease-expiry reassignment.** All five trial gates held: cut confirmed, worker-A survived the outage, route restored and verified, worker-A RPC healthy after restore, and exactly one result accepted from worker-B.

**Setup.** Coordinator on the arm64 maintainer Mac (macOS 26.5.2, Rust 1.97.1, debug `hydra` with the `network` feature, commit `a088794` plus the uncommitted harness and this handoff). Workers on two `t4g.nano` hosts in `us-west-2` (Ubuntu 24.04, kernel `7.0.0-1021-aws`, 2 vCPU, 406 MiB): worker-A `35.95.85.207`, worker-B `44.242.144.61`, running static musl arm64 binaries from `scripts/cross-build` (hash-verified push). Services on a third `t4g.nano` (`34.222.185.149`): `iroh-relay` 1.7.0 on HTTPS 443 with QUIC discovery on UDP 7842, `iroh-dns-server` 1.5.0 on HTTPS 8443, both with a 3-day private-CA certificate for the host IP. Mainline off, DNS on loopback, relay/dns metrics as shipped. The security group allowed TCP 443/8443 and UDP 7842 only from the Mac and worker `/32` addresses. Workload: synthetic 256 MiB random input with the `Blake3` recipe, 90 s lease, relay-only policy.

**Harness defects found live and fixed.** Three trial runs failed before the passing run, each fixed in `scripts/p1-separate-uplink` with a matching offline check in `scripts/p1-separate-uplink-test.py`: (1) the coordinator pretty-prints its startup JSON over three lines but the reader parsed one line at a time and then blocked forever on the silent pipe — the reader now buffers lines and parses the whole document with a deadline; (2) `ec2-test ssh` joins remote arguments into one shell line, so a pre-quoted worker command ran as a literal file name — the harness now passes separate argv tokens; (3) `ip route get` exits 2 with empty output once the blackhole exists, so the single-shot cut script (failsafe, cut, verify in one SSH round trip) reports confirmation from stdout and propagates only the cut's exit status. The harness also fails fast when the task settles before the cut and requires worker-B to hold a superseding lease before restoration completes. A dry run proved the detached failsafe removes the blackhole on its own.

**Passing run (12:45–12:49 local, ~4 min).** Worker-A staged 58,742,960 bytes against an 8 MiB cut threshold (detection latency at about 25 MB/s bulk throughput), then the blackhole took effect with an empty lookup as confirmation. Worker-B started after the 90 s lease expired, claimed attempt 2, and submitted while worker-A was still cut off. Worker-A logged 3 RPC timeouts during the 180 s outage and its process was still alive at restoration, past the ~126 s in-process retry budget. Restoration was verified with `ip route get`, and worker-A's polls stayed silent for 45 s after restore (no new timeout errors), showing a healthy post-restore control plane. Exactly one result was accepted: attempt 2 signed by worker-B. An independent `cache-get` on the coordinator host confirmed the 65-byte output equals the input's BLAKE3 digest plus newline. The relay served about 964 MB in each direction over 223 HTTP connections for the whole services session (one errored connection was a local validation probe without the CA); QUIC discovery saw no connections under the relay-only policy.

**Limits.** The 58.7 MB staged overshoot shows the cut still races the download at this throughput; a faster link would need a larger input or an earlier cut signal. Resume-from-partial was not exercised in this run (worker-A never resumed; worker-B downloaded fresh) — the December 12 manual trial covered that path instead. Relay byte totals are cumulative for the services session, not per-run. Worker-B's silent polling on an already-accepted task is expected and produces no log output.

**Teardown.** `./scripts/ec2-test --name p1svc down`, `--name p1wa down`, and `--name p1wb down` each reported their stack absent, and no Hydra-tagged instances remained in `us-west-2`. Raw evidence, the CA, and the per-run keys stayed in the session scratchpad and are not in the repository.

## Cross-built Linux binaries for EC2 · December 12, 2026

- `scripts/cross-build build` uses `cargo-zigbuild` 0.24.1 and zig 0.11.0 on the Mac to build static musl binaries for `amd64` and `arm64`. It builds `hydra` with the `network` feature, `iroh-relay` 1.7.0, and `iroh-dns-server` 1.5.0. The service crates come from the local Cargo registry cache. The script checks them against pinned SHA-256 values and the registry index. Each `target/dist/<arch>/manifest.json` records binary hashes, the Git commit and dirty flag, and the tool versions. [Cross-build guide](cross-build.md)
- `scripts/cross-build check` runs the cross-built `local_execution` and `remote_execution` tests and the service `--help` commands in a Linux container with no network. `push` copies a dist directory to an `ec2-test` host and verifies it with `sha256sum -c`. It has since worked against two `t4g.nano` hosts.
- `ec2-test` accepts `HYDRA_EC2_ARCH=arm64` with `t4g` sizes and the Ubuntu Server Minimal 24.04 arm64 AMI. The default stays `amd64` with `t3.nano`. A family that does not match the architecture is rejected. Parameter checks ran against a mocked AWS call. No AWS resources were created.
- The arm64 maintainer Mac used macOS 26.5.2, Rust 1.97.1, and Colima Docker 24.0.9. An offline `build` for both architectures took about 82 s. The `arm64` check passed natively in a Debian 13 `python:3.13-slim` container, with 1 local and 3 remote execution tests. The `amd64` check passed under emulation in about 6 s.

## Phase 1 resumable bulk input · December 12, 2026

- `hydra-network` has a bulk download protocol on ALPN `hydra/bulk/1`, separate from request/reply. One stream carries one transfer: the client sends the offset, the expected size, and an opaque request, and the server streams the remaining bytes. Open and idle timeouts replace the total RPC deadline. Bulk connections are cached per peer without holding a lock during a transfer, and they use the same relay and path-policy filter as RPC. The server serves at most 4 streams per connection. A handler refusal returns a typed `Refused` error. [Run guide](phase-1.md#run-a-coordinator-and-worker-over-iroh)
- `serve-coordinator` registers the bulk handler, which authorizes `BulkRequest::Input { lease }` once per stream. `Request::ReadInput`, the 256 KiB per-chunk RPC, and `Cache::read_chunk` are removed.
- `Cache::partial` stages downloads under `<cache>/partial/<digest>` with an exclusive lock. The worker syncs about every 8 MiB and on stop, resumes from the retained offset, and retries transient errors up to 3 times in an attempt. It publishes only after full size and BLAKE3 verification, and it deletes retained bytes that fail verification.
- CLI integration tests interrupt a 3 MiB transfer after 1 MiB with the hidden `--interrupt-input-after` hook. They verify that the rerun resumes at the retained offset and produces a verified result. They also verify that a flipped retained byte fails verification, deletes the partial file, and that the next run restarts at offset 0.
- On the arm64 maintainer Mac with macOS 26.5.2 and Rust 1.97.1, a release build over direct loopback interrupted a synthetic 256 MiB input after 128 MiB. The first process retained 134,219,148 bytes in 0.53 s, including startup. The second process resumed at that offset, verified the input, and had its signed result accepted in 0.69 s. This was a same-host loopback check, not a WAN measurement.
- `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline` (39 tests), `cargo test -p hydra --no-default-features --locked --offline` (2 tests), `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, and `cargo build --features network --locked --offline` passed on the maintainer Mac.
- Retained bytes are verified only as a whole artifact, so one corrupt byte discards the full partial file. Per-chunk verification, for example with a BLAKE3 outboard tree, would keep the valid prefix. Disk appends run on the worker's current-thread runtime.

## Phase 1 remote execution · December 12, 2026

- `serve-coordinator` and `work-remote` use the opt-in `network` feature. The signed catalog enrolls worker keys. Iroh authenticates the caller, and the coordinator checks input reads and submissions against the caller's lease. Repeated claims recover the live attempt and an identical result submission is idempotent. A later claim after expiry receives a new attempt. [Run guide](phase-1.md#run-a-coordinator-and-worker-over-iroh)
- Workers fetch input in 256 KiB chunks and publish to their cache only after full size and BLAKE3 verification. The worker's per-input limit defaults to 128 MiB. The coordinator verifies the uploaded `Blake3` output before accepting a result. Recovery reuses verified artifacts and restarts any unfinished input from the beginning.
- The CLI integration test rejects a worker outside the allowlist and a same-size corrupt artifact, then completes the original lease after the source bytes are restored. Coordinator tests cover stale attempts, cross-worker access, and exact-replay verification.
- On the arm64 maintainer Mac with macOS 26.5.2 and Rust 1.97.1, direct loopback and relay-only loopback both passed a synthetic 8 MiB run. The first worker was stopped with a live lease. A second worker got no task until expiry, then verified the input, returned a signed result, and left one accepted output. The hosted run used Iroh 1.5.0, self-hosted `iroh-relay` 1.7.0 and `iroh-dns-server` 1.5.0 with a private HTTPS CA and Mainline disabled. The pkarr proxy counted four successful GETs and one PUT.
- The same 8 MiB lease-expiry workflow passed with the coordinator on the maintainer Mac and the second worker on the x86-64 Ubuntu 22.04.5 LTS NUC, both using Rust 1.97.1. The NUC ran a `cargo build --features network --locked` build from the same sources. Reverse SSH forwarding over Tailscale let the NUC reach the same private HTTPS relay and pkarr services. The NUC verified the input with `cache-get`, and the Mac verified the single accepted signed output. The forwarding session and test services were stopped and the NUC test directory was removed. A native path across separate uplinks remains to be tested.
- `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline` (24 tests), `cargo test -p hydra --no-default-features --locked --offline` (2 tests), `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, and `cargo build --features network --locked --offline` passed on the maintainer Mac.

## Phase 1 catalog discovery · December 12, 2026

- `hydra-network` provides request/reply over Iroh with reusable per-peer connections, bounded network operations and shutdown, pluggable address lookup, and a durable replay guard for signed catalogs. The `network` feature enables `serve-project` and `fetch-project`. Hosted discovery uses explicit HTTPS relay and pkarr URLs and defaults to relay-only. The adapter filters relay URLs from RPC hints and configured lookup results against the configured relays. [Run guide](phase-1.md#fetch-a-project-catalog-over-iroh)
- The gossip helper exchanges untrusted update hints on topics derived from project signing keys. The CLI currently serves a fixed catalog through request/reply. Iroh Gossip 0.103.0 registers its own lookup, which can introduce relay URLs outside the adapter's filter. Wire subscriber-triggered fetches into participant operation after filtering that path or enforcing relay egress at deployment.
- On the arm64 maintainer Mac with macOS 26.5.2 and Rust 1.97.1, separate CLI processes fetched the same synthetic catalog twice and rejected an older signed catalog after the publisher restarted with the same endpoint key. Both direct loopback and relay-only loopback passed. The hosted loopback used Iroh 1.5.0, self-hosted `iroh-relay` 1.7.0 and `iroh-dns-server` 1.5.0 behind HTTPS with a private CA and Mainline disabled. The lookup proxy counted three successful GETs and two successful PUTs. All traffic stayed on the test host.
- `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline` (20 tests), `cargo test -p hydra --no-default-features --locked --offline` (2 tests), `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, and `cargo build --features network --locked --offline` passed.
- The same-host reconnect test restarts a publisher and reuses the reader process. The Phase 0 separate-network results below are the last WAN measurements.

## Phase 0 close-out · December 12, 2026

The project owner chose MIT OR Apache-2.0 for the code, specification, and documentation, and chose source from tagged Git commits as the Phase 1 distribution format. The owner also approved the [operator logging and retention policy](operator-policy.md). That policy sets a 7-day limit for identifying service logs and a 30-day limit for raw evidence. The repository gained `LICENSE-MIT`, `LICENSE-APACHE`, `README.md`, [distribution.md](distribution.md), and license fields in every manifest. The root and workspace crates set `publish = false`. The Apache-2.0 text matches the copy in the `anyhow` 1.0.105 and `serde` 1.0.230 crate sources (SHA-256 prefix `62c7a1e35f564068`).

### Checks

The checks ran on an arm64 Mac with macOS 26.5.2 and Rust 1.97.1.

- `cargo fmt --check`, `cargo build --locked --offline`, `cargo test --locked --offline --workspace` (12 passed), and `cargo clippy --locked --offline --workspace --all-targets -- -D warnings` passed in the root workspace.
- `cargo build --locked --offline` passed for `spikes/iroh` and `spikes/iroh-control`. `cargo metadata` reported `MIT OR Apache-2.0` for all five packages. The lockfiles did not change.
- `cargo package --list --locked --allow-dirty` listed `LICENSE-APACHE`, `LICENSE-MIT`, and `README.md`, excluded `*.local.md`, and produced no metadata warnings.
- The spikes' Clippy and tests were not rerun, because only their manifest metadata changed. The archived Veilid spike was not rebuilt.

## Iroh separate-network privacy and relay-only recovery · December 12, 2026

The Mac ran macOS 26.5.2 on arm64. A `t3.nano` peer with standard credits and a `t3.medium` build and service host with unlimited credits ran Ubuntu 24.04.5 LTS on x86-64 in `us-west-2`, kernel `7.0.0-1021-aws`. The Mac and peer had distinct public IPv4 egress. Rust 1.97.1 built the probes from the working tree based on `9c37ac3`. The source SHA-256 prefixes were `242f9950f0f5268a` for control and `5d25e264517bbd63` for transfer. Control used `iroh` 1.5.0 and `iroh-gossip` 0.103.0. Transfer used `iroh` 1.0.0 and `iroh-blobs` 0.105.0.

The service host served `iroh-relay` 1.7.0 and `iroh-dns-server` 1.5.0 behind two HTTPS listeners with a test CA. The lookup HTTPS proxy forwarded to the loopback pkarr server and recorded method, source socket, endpoint key in the URI and byte counts. Its DNS listener stayed on loopback and Mainline was off. The service security group allowed both HTTPS ports from the test participants' `/32` addresses. The peer allowed SSH from the Mac. The workload was synthetic, and the control and transfer trials ran serially.

### Control-plane exposure

One Mac-publisher to EC2-reader trial per policy completed eight verified fetches, 24 matched echo calls and eight gossip callbacks. Both trials observed relay paths. The lookup proxy saw the publisher's `PUT` from the Mac's public egress and the matching `GET` from the peer's public egress. Each checked signed TXT record contained one relay URL and zero IP address fields. The relay paired the two public egress sockets with authenticated endpoint ID prefixes in its connection trace. These measurements define the operator exposure that persists when direct peer transport is disabled. N0's public relay retention is outside this measurement.

### Relay-only artifact recovery

**The relay-only recovery gate passed 5/5.** The [recovery harness](phase-0.md#run-the-iroh-ec2-recovery-trials) cut the EC2 receiver's namespace link after at least 8 MiB arrived and before publication. It kept SSH reachable and restored the route in every trial. The gate allows one same-store retry and requires four verified completions within 125 s of restoring the link.

| Attempt | Interface bytes at cut | Outage (s) | Bytes retained on retry | Verified after restoration (s) |
|---|---:|---:|---:|---:|
| 1 | 9,364,382 | 20.016 | 8,339,456 | 21.571 |
| 2 | 9,031,277 | 20.016 | 7,995,392 | 21.063 |
| 3 | 9,265,369 | 20.016 | 7,929,856 | 21.365 |
| 4 | 8,938,241 | 20.016 | 7,897,088 | 61.668 |
| 5 | 8,574,220 | 20.016 | 7,405,568 | 96.826 |

The initial receiver reported a lost connection in each trial. All five retries used the original store, the same pinned relay URL and the same CA. They started 9.940–10.254 s after restoration. The three fastest retry requests took 8.887–9.018 s. The other two took 46.287 s and 81.579 s. The cause of the slower requests remains undetermined. Both endpoint logs showed relay paths with no reported direct paths or lost events. Every output matched the 128 MiB source BLAKE3 `e66d34ca5a36dfa692903a66d66fd1d9c87bd553c32fbf7d3960542f4cda3257`. The fresh relay's counters reported 693,195,990 bytes sent over these trials, including transport overhead and interrupted requests.

**Decision.** The tested self-hosted relay and lookup configuration meets the relay-only path and artifact recovery gates. The measured operators can associate endpoint activity with public egress addresses, and the lookup operator can see requested endpoint IDs. Use that exposure model when choosing a deployment's operators and retention policy. The public n0 services' production log retention remains unverified. The earlier separate-network control-plane series supplies the repeated control discovery and recovery evidence.

Linux binary SHA-256 prefixes were `8f50a5198ea92e3c` (transfer), `1e351d1da5197e22` (control), `f79f7ceeb6449298` (relay) and `52a10e497917630a` (lookup). The builds used the pinned manifests and lockfiles. Raw evidence was stored privately.

### Teardown

`./scripts/ec2-test --region us-west-2 --name NAME down` completed for both trial stacks. CloudFormation reported both stacks absent. EC2 reported both instances terminated and confirmed removal of both root volumes and security groups.

## Iroh operator exposure · December 12, 2026

The control and transfer probes ran on one arm64 Mac with macOS 26.5.2 and Rust 1.97.1. The checkout was based on `9c37ac3` with the changes from this run. Control source SHA-256 starts with `242f9950f0f5268a`. Control used `iroh` 1.5.0 and `iroh-gossip` 0.103.0. Transfer used `iroh` 1.0.0 and `iroh-blobs` 0.105.0. Both used a loopback `iroh-relay` 1.7.0 in plain HTTP development mode. The control probe used a loopback `iroh-dns-server` 1.5.0 with Mainline disabled. The first setup attempt timed out online. Adding the complete loopback URL to the relay server's `relay_urls` enabled the handshake and the next attempt passed. All workloads were synthetic.

| Operator view | Observed on loopback |
|---|---|
| Lookup | An HTTP proxy in front of the pkarr server observed the client source socket, the endpoint ID in successful `PUT` and `GET` paths, and signed packet lengths. The publisher's DNS TXT record contained one relay URL and zero IP address fields in each policy. Source socket exposure remained under both policies. The control probe now sets that publication filter explicitly. |
| Relay | Connection traces associated each endpoint ID prefix with its source socket and timestamp. Both endpoints appeared again after restarting the relay. Server byte and packet counters advanced before and after restart. These measurements show what a relay operator can collect when tracing is enabled. |
| Peers | The control probe selected direct and relay paths under `any`. With `relay-only`, both processes observed relay paths and the same reader verified a newer record, completed an echo and received a gossip callback after a one-second relay restart. The transfer probe generated a ticket with zero IP address hints and one relay hint. |

The relay-only transfer interrupted a synthetic 128 MiB download after the relay had forwarded 5,366,634 bytes, before output publication. The transfer source SHA-256 started with `30669238065d689a`. The relay stayed stopped for two seconds. The same receiver finished and verified BLAKE3 `e66d34ca5a36dfa692903a66d66fd1d9c87bd553c32fbf7d3960542f4cda3257` 5.025 s after the replacement relay listener was ready. Both probes logged relay paths throughout. The transfer policy disables IP transports and public lookup on both endpoints. When given a `--relay-url`, it filters mixed tickets to that URL and rejects tickets lacking it before opening the endpoint or store, including on a cache hit. The [EC2 recovery harness](phase-0.md#run-the-iroh-ec2-recovery-trials) now carries this policy and the optional relay CA through a retry and checks path evidence at both endpoints.

A second 128 MiB loopback run used the same relay version over HTTPS with an explicit private CA and transfer source SHA-256 `5d25e264517bbd63`. The relay had forwarded 3,428,588 bytes at the cut. The original receiver verified the same hash 5.852 s after the replacement relay listener was ready, with relay paths on both sides. In a separate interruption, a receiver stopped by SIGINT left 2,392,064 bytes in its store. The retry reused those bytes and verified the output with the same relay configuration.

The loopback tests establish observable fields at self-hosted services and a working relay-only path after a relay restart. The [separate-network series](#iroh-separate-network-privacy-and-relay-only-recovery--december-12-2026) measured public egress and artifact recovery. N0 documents IP address, timing and volume visibility and recommends dedicated infrastructure when operators need to control privacy. Use the public relays for synthetic controls and use the self-hosted services to evaluate a deployment with a defined operator logging policy. Processes and listeners were stopped after each local test. Raw evidence stayed in private temporary storage. [Iroh security and privacy](https://docs.iroh.computer/deployment/security-privacy)

## Dependency and package review · December 12, 2026

`cargo tree --locked --target TARGET -e normal,build` covered the selected dependency graphs. Counts include build dependencies and distinguish package versions. Hydra's local crates are excluded from the totals. Every registry crate reported a license expression.

| Locked graph | macOS arm64 | Linux x86-64 | Highest declared Rust version in the selected graph |
|---|---:|---:|---:|
| Hydra workspace | 60 | 63 | 1.85 in dependencies. Hydra declares 1.89. |
| Iroh transfer probe | 308 | 308 | 1.95 |
| Iroh control probe | 267 | 258 | 1.91 |
| `iroh-relay` 1.7.0 with its `server` feature | 283 | 281 | 1.91 |
| `iroh-dns-server` 1.5.0 | 286 | 284 | 1.91 |

The transfer graph includes MPL-2.0 `attohttpc` 0.30.1. The control and server graphs did not contain an MPL-only dependency. Licenses outside MIT or Apache choices across the target graphs included BSD-2-Clause, BSD-3-Clause, CDLA-Permissive-2.0, ISC, Unicode-3.0 and Zlib. The target-specific list is narrower than the earlier all-platform metadata inventory. Create the notices and license-text bundle from the lockfiles and features of the actual distributed binaries. [Cargo tree](https://doc.rust-lang.org/cargo/commands/cargo-tree.html)

A scratch transfer build with `iroh` 1.5.0 and `iroh-blobs` 0.105.0 passed its four tests and recovered a verified 128 MiB relay-only transfer in 6.222 s after a loopback relay restart. The scratch graph removed `attohttpc` and selected `constant_time_eq` 0.6.2, which declares Rust 1.95. The separate-network series uses the checked-in 1.0.0 transfer pin.

`cargo package --list --locked --allow-dirty` initially included two Git-ignored machine-local Markdown files. The root manifest now excludes `*.local.md` at any depth. The repeated package listing omitted both files and included the Rust sources. Building the package archive remains blocked by path-only dependencies on `hydra-protocol` and `hydra-artifacts`. The project still needs a repository license and a choice of distribution format before preparing release metadata. [Cargo packaging](https://doc.rust-lang.org/cargo/commands/cargo-package.html)

### Verification and next action

- Formatting, `cargo build --locked --offline`, `cargo test --locked --offline`, and `cargo clippy --locked --offline --all-targets -- -D warnings` passed for the root workspace and both Iroh probes. The workspace ran 12 tests, transfer ran five, and control ran one. `python3 -m py_compile` and `python3 scripts/iroh-recovery-test.py` passed for the updated harness, including forwarding the policy and CA and rejecting direct path evidence.
- Resolve the release license and distribution format before assembling notices. Keep Phase 0 pins for comparison with the recorded network series.

## Control-plane decision: drop Veilid · December 11, 2026

**The project owner chose to drop Veilid as the control plane.** Iroh now carries both the control plane and artifact transfer. [DESIGN.md](../DESIGN.md) and the [Phase 0 procedure](phase-0.md) reflect the change. The [Veilid probe](../spikes/veilid/README.md) is archived and stays in the repository as a record.

Before the decision, a source review of `veilid-core` 0.5.8 confirmed two separate cold-start blocks for an isolated keyed network:

- **Dial-info confirmation.** `confirm_dial_info.rs` attempts confirmation only when the routing table holds at least `MIN_EXTERNAL_INFO_VALIDATIONS` (2) live entries with connectivity capabilities per crypto kind. Those capabilities come only from signed peer information, and no node can publish signed information before confirmation.
- **Relay requirements.** Static dial information skips confirmation, which matches the earlier `NeedsRelays` observation. `RelayRequirements::new` starts from every address type and protocol (IPv4 and IPv6; UDP, TCP, WS, and WSS). It removes only the combinations that the node serves directly. A server with only IPv4 TCP and UDP therefore needs relays. It cannot find relay candidates until another node publishes, so it stays in `NeedsRelays`.

The alternatives were a timeboxed patch or configuration workaround, bridging the first node through the public Veilid network, or pausing for packaging work. The decision rests on the Phase 0 evidence. Veilid missed the public-network baseline gate between separate networks (1/5 and 0/5 serial) and could not form a private network. Iroh passed 5/5 serial baselines in each direction and 5/5 recovery trials.

### Consequences

- Iroh has no equivalent of Veilid private routes. Direct peers see each other's addresses, and relay operators see connection metadata. The privacy gate must assess explicit per-participant path policies, such as relay-only, and enforce them across reconnects.
- Address lookup: the project owner accepts a small, well-scoped central discovery server so that the network can start. Decentralization is preferred but must not block progress. The plan is to self-host Iroh's DNS and pkarr server, plus Iroh relays if needed. The server maps endpoint IDs to addresses and is untrusted for content, because the reader verifies every project record against the project key. Decentralized lookup, such as the Mainline DHT, stays a later option behind the lookup interface.
- The control-plane probe needs `iroh-gossip` 0.103.0, which requires `iroh` ^1.4. The transfer probe stays pinned at `iroh` 1.0.0 until the versions converge.

## Iroh control-plane separate-network series · December 11, 2026

**The Iroh control plane passed every gate: 30/30 baseline attempts and 10/10 recovery attempts.** The series ran from 22:32:17 to 23:17:27 PST. The thresholds are in the header of [`scripts/iroh-control-series`](../scripts/iroh-control-series) and were fixed before the harness check. They carry over the Veilid baseline limits. A baseline attempt passes when the publisher is ready within 30 s, the reader verifies a fetch within 30 s, gets a watch callback within 35 s, and completes calls 1–5 within 3 s each. A recovery attempt passes when the reader recovers a callback, a newer verified fetch, and a call within 90 s after a 45 s outage. Relay-only attempts must also show no direct path. Each gate requires 4/5. All runs used synthetic records.

### Setup

- **Mac.** macOS 26.5.2 on arm64, Rust 1.97.1. Probe source SHA-256 `9ec3a44223cbb14c`, binary `be9389c5ec2e24e5`.
- **EC2 peer.** `t3.nano`, Ubuntu 24.04.5 LTS on x86-64, kernel `7.0.0-1021-aws`, `us-west-2`, standard credits. The credit balance rose from 3.6 to 6.5 during the series. Inbound access was SSH from the Mac only.
- **Lookup host.** A separate `t3.nano` with the same OS, running `iroh-dns-server` 1.5.0 (binary `fbcfdc3162797925`) under systemd. It served HTTPS on 443 in `manual` cert mode, with a private-CA certificate for its public IP. The security group allowed 443 only from the Mac's and the peer's `/32`. Its DNS listener stayed on loopback and mainline was off. The server logged no errors.
- **Build host.** A `t3.medium` (4 GiB) built the Linux probe (`7de3116f3a15436d`, dev profile, `CARGO_PROFILE_DEV_DEBUG=0`) and the server. The build exhausted its CPU credits at 79% steal, so it was switched to unlimited credits and deleted after the build.
- The probes used `--lookup-ca` with the private CA. A loopback check confirmed that the probe rejects the server without the CA. The n0-DNS control used n0's public lookup. All configurations used n0's public relays.
- The hosts had distinct public IPv4 addresses. Stdout from both sides showed only path classes, never addresses.

### Baseline (5 attempts per row, all passed)

| Direction | Lookup, policy | Publisher ready | First verified fetch (connect) | First callback | Calls 1–5 RTT | Paths |
|---|---|---:|---:|---:|---:|---|
| Mac → EC2 | self-hosted, any | 0.34–0.37 s | 583–626 ms (89–127) | 2.78–2.81 s | 98–108 ms | direct, relay |
| EC2 → Mac | self-hosted, any | 2.24–2.29 s | 593–611 ms (200–207) | 4.64–4.65 s | 73–106 ms | direct, relay |
| Mac → EC2 | self-hosted, relay-only | 1.16–1.19 s | 1226–1353 ms (84–133) | 2.03–2.15 s | 96–103 ms | relay |
| EC2 → Mac | self-hosted, relay-only | 2.92–2.97 s | 1399–1447 ms (199–212) | 3.81–3.85 s | 97–128 ms | relay |
| Mac → EC2 | n0 DNS, any | 0.33–0.39 s | 713–772 ms (249–259) | 2.52–2.82 s | 75–108 ms | direct, relay |
| EC2 → Mac | n0 DNS, any | 2.23–2.34 s | 1130–1220 ms (732–812) | 4.63–4.68 s | 72–106 ms | direct, relay, unknown |

Every row completed 100/100 calls over the full 15 s reader runs. Callback latency is bounded by the 5 s publish interval. On the first connection, the self-hosted lookup connected 2.5–4× faster than n0 DNS.

### Recovery (EC2 reader in a network namespace, Mac publisher, self-hosted lookup)

| Policy | Outage | Callback after restore | Newer verified fetch | Call | Missed updates |
|---|---:|---:|---:|---:|---|
| any | 45.03 s | 2.8–3.0 s | 5.3–5.4 s | 0.2–0.3 s | 9 each |
| relay-only | 45.03–45.04 s | 2.8–23.0 s | 5.9–22.7 s | 0.8–17.6 s | 9–13 |

All 10 attempts recovered in the same reader process without a manual step. A ping from the namespace failed during every outage. Relay-only attempts never showed a direct path, so the policy held across reconnects. Relay-only recovery was slower and more variable, which suggests a delay in relay reconnection. Gossip does not replay updates sent during an outage; the forced fetch returned the current record each time.

In the one-attempt harness check before the series, the reader in the "any" recovery attempt hung at shutdown after its run. The 30 s timeout wrapper ended it (exit 124). It did not recur in the series, where all 40 readers exited 0. The likely cause is `Endpoint::close` without a deadline.

### Teardown

`./scripts/ec2-test down` removed `phase0-ctl-build`, `phase0-ctl-lookup`, and `phase0-ctl-peer`. AWS reported all three instances terminated, and no running instances remained in `us-west-2`. Approximate usage: one `t3.medium` for about 40 minutes and two `t3.nano` for about 85 minutes. Evidence, the CA key, and the host addresses stayed in the private session scratchpad (`0700`), which a reboot can clear.

### Local verification

`cargo fmt --check`, `cargo build --locked`, `cargo test --locked` (1 test), and `cargo clippy --locked --all-targets -- -D warnings` passed for the probe. The root `cargo build --locked --offline --workspace` passed. `python3 -m py_compile` passed for both harness scripts. AWS CLI 2.34.19.

### Decision and next action

**Iroh is go for the Phase 0 control-plane baseline and recovery gates on this topology**, with a self-hosted lookup server and either path policy. Remaining Phase 0 items:

1. Address exposure. Relay-operator and lookup-operator exposure is described but not measured. Assess whether n0 relays are acceptable or whether a self-hosted `iroh-relay` is needed (`--relay-url` exists but was not exercised).
2. Release packaging and the license inventory (open action 3). The `iroh-control` README lists the non-MIT/Apache licenses.
3. Probe follow-ups: bound `Endpoint::close`, reuse connections for calls, and persist replay state.

Then start distributed Phase 1: a network adapter in `crates/` that uses this record, gossip, and lookup design.

## Iroh control-plane probe · December 11, 2026

The new [control-plane probe](../spikes/iroh-control/README.md) pins `iroh` 1.5.0 and `iroh-gossip` 0.103.0. A Terra subagent wrote it, and the review added stable publisher endpoint keys, separate connection timing, labeled rejection reasons, and a separate task for gossip callbacks. The source SHA-256 starts with `d476dfd2d7c89454`.

- **Lookup.** `--lookup self-hosted --pkarr-url URL` uses Iroh's HTTP pkarr publisher and resolver against a self-hosted `iroh-dns-server` 1.5.0. `--lookup n0-dns` is the public control. `--relay-url` selects a self-hosted relay. The probe does not implement Mainline DHT lookup. The separate `iroh-mainline-address-lookup` crate remains a later option.
- **Records.** The project key signs each sequenced record with domain separation and persists in a mode-`0600` state file. Readers reject stale or duplicate sequences, bad signatures, and wrong keys. Fetch uses the `hydra/control/0` ALPN. Watches use a gossip topic derived from the project key.
- **Path policy.** `relay-only` removes IP transports from the endpoint. The probe exits if a custom-protocol connection reports a direct path or misses path events. Gossip connections fall under the same endpoint restriction but are not individually observed.

### Local verification

The checks ran on macOS 26.5.2 on arm64 with Rust 1.97.1. `cargo fmt --check`, `cargo build --locked`, `cargo test --locked` (1 test), and `cargo clippy --locked --all-targets -- -D warnings` passed for the probe. The root `cargo build --locked --offline --workspace` passed.

Single-host smoke runs used synthetic records and two processes:

| Lookup and policy | Result |
|---|---|
| Self-hosted `iroh-dns-server`, `any`, post-review | First verified fetch 196 ms (connect 90 ms). 18/18 calls OK. Callbacks for sequences 2–7 had no gaps. Paths were relayed first: calls 162–180 ms, publisher-to-callback about 40 ms. After about 11 s the paths switched to direct: calls 8–13 ms, publisher-to-callback 6 ms. A restarted publisher kept its endpoint ID. Stdout had no IP addresses. |
| n0 DNS, `any` (Terra run) | First verified fetch 892 ms. The first five calls took 152–167 ms over relayed paths. Callbacks arrived. |
| n0 DNS, `relay-only` (Terra run) | First verified fetch 824 ms. The first five calls took 169–175 ms. All observed paths were relayed. |

### Gaps

- No link-cut recovery test has run.
- Each fetch and call opens a new connection, so call RTT includes connection setup.
- Replay state stays in memory and is tracked separately for fetch and watch.
- The self-hosted lookup has run only on loopback. A separate-network run needs a reachable, TLS-configured server.

### Next action (done)

Completed in the separate-network series above. Original plan: run the separate-network baseline and recovery series with the existing thresholds (4/5 per direction). Use the Mac and one EC2 receiver, with `iroh-dns-server` on a second EC2 host or the same host. Run both path policies, plus n0 DNS as a control. EC2 time needs user approval. The [EC2 workflow](ec2-test-host.md) opens only SSH, so the lookup server needs an HTTPS ingress rule. Build Linux binaries on a host with at least 4 GiB of memory or with swap.

## Keyed Veilid readiness rerun · December 11, 2026

Six EC2 hosts in `us-west-2` plus the Mac formed a keyed private network: one seed, four supporting servers (`t3.nano`), and one builder/probe host (`t3.small`). All hosts ran Ubuntu 24.04.5 LTS on x86-64 (kernel `7.0.0-1021-aws`); the Mac ran macOS 26.5.2 on arm64. All EC2 hosts had distinct public IPv4 addresses with static dial configuration and TCP/UDP port 5150 open between every pair. All servers ran `veilid-server` 0.5.8 from the stable `packages.veilid.net` APT repository. The seed served direct bootstrap with one pinned record. Peer and probe configurations listed the seed dial URLs plus the pinned keys and records, per the updated [private procedure](../spikes/veilid/README.md#inspect-relay-eligibility-and-published-peer-information). The Mac probe was the locked build from the inspect run. A Linux probe build on the builder host failed: the linker was OOM-killed (`signal 9`) on the 2 GiB `t3.small` while linking `veilid-core` in debug profile. Future Linux builds need swap space or a larger host. All runs used synthetic data only.

**The keyed readiness gate failed on every host (no-go with mechanism).** The seed attached and served direct bootstrap. Packet capture on the seed showed sustained bidirectional envelope exchanges with all four peers (279-byte requests, 223-byte replies, about one per second per peer). The Mac reached `AttachedFull` but timed out the 120 s readiness gate with one observed peer and `public_ready=false`. Each server logged `Waiting for bootstrap...` and `No external bootstrap peers` indefinitely. The application baseline (`publish`/`watch`) was not attempted: no endpoint passed the gate, and the December runs already showed publishers stopping at readiness.

The traces identify a cold-start deadlock in stock 0.5.8, not a transport fault:

1. Dial-info confirmation is never attempted without at least two live connectivity-capable routing entries per crypto kind (`MIN_EXTERNAL_INFO_VALIDATIONS`). The seed held zero entries despite hundreds of inbound envelope exchanges; inbound traffic does not create routing entries.
2. Entries gain connectivity capabilities only through validated signed peer information.
3. Signed peer information requires some node to have published it, which requires confirmed dial info (step 1).
4. The seed's direct-bootstrap answers carried the pinned record but zero peers, and `find_node` answers were empty, so no signed information ever entered the network.
5. Pinned records alone supply unsigned peer information, which the gate rejects.

This explains all four December private-network attempts from a single cause. A fully isolated keyed network cannot cold-start on stock 0.5.8: the first published peer information has nowhere to come from. Veilid's own bootstrap tests anchor the first node on public DNS before exercising the direct-bootstrap path.

### Next action

The keyed readiness gate is resolved as **no-go with mechanism**; open action 1 is closed. The control-plane choice is now the decision: patch or configure around the confirmation gate, bridge the first node through another network, or drop Veilid for the private control plane. That changes the project direction, so it needs an explicit decision before further transport work. Remaining Veilid evidence (relay counts, address exposure, recovery) stays unmeasured until some endpoint can publish.

### Teardown

Done: all six stacks (`phase0-keyed-build`, `phase0-keyed-seed`, `phase0-keyed-s1`–`s4`) deleted; CloudFormation lists no keyed stacks and no keyed instances remain. Approximate usage was six hosts for under two hours (five `t3.nano`, one `t3.small`). Three running instances from a separate `phase0-relay-*-r8` run were found during verification; the user later asked for them to be terminated, and all three stacks were deleted with nothing remaining. The local network password, private configs, bootstrap record, and raw logs stayed in `/tmp/hydra-keyed-net` (mode `0700`, files `0600`); the Mac probe state directories were removed.

## Veilid inspect probe · December 11, 2026

The Veilid probe gained an `inspect` subcommand for the open readiness-gate action. It attaches, waits up to 120 s for readiness, then queries the Veilid debug interface for routing-table entries, dial information, published peer information, and node information. Raw debug text can hold node identifiers and socket addresses, so it goes to a mode-`0600` file in the private storage directory. Stdout reports only sanitized counts: entry totals with relay-selected (`R`), relay-eligible (`r`), relaying-for-us (`>`), and `RLAY`-capable tallies plus per-state counts, and per-domain dial-detail and relay counts. The procedure is in [spikes/veilid/README.md](../spikes/veilid/README.md#inspect-relay-eligibility-and-published-peer-information).

Local verification ran on macOS 26.5.2 on arm64 with Rust 1.97.1 and `veilid-core` 0.5.8. `cargo fmt --check`, `cargo build --locked --offline`, `cargo test --locked --offline`, and `cargo clippy --locked --offline --all-targets -- -D warnings` passed with five tests. A live single-host public-network run attached in about 5 s with 42 peers. It parsed 90 of 90 entries: 1 relay-selected, 26 relay-eligible, 0 relaying for this node, 87 relay-capable. Entry states were 60 `init` and 30 `urel`. Dial information showed 39 details with 3 relays on PublicInternet and 18 details with 0 relays on LocalNetwork. A count-only check of the `0600` raw file matched the reported tallies. The temporary state directory was removed.

### Next action

Approve and run the keyed-network rerun: one `inspect` per host on a topology with reachable relay candidates, then the application baseline (`publish`/`watch`) on the same hosts. Compare call delivery with the public network only after both endpoints publish peer information and hold relays. EC2 time and cost need user approval before launch.

## Private Veilid server spike · December 11, 2026

The [private probe procedure](../spikes/veilid/README.md#run-a-private-veilid-network) uses a shared network password with signed inline bootstrap records. The private configuration clears the public bootstrap list. The probe uses TCP and UDP with UPnP disabled. The servers and probes use Veilid 0.5.8 and the existing private-route and DHT defaults.

The Mac ran macOS 26.5.2 on arm64. The EC2 bootstrap server and application peer ran Ubuntu 24.04.5 LTS on x86-64 `t3.small` instances in `us-west-2`. Four supporting peers used `t3.nano` instances with the same OS. All EC2 hosts ran kernel `7.0.0-1021-aws`. The probes used Rust 1.97.1. The Linux probe came from a locked offline build on the NUC.

The probe source SHA-256 starts with `f28ac01cc72cfa2b`. The Mac and Linux binary hashes start with `c994e1a4718d8725` and `f3b6a46d9853852e`. The server package matched the checksum in the upstream index.

The EC2 security groups allowed TCP and UDP port 5150 from the Mac and the other experiment IPv4 addresses. SSH remained limited to the Mac. The Mac and EC2 hosts had distinct public IPv4 addresses. Each test used synthetic data.

### Bootstrap setup

- On the three-host setup, the Mac and the EC2 peer each retrieved the same signed record from the seed over TCP and UDP. The Mac timed out at 120 s with one observed peer. The EC2 peer timed out with zero observed peers.
- The server emitted a hostname that resolved to the public address on the Mac and a private address inside the VPC. The address helper signed a replacement record with the seed's literal public IPv4 address.
- A restart with a new table store changed the seed identity and invalidated the first pinned-address attempt. The corrected restart reused the original state directories. The seed log matched the pinned node identity.

### Seven-host readiness

Each attempt used an EC2 publisher and a Mac attachment diagnostic with fresh probe state. Both used the 120 s Veilid readiness deadline. `AttachedFull` appeared in both probe logs. Both probes timed out before `public_ready` in all three attempts.

| Configuration | Mac peers at timeout | EC2 peers at timeout | Observation |
|---|---:|---:|---|
| One pinned bootstrap record | 1 | 1 | The four supporting servers ran. Each probe reported one peer. |
| Five pinned bootstrap records, automatic address confirmation | 5 | 5 | The five server logs remained at `NeedsBootstrap` outbound and `NeedsDialInfoConfirmation` inbound in the sampled window. |
| Five pinned bootstrap records, static server addresses | 5 | 5 | The five server logs showed `NeedsRelays` inbound and `NeedsBootstrap` outbound. The probes retained automatic address confirmation. |

**The private bootstrap transport passed. The tested topology is no-go at the readiness gate.** The publisher stopped at readiness. DHT publication, watches, private-route calls, recovery, and address exposure along routes remain unmeasured on the private network.

### Local verification

- The Veilid probe passed `cargo fmt --check`, `cargo build --locked --offline --all-targets`, and `cargo clippy --locked --offline --all-targets -- -D warnings`. `cargo test --locked --offline --all-targets` passed five tests.
- The root workspace passed formatting, 12 locked offline tests, and all-targets Clippy. `python3 scripts/iroh-recovery-test.py` passed the mock lifecycle checks.
- CloudFormation `validate-template` and the mocked EC2 launch checks passed. The live security groups matched the per-peer `/32` rules on all six hosts.

### Next action

Inspect relay eligibility and published signed peer information on a topology with reachable relay candidates. Then rerun the keyed readiness gate before the application baseline. Compare call delivery with the public network only after both endpoints can publish and use private routes.

## Veilid reply trace · December 11, 2026

Phase 0 transport checks are on `origin/main` at `bb3118a`. The follow-up trace adds synthetic call IDs to the Veilid probe. The IDs connect reader outcomes, publisher callbacks, local reply submissions, queue drops, and route releases.

### What the first diagnostic could show

The earlier EC2-to-Mac diagnostic recorded seven reader timeouts and two publisher receipts. The hosts did not measure clock offset for that run. No fixed clock offset places both publisher receipts inside the logged reader call windows. The logs lack call IDs, so the receipts cannot be assigned to specific calls.

Veilid 0.5.8 completes a local waiter when `app_call_reply` returns success. Veilid then selects, renders, and attempts to send the answer. The caller waits for a reply on a separately selected route. The publisher's private-route self-test exercises its own route. The caller's default wait budget is 5 s for this route configuration. The wait starts after the network dispatch.

### Setup and control

Both nodes used the public Veilid network. They did not use a direct Mac–EC2 connection for the probe. The fresh EC2 host was an x86-64 `t3.nano` in `us-west-2` with a public IPv4 address and an internet gateway. Its subnet ACL allowed IPv4 traffic in both directions. The security group allowed all IPv4 egress and inbound TCP 22 from the Mac. The setup did not permit unsolicited inbound connections to Veilid listeners.

Two instances of the instrumented probe on macOS 26.5.2 on arm64 completed one matching echo in 331 ms. Both used Rust 1.97.1 and `veilid-core` 0.5.8 with temporary tracing hooks. The trace recorded publisher dispatch, reader answer validation, and application acknowledgment for the same call. This control uses a shared host and uplink.

### Correlated Mac–EC2 result

The EC2 publisher ran Ubuntu 24.04.5 LTS on x86-64 with kernel `7.0.0-1021-aws`. It had a different public IPv4 egress address from the Mac. Both probes used the same tracing changes and pinned dependencies as the Mac control. The application settings and RPC deadline stayed at their defaults.

| Reader calls | Outcome |
|---|---|
| 1–3 | The reader validated and acknowledged all replies. Round trips were 531, 582, and 394 ms. |
| 4–6 | The reader passed each request to its first hop and timed out. No matching publisher callback or decoded reader answer appeared before the trace ended. |
| 7 | The publisher received the call after the reader deadline. It submitted the reply with zero measured queue delay. The Mac decoded the reply 2.365 s after timeout and found no pending RPC waiter. |
| 8 | The reader validated and acknowledged the reply in 2.565 s. |

Clock samples before and after the run bracketed EC2 time relative to Mac time at −16.5 to +37.1 ms. With that bound, the publisher callback for call 7 occurred approximately 94–148 ms after the reader timeout. The late decoded reply and timeout share the Mac clock, so their separation needs no cross-host adjustment.

This run confirms a working bidirectional Veilid path for four calls on the SSH-only inbound topology. It also demonstrates one deadline expiry with a late answer. Routing outside the endpoint traces remains unobserved, so the failure point for calls 4–6 remains unknown. The earlier seven timeouts still lack per-call evidence. Five-minute CPU-credit samples were lower on the earlier host, but they cannot attribute either run's outcomes to CPU throttling.

The normal Veilid probe passed formatting, a locked offline build, three tests, and all-targets Clippy. The experimental core hooks recorded dispatch and decoded answer stages in temporary builds. They made no changes to the pinned dependency or policy in the repository.

Both endpoints confirmed probe cleanup. AWS verified removal of the temporary stack, instance, root disk, and security group. The NUC build directory was removed.

### Private network control

Run the next control on a keyed Veilid network with an EC2 bootstrap node and the same Mac and EC2 endpoints. Pin the server and probes to compatible versions. Use fresh state and configure only private bootstrap records and their signing keys. Confirm that each peer can reach the advertised addresses over the selected protocols. [Veilid networking](https://veilid.com/documentation/networking/)

Three hosts are a starting point for the bootstrap smoke test. The default route pools need enough responsive, eligible intermediaries. Veilid can exclude local peers, peers that share a public IP, and the node's own relay. The default DHT read count is three and the write count is five. A tiny network can exhaust its peer list before it reaches those counts. If readiness or DHT counts are insufficient, add peers with distinct reachable addresses before comparing call results. Keep the public-network baseline as a separate experiment. [Veilid private routing](https://veilid.com/documentation/private-routing/)

## Phase 0 transport checks · December 11, 2026

`git pull --ff-only origin main` reported that `main` was current at `80b905a`. This run continues the open transport checks before distributed Phase 1.

- The [Iroh recovery procedure](phase-0.md#run-the-iroh-ec2-recovery-trials) uses a host-timed outage and an independent SSH check. It checks the source hash with `b3sum` for comparison with the receiver output.
- The Iroh probe reports address counts in each ticket. Both endpoints report selected paths and process-relative times. Tickets still disclose the addresses they contain.
- The Veilid probe reports the start and result of private-route creation. Call and reply stages distinguish a local reply submission from a reader acknowledgment.

### Local verification

The checks ran on macOS 26.5.2 on arm64 with Rust 1.97.1 and Python 3.14.3.

- `cargo fmt --all -- --check`, `cargo build --locked --offline --workspace`, `cargo test --locked --offline --workspace`, and `cargo clippy --locked --offline --workspace --all-targets -- -D warnings` passed. The workspace ran 12 tests.
- Both probe manifests passed formatting, locked offline builds, tests, and Clippy with `--all-targets -- -D warnings`. Iroh ran one test and Veilid ran two.
- `python3 scripts/iroh-recovery-test.py` passed the mocked controller success and cleanup-failure cases. `python3 -m py_compile` passed for the controller, remote helper, and mock test.
- A same-host Iroh public-network transfer verified the synthetic file. Each endpoint reported two path observations with an observation kind and elapsed time.

### Iroh recovery on Mac and EC2

The Mac ran macOS 26.5.2 on arm64. The EC2 receiver ran Ubuntu 24.04.5 LTS on an x86-64 `t3.nano` in `us-west-2`, with kernel `7.0.0-1021-aws`. The hosts reported different public IPv4 egress addresses. The security group allowed inbound SSH from the Mac and outbound traffic. The receiver used a separate IPv4 network namespace with outbound NAT.

Both probe binaries used Rust 1.97.1, `iroh` 1.0.0, and `iroh-blobs` 0.105.0. The Mac used the instrumented source from this run. The EC2 receiver used the existing Linux binary from `5c03bff`. Its SHA-256 starts with `4a15b5a1578789c5`. The probes used `--public-network` throughout.

| Attempt | Interface bytes at cut | Outage | Time from restoration to verified result |
|---|---:|---:|---:|
| 1 | 8,401,748 | 20.016 s | 83.762 s |
| 2 | 8,518,828 | 20.016 s | 48.563 s |
| 3 | 10,164,596 | 20.016 s | 46.845 s |
| 4 | 9,402,508 | 20.016 s | 48.725 s |
| 5 | 8,550,796 | 20.016 s | 46.562 s |

**Iroh passed the recovery gate in 5/5 trials.** An independent SSH connection found the receiver link down in each trial. Each original receiver finished without a process retry. The harness restored the namespace default route in every trial. Each request read 128 MiB of payload and 524,232 other protocol bytes. All five outputs matched the source BLAKE3 hash `e66d34ca5a36dfa692903a66d66fd1d9c87bd553c32fbf7d3960542f4cda3257`.

Each sender reported direct and relayed paths. All five tickets contained the Mac's observed public IPv4 address, two private or local IPv4 addresses, six IPv6 addresses, and one relay URL. Each ticket also contained one other IPv4 address. The remaining IPv4 address and the IPv6 addresses were unclassified. Relay-operator exposure and per-path byte counts remain unknown.

### Veilid control-plane diagnostic

After Iroh finished, the same EC2 host published and the Mac read one record. Both used the instrumented probe, Rust 1.97.1, and `veilid-core` 0.5.8. This was one targeted trial on the same public-network topology.

- The EC2 publisher attached in 6.081 s. It allocated and tested its private route in 282 ms and published five updates.
- The Mac reader attached in 5.013 s and opened the record in 867 ms. It received live callbacks for sequences 2, 3, and 4. The first arrived 63.499 s after the watch request, beyond the 35 s baseline limit.
- All seven reader calls timed out after 5.005–5.174 s. The publisher logged two received calls and two local reply submissions. The logs lack a shared call identifier, so individual call and reply timing remains unknown.

The targeted trial reproduced the acknowledgment failure after a successful publisher route test. Veilid remains **no-go on this topology**. The trial stopped both probes without a link cut. Veilid recovery and exposure along its routes remain unmeasured.

### Teardown

The host had no remaining Iroh namespaces or NAT rules after the trials. `./scripts/ec2-test --region us-west-2 --name phase0-recovery-p6u4 down` completed. AWS verified removal of the stack, instance, root disk, and security group.

### Next action

Resolve the control-plane choice before distributed Phase 1. If Veilid remains a candidate, trace individual calls across endpoints and repeat the baseline gate. Measure address exposure to infrastructure operators for the intended transport policies. Check the release packaging requirements before selecting dependencies.

## Phase 1 local execution · December 11, 2026

`git pull --ff-only origin main` confirmed that `main` was current at `be74dfc` before development. The root Rust workspace now contains the signed protocol, filesystem artifact cache, local coordinator, and worker. The [local run guide](phase-1.md) gives the commands for a complete project.

The coordinator verifies the pinned project key and accepts only signed results from allowlisted workers with live leases. It persists lease attempts and accepted results. Workers use separate caches and a built-in BLAKE3 recipe for synthetic data. This path uses a trusted filesystem on one host. The Phase 0 probes remain separate workspaces.

### Local verification

Verification ran on an arm64 Mac with macOS 26.5.2 and Rust 1.97.1.

- `cargo fmt --all -- --check`, `cargo build --locked --offline --workspace`, and `cargo clippy --locked --offline --workspace --all-targets -- -D warnings` passed.
- `cargo test --locked --offline --workspace` passed 12 tests. Two worker processes completed distinct tasks. The coordinator rejected a stale attempt and accepted an identical replay after restart.
- The standalone probes passed `cargo fmt --manifest-path <probe>/Cargo.toml --check` and `cargo test --manifest-path <probe>/Cargo.toml --locked --offline`. Veilid ran one test. Iroh compiled with zero tests.
- Both shell blocks in the local run guide ran successfully. `cache-get` exported the verified digest.
- A local smoke test sent `SIGKILL` to a worker after `status` reported lease 1. A second worker waited for the two-second lease to expire. It claimed lease 2 and submitted the verified output.

### Next action

Resolve the control-plane selection before adding a network adapter. Run the open Phase 0 recovery and address-exposure checks for the intended deployment. Then verify project discovery, artifact transfer, and retry on separate machines. The distributed Phase 1 exit criterion remains open.

## Current state · December 11, 2026

Phase 0 covers control-plane and artifact-transfer feasibility. The project roadmap is in [DESIGN.md](../DESIGN.md).

- The repository has standalone, locked Rust probes for [Veilid](../spikes/veilid/README.md) and [Iroh](../spikes/iroh/README.md).
- The [experiment procedure](phase-0.md) defines the evidence for each candidate.
- The [EC2 test host workflow](ec2-test-host.md) can supply a separate uplink for Phase 0. It defaults to `us-west-2` and a `t3.nano` for prebuilt x86 Linux probes.
- The shared agent instructions refer to an optional, Git-ignored file for local Git setup.
- The test hosts were an Apple Silicon Mac with macOS 26.5.2 and an x86-64 Linux host with Ubuntu 22.04.5 LTS. Both used Rust 1.97.1.
- If the [local test host notes](test-hosts.local.md) exist, read them for host setup details.
- The initial smoke runs used a working tree based on `48e6198`. The source fingerprints are `b16f2dfca838a245a` for Veilid and `9da308180a8d7436` for Iroh.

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

## Controlled link interruption

Both hosts used the probe sources and lockfiles from `5c03bff`. The Mac ran macOS 26.5.2 on arm64. The NUC ran Ubuntu 22.04.5 LTS on x86-64. Both used Rust 1.97.1. The probes used `veilid-core` 0.5.8, `iroh` 1.0.0, and `iroh-blobs` 0.105.0.

The Mac and NUC reported the same public IPv4 address. The NUC ran each probe in its own unprivileged Linux network namespace. The namespace used a virtual interface from `slirp4netns` 1.0.1 with libslirp 4.6.1.

The test used `ip link set dev tap0 down` to interrupt the probe. It restored the interface and the namespace default route. A connectivity check passed before and after the interruption and failed while the interface was down. A separate Tailscale SSH session reached the NUC during each interruption. The outage measurements cover this virtual link on the shared uplink. [Ubuntu slirp4netns manual](https://manpages.ubuntu.com/manpages/jammy/man1/slirp4netns.1.html)

This was a smoke run because both hosts shared an uplink. One attempt per probe reached link interruption. The separate-network series appears later in this archive.

### Veilid

The Mac published updates over the public Veilid network. The NUC opened the record in 905 ms and acknowledged a 28-byte private-route call in 492 ms before the outage. The reader received callbacks for sequences 1 and 2.

The NUC link was down for 45.0 s. Two forced reads failed during the outage. The watch delivered sequence 5 at 6.202 s after restoration. The reader fetched sequence 6 at 15.185 s and acknowledged a private-route call at 15.530 s. The same reader process completed these operations without a manual watch request. Sequences 3 and 4 did not produce watch callbacks during the 100 s observation window after restoration.

One attempt reached the outage. An earlier setup attempt stopped before publication because Veilid rejected the Mac state directory ownership. The next attempt used the per-user temporary directory. The harness allowed 135 s for publisher startup and 155 s for the reader baseline.

### Iroh

The Mac sent a 128 MiB synthetic file to the NUC with `--public-network` on both hosts. The NUC link was down for 20.0 s after the virtual interface received 8,737,616 bytes. The receiver stayed active during the outage. The same process finished 98.675 s after restoration. The output matched the source BLAKE3 hash `e66d34ca5a36dfa692903a66d66fd1d9c87bd553c32fbf7d3960542f4cda3257`.

The request read 134,217,728 payload bytes and 524,232 other protocol bytes. It took 119.495 s. The sender selected both direct and relay paths during the trial. The probe reports path selections without timestamps or per-path byte counts.

One attempt reached the outage. An earlier sender failed to come online within the probe's 30 s deadline. For the completed attempt, the harness allowed 50 s to reach the interruption threshold and 125 s after link restoration.

### Address exposure

The Iroh sender's ticket gave the receiver four IPv4 addresses, six IPv6 addresses, and a relay URL. One IPv4 address matched the Mac's observed public egress address. Two IPv4 addresses were private or local. The other IPv4 address and the IPv6 addresses remain unclassified. The ticket shares address information even if the connection selects a relay.

Address exposure to Veilid route hops and Iroh relay operators remains unknown. The separate-network privacy assessment remains open.

## Dependency review

Cargo metadata covered the locked build and runtime dependencies for `aarch64-apple-darwin` and `x86_64-unknown-linux-gnu`. The counts were 226 and 250 for Veilid and 325 on each target for Iroh. These counts include build dependencies. Each dependency declared a license expression.

- **Veilid.** Five packages on each target declare MPL-2.0 as their sole license. They are `veilid-core`, `veilid-core-optimized`, `veilid-tools`, `indent`, and `option-ext`. MPL-2.0 applies at the file level. Distribution of executables that contain covered code requires source access and notices for the covered code. [Veilid crate](https://docs.rs/crate/veilid-core/0.5.8) · [MPL-2.0, section 3](https://www.mozilla.org/en-US/MPL/2.0/)
- **Iroh.** The `iroh` and `iroh-blobs` packages declare MIT OR Apache-2.0. The locked graph also includes `attohttpc` 0.30.1 under MPL-2.0 and `webpki-roots` 1.0.12 under CDLA-Permissive-2.0. Upstream marks `iroh-blobs` 0.105.0 as experimental. [Iroh crate](https://docs.rs/crate/iroh/1.0.0) · [Iroh Blobs documentation](https://docs.rs/iroh-blobs/0.105.0/iroh_blobs/)

The metadata review is a first pass. Release packaging still needs an inventory of license texts and notices for the distributed targets. The repository license also needs a decision before distribution.

## Local checks

On the Mac, both manifests passed `cargo build --locked --offline`, `cargo fmt --check`, `cargo test --locked --offline`, and `cargo clippy --locked --offline -- -D warnings`. The Veilid test suite ran one test. The Iroh probe has no unit tests.

## EC2 workflow verification

The CloudFormation template passed `cfn-lint infra/ec2/test-host.json`. Local tests used the workflow commands with mock AWS and SSH executables. They covered stack reuse, regional isolation, SSH arguments, rollback, stack ownership, and teardown. Git confirmed that it ignores `.env`.

On December 11, the Mac used AWS CLI 2.34.19 to run `up`, `ssh`, and `down` against a `t3.nano` in `us-west-2`. The host ran Ubuntu 24.04.5 LTS on x86-64 with kernel `7.0.0-1021-aws`. The Mac and EC2 reported different public IPv4 egress addresses. The existing EC2 key pair matched the identity in the Mac SSH agent.

CloudFormation deleted the smoke-test stack. EC2 reported the instance terminated and the root disk and security group deleted. The existing key pair remained available.

The workflow uses the standard AWS CLI credential chain. The ignored `.env` supplies only Hydra settings. The mock lifecycle passed with the AWS CLI profile preserved and AWS entries in `.env` ignored.

## Separate-network acceptance thresholds

These criteria define the December 11 Mac–EC2 series. The plan uses five fresh attempts in each baseline direction. It uses five additional EC2 receiver outages per probe. Four successes out of five allow one transient failure on the public test network. The limits reflect the Phase 0 smoke measurements and the probe timers.

| Operation | Acceptance threshold |
|---|---|
| Veilid baseline, in each direction | At least 4/5 attempts. Each peer attaches within 120 s. The reader opens the record within 30 s after attachment. It receives a matching callback within 35 s of the watch request. It acknowledges a 28-byte private-route call within 45 s of opening, with round-trip time at most 3 s. |
| Veilid EC2 reader recovery | At least 4/5 attempts. After a 45 s outage, the same reader gets a matching callback, forces a read of a newer counter, and acknowledges a call within 90 s. Record missing intermediate callbacks separately. |
| Iroh baseline, in each direction | At least 4/5 fresh 64 MiB transfers complete within 60 s after starting the receiver. Every published output must match the source BLAKE3 hash. |
| Iroh EC2 receiver recovery | At least 4/5 128 MiB attempts complete within 125 s after a 20 s outage. Cut the probe link after at least 8 MiB reaches its interface and before publication. Allow one retry with the same store within the deadline. Every published output must match the source hash. |

Veilid uses its public DHT and private routes. Iroh uses `--public-network` before and after the outage. Record the observed direct or relay paths and address exposure. Unknown exposure prevents a privacy claim. Keep SSH available during link interruption.

## Mac–EC2 series · December 11, 2026

The Mac ran macOS 26.5.2 on arm64. The EC2 host ran Ubuntu 24.04.5 LTS on an x86-64 `t3.nano` in `us-west-2`. Its kernel was `7.0.0-1021-aws`. The public IPv4 egress addresses differed.

Both hosts used the probe sources and lockfiles from `5c03bff`. The checkout had uncommitted workflow and documentation changes. The prebuilt Linux probes came from the NUC and used Rust 1.97.1. Veilid used `veilid-core` 0.5.8. Iroh used `iroh` 1.0.0 and `iroh-blobs` 0.105.0.

The EC2 security group allowed inbound SSH from the Mac and outbound traffic. Baselines used the host network. The outage tests used separate Linux network namespaces with virtual Ethernet links and outbound NAT. The test cut only the receiver interface. Probe lanes and some network setup overlapped. Three CloudWatch samples showed approximately 0.0074–0.0075 CPU credits on the standard-credit instance.

The 64 MiB zero-filled artifact had BLAKE3 hash `ea7b156fc9a810c181984f9e2da433feeeb2bf88ffa4d1f0dc1a92154b5bdc8b`. The 128 MiB artifact had hash `e66d34ca5a36dfa692903a66d66fd1d9c87bd553c32fbf7d3960542f4cda3257`.

### Baselines

| Probe and direction | Result |
|---|---|
| Veilid, Mac → EC2 | 0/5. The Mac publisher failed one private-route self-test. The EC2 reader reached public attachment once in 76.158 s, then could not open the record. The other three readers timed out during attachment. |
| Veilid, EC2 → Mac | 0/5. All five EC2 publishers stopped before public attachment and record publication. |
| Iroh, Mac → EC2 | 1/5. The verified transfer took 55.360 s end to end, with a 38.277 s request at 1.67 MiB/s. The other four receivers hit the 60 s deadline. |
| Iroh, EC2 → Mac | 0/5. All five receivers hit the 60 s deadline. |

Veilid produced no successful discovery, callback, or private-route call in either direction. The baseline logs contain no round-trip samples. The clock-offset check placed the EC2 clock within −20 to +491 ms of the Mac clock.

### Recovery and exposure

All five Veilid recovery attempts stopped before the EC2 reader reached public attachment. None reached link interruption. Watch recovery and forced-read convergence therefore remain unmeasured on this topology.

All five Iroh attempts reached the interface traffic threshold and kept SSH available. The harness checked SSH before it started the 20 s hold. SSH and link-control delays increased the actual outages to 25.756–33.923 s.

| Iroh attempt | Outage | Result after link restoration |
|---|---:|---|
| 1 | 33.923 s | Timed out at 125 s. The retry retained 13,139,968 bytes. |
| 2 | 31.522 s | The original receiver timed out at 125 s. |
| 3 | 30.082 s | Timed out at 125 s. The retry retained 11,665,408 bytes. |
| 4 | 28.317 s | The original receiver finished in 112.319 s with a matching hash. |
| 5 | 25.756 s | The original receiver finished in 109.516 s with a matching hash. |

The two finished recovery requests read 128 MiB each and 524,232 other protocol bytes per request. Their request durations were 141.678–152.481 s. Recovery under the planned 20 s outage remains unverified.

All ten baseline Iroh senders reported both direct and relay path selections. Each ticket contained the sender's observed public IPv4 address. Per-path byte counts and address exposure to relay operators remain unknown. The experiment did not establish address exposure along Veilid routes.

### Teardown

`./scripts/ec2-test --region us-west-2 --name phase0-series-momfay down` used the standard AWS CLI credential chain. CloudFormation reported the stack absent. EC2 confirmed that it terminated the instance and deleted the root disk and the security group.

## Phase 0 decision after overlapping trials

**Veilid is no-go under the tested Mac–EC2 conditions.** Both directions missed the baseline gate. The EC2 reader never reached the outage.

**Iroh is no-go under the tested Mac–EC2 conditions.** Both directions missed the baseline gate. Two of five recovery transfers finished within the deadline after longer outages. The 20 s recovery condition and privacy claims remain unverified.

The instance had almost no CPU credits during overlapping trials. The results describe this `t3.nano` setup and do not establish the cause of the failures.

## Serial baseline rerun · December 11, 2026

The rerun used the original baseline thresholds and the same locked probe binaries and 64 MiB artifact. It used a fresh standard-credit `t3.nano` in `us-west-2` and the same SSH-only inbound policy. The Mac ran macOS 26.5.2 on arm64. EC2 ran Ubuntu 24.04.5 LTS on x86-64 with kernel `7.0.0-1021-aws`. The hosts reported different public IPv4 egress addresses.

Each of five rounds ran Veilid and Iroh in both directions. The trials ran from 15:33:39 to 16:05:08 Pacific time. The harness checked that the probe processes had exited before it started each new trial.

The harness records each trial's start and end time. CloudWatch records credit balance and credits spent at five-minute intervals. A credit interval can cover multiple trials. [EC2 CPU-credit metrics](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/burstable-performance-instances-monitoring-cpu-credits.html)

### Veilid

Veilid passed **1/5 Mac → EC2** and **0/5 EC2 → Mac**. It missed the 4/5 baseline gate in both directions.

| Attempt | Mac → EC2 | EC2 → Mac |
|---|---|---|
| 1 | The EC2 reader attached in 5.024 s and opened in 0.853 s. It received the first callback in 8.056 s. The call round trip took 401 ms. | The EC2 publisher attached in 61.936 s. Its private-route self-test failed before publication. |
| 2 | The EC2 reader timed out during public attachment. | The EC2 publisher attached in 57.298 s. Its private-route self-test failed before publication. |
| 3 | The EC2 reader attached in 21.473 s and opened in 83.198 s. Its first matching callback took 42.080 s. It received no call acknowledgment. | The EC2 publisher attached in 62.553 s. The Mac reader opened in 0.805 s and received four callbacks. Seven private-route calls failed. |
| 4 | The EC2 reader attached in 63.980 s. It received no record during the observation window. | The EC2 publisher attached in 53.334 s and published six updates. The Mac reader attached in 5.013 s. It received no record during the observation window. |
| 5 | The EC2 reader attached in 40.307 s and opened in 14.557 s. Its first matching callback took 35.681 s. It received a duplicate callback and no call acknowledgment. | The EC2 publisher attached in 34.311 s. Its private-route self-test failed before publication. |

### Iroh

Iroh passed **5/5 in each direction**. All ten 64 MiB outputs matched the source hash. Each request read 262,088 bytes of protocol overhead.

| Direction | Receiver wall time | Request time | Payload rate |
|---|---:|---:|---:|
| Mac → EC2 | 26.889–32.001 s | 24.154–24.841 s | 2.58–2.65 MiB/s |
| EC2 → Mac | 33.074–34.508 s | 31.566–32.934 s | 1.94–2.03 MiB/s |

All ten senders reported direct and relay path selections. Every ticket exposed the sender's observed public IPv4 address. The exact-duration recovery and relay exposure checks remain open.

### CPU credits

| CloudWatch sample time (Pacific) | Credit balance | Credits spent |
|---|---:|---:|
| 15:32 | 0.000000 | 0.682830 |
| 15:37 | 0.000211 | 0.500191 |
| 15:42 | 0.000122 | 0.499700 |
| 15:47 | 0.000202 | 0.500239 |
| 15:52 | 0.000142 | 0.499771 |
| 15:57 | 0.000098 | 0.500338 |
| 16:02 | 0.000287 | 0.499621 |

The first sample includes instance startup and staging. The balance stayed below 0.001 credits across the series. Iroh passed the serial baseline at that balance. Veilid still missed the baseline gate.

### Teardown

`./scripts/ec2-test --region us-west-2 --name phase0-serial-t7i2f9 down` completed through the AWS CLI credential chain. AWS confirmed that the stack, instance, root disk, and security group were gone. The credit query returned seven samples for each metric after teardown.
