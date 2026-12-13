# Hydra handoff

Updated December 13, 2026.

**Phase 3 has started.** The project owner signed off Phase 2 on December 13, 2026 (Phase 1 signed off December 12, 2026). [Phase 3 design](phase-3.md) · [Experiment history](handoff-history.md)

## Phase 3 kickoff · December 13, 2026

The design starts with one active coordinator, one synchronously replicated standby, and operator-triggered promotion. The standby serializes replication and the epoch change so acknowledged results survive promotion and the former primary cannot commit after it. A promoted coordinator reports single-copy durability until a verified replacement standby is installed. The design also specifies worker reconnect and result replay, reassignable inference replica slots, and the fault matrix for sign-off. [Phase 3 design](phase-3.md)

`hydra verify-recovery <coordinator> <project_key>` checks one locked disk snapshot. It verifies the signed catalog, task inputs, pinned models, leases, accepted result evidence and artifacts, and stored inference decisions. The CLI integration test copies the coordinator directory and removes the source, then checks a healthy snapshot, missing files, same-size artifact corruption, and a damaged result signature. Each check preserves state and artifact bytes. The command verifies contents. Authority and freshness checking belong to the next implementation step.

On the M3 Max Mac (macOS 26.5.2, arm64, Rust 1.97.1), the following checks passed on Hydra 0.1.0:

- `cargo fmt --all --check`
- `cargo test --workspace --all-features --locked --offline` (76 tests, including local Iroh 1.5.0 loopback)
- `cargo test -p hydra --no-default-features --locked --offline` (14 tests)
- `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`

Standby replication, promotion, and elastic scheduling still need implementation. Separate-host failover, coordinator-loss fault injection, and cold standby transfer remain pending on that implementation.

## Phase 1 sign-off · December 12, 2026

The exit criterion was: "Workers discover a project, obtain tasks and submit verified artifacts; interrupted tasks can be retried." Each part has evidence across separate networks:

- **Discover.** Workers fetch a signed project catalog over Iroh, with durable replay protection, through self-hosted HTTPS relay and pkarr lookup. [Catalog discovery](handoff-history.md#phase-1-catalog-discovery--december-12-2026)
- **Obtain tasks.** Workers claim durable leases with their enrolled Iroh identity. Repeated claims recover the live attempt, and the coordinator reassigns a task after its lease expires. [Remote execution](handoff-history.md#phase-1-remote-execution--december-12-2026)
- **Submit verified artifacts.** Inputs arrive over a resumable bulk stream and are verified before publication. Results stream back with signed metadata. The coordinator verifies them before durable acceptance, and an exact replay is idempotent. [Bulk input](handoff-history.md#phase-1-resumable-bulk-input--december-12-2026) · [Result upload](handoff-history.md#phase-1-bulk-result-upload--december-12-2026)
- **Retry after interruption.** The project ran link cuts between a home uplink and EC2 workers. Cuts of 45 s and longer resumed from retained bytes, or reassigned the task after lease expiry. Every trial left exactly one accepted result. [Separate-uplink execution](handoff-history.md#phase-1-separate-uplink-execution--december-12-2026) · [Automated link-cut series](handoff-history.md#phase-1-automated-link-cut-series--december-12-2026) · [Upload recovery](handoff-history.md#phase-1-separate-uplink-upload-recovery--december-12-2026)
- **Participant services.** `hydra.metastatic.org` runs on the home NUC with a Let's Encrypt certificate and passes the policy audit. An external worker completed relay-only work through it, and the relay refused a key that was not on its allowlist. [Services](handoff-history.md#nuc-services-host--december-12-2026) · [Service guide](services.md)

These items carry forward. They are not Phase 1 blockers:
- Worker resource policies from the design are not implemented yet: time windows, idle detection, battery and thermal limits, and bandwidth limits.
- Gossip-triggered catalog refresh is not wired into the CLI.
- Retained input bytes are verified only as a whole artifact.
- Upgrade coordinators before workers.

## Phase 2 decisions · December 12, 2026

The project owner chose these:

- **Backend: llama.cpp as a subprocess.**
  - Pin a llama.cpp release tag. Build a binary for each platform: Metal on Apple Silicon, NEON on arm64 Linux, and a build with AVX, AVX2, FMA, and F16C off for the Celeron N4020 NUC, which has SSE4.2 only.
  - Verify each binary by SHA-256. Workers run only a locally installed, approved binary, and never a binary supplied by the project.
  - Enforce local limits by managing the child process.
- **Model: SmolLM2-1.7B-Instruct, GGUF Q4_K_M,** from the official `HuggingFaceTB/SmolLM2-1.7B-Instruct-GGUF` repository. The file is about 1.06 GB, under Apache-2.0, with published pretraining and post-training data. Pin the model file by SHA-256 and distribute it as a content-addressed artifact.
- **Dataset: GSM8K test split,** with 1,319 problems under the MIT license. Use greedy decoding. Validation and deduplication compare the final number extracted from each replica, not the generated text.
  - llama.cpp gives no guarantee of bitwise reproducibility across thread counts, CPU architectures, or Metal and CPU. So a token-level match across hardware is not expected.

The [research notes](handoff-history.md#phase-2-backend-and-model-research--december-12-2026) list the alternatives that were considered.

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

## Phase 2 three-host pilot · December 12, 2026

The Metal Mac, no-AVX NUC, and arm64 EC2 worker finished the twelve-shard GSM8K batch through an allowlisted private Iroh relay and lookup on the Mac. The coordinator accepted 28 signed completions in 18 minutes 17.5 seconds. Eight of twelve initial pairs agreed. Four tiebreaks left nine consensus decisions and three unresolved shards. One consensus answer matched its GSM8K reference. The NUC recovered its original lease after a process-group interruption, and the live coordinator acknowledged an exact replay with no change to the stored evidence. The temporary `t4g.small` stack in `us-west-2` was deleted and verified absent (instance terminated, root volume and security group removed). [Topology, versions, timings, and teardown](handoff-history.md#phase-2-three-host-pilot--december-12-2026)

## Phase 2 exit evidence review · December 12, 2026

Reviewed at commit `edf9230` against the [Phase 2 exit criterion](../DESIGN.md#development-roadmap) ("Multiple heterogeneous machines complete a shared batch with validated, deduplicated results") and the [first concrete experiment](../DESIGN.md#first-concrete-experiment). All local checks passed on the M3 Max Mac (`cargo test --workspace --all-features --locked --offline` 73/73, `cargo test -p hydra --no-default-features --locked --offline` 14/14, `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, `cargo fmt --all --check`, `python3 -B scripts/hydra-services-test.py` 131/131, `python3 -B scripts/p1-separate-uplink-test.py`, and `python3 -m py_compile spikes/phase2-inference/benchmark.py`).

- **Covered by the pilot and test suite.** Three heterogeneous hosts (Metal Mac, SSE4.2 NUC, arm64 EC2) completed the 12-shard GSM8K batch using pinned `SmolLM2-1.7B-Instruct` Q4_K_M and `llama.cpp` `b13171`, with signed output validation, 2-of-3 quorum and tiebreaks, single-worker serial baseline comparison, NUC lease recovery after process-group interruption, and live exact-replay deduplication. Unit and Iroh loopback integration tests cover replica rotation, lease fencing, tiebreak gating, coordinator restart persistence, conflicting/foreign/corrupt rejections, and binary/model preflight checks.
- **Unmeasured or unimplemented items.**
  - **Cold model transfer (`1,055,609,536` bytes).** The pilot pre-staged the model locally. The [cold-transfer follow-up](#phase-2-cold-model-transfer--december-13-2026) covers this gap.
  - **Sustained heterogeneous throughput.** The 12 pilot shards generated 2–38 tokens, and EC2 `t4g.small` credits rose while waiting on the NUC. The [sustained follow-up](#phase-2-sustained-throughput--december-13-2026) measured a longer workload and credit exhaustion.
  - **Pilot topology and resilience limits.** The 3-host pilot reached Mac-hosted relay and lookup services over SSH reverse forwards rather than `hydra.metastatic.org`. In `ReplicaSet`, each enrolled worker is pinned to a fixed slot per shard (`rotating_workers`), so one permanently offline worker stalls any shard where it holds an initial or needed tiebreak slot. The 1 MiB catalog RPC limit prevents publishing all 1,319 GSM8K rows with embedded recipes in one batch, and `hydra` still expects process-group termination signals so `llama-server` does not stay running.

**Decision (December 12, 2026):** Measure the remaining Phase 2 gaps before Phase 2 sign-off rather than signing off on the 12-shard pilot alone.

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

## Phase 2 sustained throughput · December 13, 2026

The Metal Mac, SSE4.2 NUC, and arm64 EC2 worker reached terminal decisions on 36 longer GSM8K shards over the `hydra.metastatic.org` participant relay. The batch accepted 105 signed replicas in 1 h 30 min 50 s, with 13 consensus decisions and 23 unresolved. The same rows finished on the serial Mac in 141.59 s using one execution per row. The NUC set the batch pace and peaked at 70 °C. EC2 Standard CPU credits reached zero with work still queued, and CPU utilization held near 20% in the next three five-minute buckets. The Mac and NUC used local TLS forwarding to the participant services after public-address catalog timeouts. EC2 used the public address. The relay configuration was restored and the temporary EC2 resources were verified removed. [Topology, throughput, network measurements, and teardown](handoff-history.md#phase-2-sustained-throughput--december-13-2026)

## Phase 2 sign-off · December 13, 2026

Reviewed and signed off by the project owner at commit `743725a` against the [Phase 2 exit criterion](../DESIGN.md#development-roadmap) ("Multiple heterogeneous machines complete a shared batch with validated, deduplicated results"), the [first concrete experiment](../DESIGN.md#first-concrete-experiment), and the Phase 2 architecture invariants (`hydra-protocol` has no networking or ML runtime dependencies; `Transport::call`, `bulk_connection`, `upload_bulk`, and `FilteredLookup` enforce the configured `Policy` and relay allowlist across reconnects). All local checks passed on the Mac (macOS 26.5.2, arm64, Rust 1.97.1): `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline` (76/76), `cargo test -p hydra --no-default-features --locked --offline` (14/14), `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, `python3 -B scripts/hydra-services-test.py` (131/131), `python3 -B scripts/p1-separate-uplink-test.py`, and `python3 -m py_compile spikes/phase2-inference/benchmark.py`. `cargo zigbuild` was not re-run during this review (last passed on the `743725a` tree as recorded above).

- **Phase 2 deliverable and exit criterion satisfied.**
  - **Supported model and inference backend.** Pinned `SmolLM2-1.7B-Instruct` Q4_K_M GGUF (`1,055,609,536` bytes, verified by BLAKE3 and SHA-256) and locally installed, operator-approved `llama.cpp` `b13171` (`88405c1`) `llama-server` subprocesses verified by SHA-256 before execution.
  - **Heterogeneous batch execution with validation and deduplication.** Three distinct architectures/backends (Metal Mac, SSE4.2 NUC without AVX, arm64 NEON EC2) completed both the 12-shard GSM8K pilot (28 accepted completions, 18 min 17.5 s) and the 36-shard longer-generation batch over `hydra.metastatic.org` (105 accepted completions, 1 h 30 min 50 s, 0 deadline hits), with 2-of-3 quorum/tiebreak consensus, independent GSM8K scoring, live process-group lease recovery, and live exact-replay deduplication.
  - **Cold model distribution and resume.** `work-remote` fetched the `1,055,609,536`-byte GGUF over `hydra/bulk/1` from Mac to NUC (`309.872 s` cold transfer), resumed from `134,231,612` retained bytes after interruption (`285.202 s` suffix), verified size, BLAKE3, and SHA-256 before publishing, reused the warm cache (`0` bytes in `3.499 s`), and left one accepted result across restarts.
  - **Measurements vs. single-machine baseline.** Serial Mac baselines (`42.7 s` for 12 shards; `141.59 s` for 36 shards), NUC thermals (`70 °C` peak), EC2 Standard CPU credit exhaustion and recovery, and relay socket byte counters (`>= 9,113,494` sent / `>= 7,678,532` received) are recorded.
- **Carried-forward items (non-blocking for Phase 2 sign-off).**
  - **Single-authority and static replica slots (Phase 3 scope).** `ReplicaSet` binds each shard to fixed slots (`rotating_workers`), so a permanently offline worker stalls its assigned shards, and the coordinator has no failover or artifact replication yet.
  - **Catalog RPC size limit.** The 1 MiB response limit prevents publishing all 1,319 GSM8K shards with embedded v1 recipes in one catalog.
  - **LAN public-address catalog timeouts and signal handling.** Mac and NUC hit catalog timeouts against `hydra.metastatic.org` over the public address on the shared LAN (worked around via local TLS forwarders during the sustained run), and stopping a running worker cleanly requires signaling its process group so `llama-server` exits immediately.
  - **Accuracy / quorum tuning (Phase 4+ scope) and Phase 1 carry-forwards.** SmolLM2-1.7B GSM8K exact match (`1/12` and `5/36`) and cross-hardware agreement (`8/12` and `3/36` initial) reflect model/recipe behavior on greedy cross-backend inference; Phase 1 carry-forwards (worker resource policies, CLI gossip refresh, partial-byte chunk verification) remain open.

## Next work

1. **Phase 3 (Resilience).** Implement versioned authority and committed revision storage, then bootstrap a standby and replicate referenced artifacts before acknowledgment. [Implementation and fault gates](phase-3.md#implementation-and-fault-gates)
2. Before any binary, container, or crates.io release, generate per-binary license texts and notices. [Distribution and notices](distribution.md)

## Earlier phases

### Phase 0 close-out · December 12, 2026

- **License.** MIT OR Apache-2.0 covers the code, the protocol specification, and the documentation. The repository now has `LICENSE-MIT`, `LICENSE-APACHE`, and a README. Every manifest, including the spikes, declares the license expression. Inbound contributions use the same license, with no CLA or DCO.
- **Distribution.** Phase 1 ships as source from tagged Git commits. The root and workspace crates set `publish = false`, so the path-only dependencies are not a blocker. No notices bundle is needed until Hydra ships binaries. [Distribution and notices](distribution.md)
- **Operator policy.** The approved policy limits identifying relay and lookup logs to 7 days and raw experiment evidence to 30 days after results are recorded. It keeps trace logging off outside declared diagnostic windows, requires Mainline to be off on lookup servers, and keeps n0 public services to synthetic controls only. [Operator policy](operator-policy.md)

[Close-out checks](handoff-history.md#phase-0-close-out--december-12-2026)

### Iroh separate-network privacy and relay-only recovery · December 12, 2026

All five 128 MiB transfers verified within 21.1–96.8 seconds of link restoration after a 20-second outage, with one same-store retry each and only relay paths observed. In the control checks, both service operators saw the peers’ public source sockets, the lookup operator saw requested endpoint IDs, and signed lookup records contained one relay URL and zero IP fields. [Mac–EC2 results](handoff-history.md#iroh-separate-network-privacy-and-relay-only-recovery--december-12-2026)

AWS confirmed both trial stacks, instances, root volumes, and security groups were removed. [Teardown record](handoff-history.md#teardown)

### Iroh control-plane separate-network series · December 11, 2026

The control probe passed 30/30 baselines and 10/10 recoveries, using n0 public relays and both self-hosted and public lookup in the baselines. After each 45-second recovery outage, the same reader resumed callbacks, verified a newer record, and completed a call, with only relay paths observed in relay-only trials. [Control-plane series](handoff-history.md#iroh-control-plane-separate-network-series--december-11-2026)

The probe still opens a connection for each request and tracks fetch and watch replay state separately in memory. Follow-ups are to bound `Endpoint::close`, reuse connections for calls, and persist replay state. [Probe follow-ups](handoff-history.md#decision-and-next-action)

### Phase 1 local execution

Two local workers completed distinct tasks, and the coordinator demonstrated stale-attempt rejection, idempotent replay after restart, and reassignment after an interrupted lease expired. [Local execution results](handoff-history.md#phase-1-local-execution--december-11-2026)

### Dependency and package review

The transfer graph includes MPL-2.0 `attohttpc` 0.30.1 and reaches a declared Rust 1.95 minimum. Package listing excludes machine-local Markdown files. [Dependency and packaging details](handoff-history.md#dependency-and-package-review--december-12-2026)

The workspace and both Iroh probes passed formatting, locked offline builds and tests, and all-targets Clippy. The recovery harness passed Python compilation and mock checks for forwarding the relay policy and CA and rejecting direct-path evidence. [Verification commands](handoff-history.md#verification-and-next-action)

### Earlier stages

- **Loopback relay and lookup.** The self-hosted services exposed client source sockets even with relay-only transport. A 128 MiB transfer recovered through a loopback relay restart over HTTPS with a private CA, and a separate interrupted run verified reuse of retained bytes. [Loopback results](handoff-history.md#iroh-operator-exposure--december-12-2026)
- **Veilid decision.** The project dropped Veilid after it missed the public-network baseline gate in both directions and its isolated keyed network failed to cold-start on 0.5.8. The project chose self-hostable DNS/pkarr lookup for Iroh, with decentralized lookup still possible behind the interface. [Decision record](handoff-history.md#control-plane-decision-drop-veilid--december-11-2026)
- **Iroh control-plane prototype.** The probe verified signed record fetches, gossip watches, and echo calls with public and self-hosted lookup in single-host smoke tests. The publisher kept its endpoint ID across restart, and observed relay-only connections used relay paths. [Prototype results](handoff-history.md#iroh-control-plane-probe--december-11-2026)
- **Keyed Veilid readiness rerun.** The seed and peers exchanged packets, but every node stalled because dial-info confirmation needed signed peer information that no node could publish before confirmation. Static dial information bypassed confirmation but still left the network without eligible relays. [Readiness rerun](handoff-history.md#keyed-veilid-readiness-rerun--december-11-2026)
- **Veilid inspection.** The diagnostic exposed readiness state and sanitized routing and relay counts. A public-network smoke run parsed all 90 routing entries. [Inspection results](handoff-history.md#veilid-inspect-probe--december-11-2026)
- **Private Veilid bootstrap.** The reader retrieved the signed bootstrap record over TCP and UDP, but the publisher and reader never reached readiness, even with seven hosts. [Private-network spike](handoff-history.md#private-veilid-server-spike--december-11-2026)
- **Veilid reply tracing.** Four of eight Mac–EC2 calls completed, one reply arrived after the deadline, and three timed out without a matching publisher callback. The endpoint traces could not locate the failures along the route. [Call trace](handoff-history.md#veilid-reply-trace--december-11-2026)
- **Public-network transport recovery.** Iroh verified all five Mac–EC2 transfers after 20-second outages in the original receiver processes. The Veilid diagnostic reproduced the acknowledgment failure, with all seven reader calls timing out. [Transport checks](handoff-history.md#phase-0-transport-checks--december-11-2026)
- **Serial Mac–EC2 baseline.** Iroh passed 5/5 transfers in each direction. Veilid passed 1/5 from Mac to EC2 and 0/5 in reverse. [Serial rerun](handoff-history.md#serial-baseline-rerun--december-11-2026)
- **Initial Mac–EC2 series.** Both probes missed the baseline gate during overlapping trials. Iroh recovered two transfers after outages longer than planned, while Veilid never reached the outage. [Acceptance thresholds](handoff-history.md#separate-network-acceptance-thresholds) · [Trial results](handoff-history.md#macec2-series--december-11-2026) · [Decision at the time](handoff-history.md#phase-0-decision-after-overlapping-trials)
- **Shared-uplink interruption.** In the Mac–NUC smoke runs, Veilid recovered a watch, forced read, and call after a 45-second cut, and Iroh verified its transfer after a 20-second cut. The Iroh ticket exposed the sender’s public egress address even when the transfer used a relay path. [Link interruption results](handoff-history.md#controlled-link-interruption)
- **Initial probe verification.** Single-host checks demonstrated Veilid calls and Iroh transfer integrity, cache reuse, and resume. Both probes also worked across the Mac and NUC, where Iroh verified 64 MiB transfers in both directions. [Initial setup](handoff-history.md#current-state--december-11-2026) · [Single-host checks](handoff-history.md#single-host-verification) · [Two-host checks](handoff-history.md#two-host-verification)
- **Early dependency and build checks.** Both probes passed locked offline builds, formatting, tests, and Clippy. The first license inventory flagged MPL-2.0 dependencies and the experimental status of `iroh-blobs` 0.105.0. [Build checks](handoff-history.md#local-checks) · [License inventory](handoff-history.md#dependency-review)
- **EC2 test workflow.** Lint and mock lifecycle checks passed, and a live smoke test verified stack creation, SSH access, and complete resource cleanup. [EC2 workflow verification](handoff-history.md#ec2-workflow-verification)
