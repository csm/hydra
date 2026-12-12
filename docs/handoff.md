# Hydra handoff

Updated December 12, 2026.

**Phase 1 supports remote execution of the `Blake3` recipe.** A worker can discover a signed project catalog, claim a task using its enrolled Iroh identity, fetch a verified input over a resumable bulk stream, and submit a signed result with its output bytes. The coordinator uses the same durable lease and acceptance state for local and remote work. [Design](../DESIGN.md) · [Experiment history](handoff-history.md)

## Next work

1. Repeat the separate-uplink link-cut series with an automated harness that always restores the route, so a long outage tests recovery without a manual restart. Run a polling worker without `--once` for an outage longer than the worker's in-process retry budget of about 2 minutes, and include a second worker host to test lease expiry and reassignment across networks. [Results](#phase-1-separate-uplink-execution--december-12-2026) · [Cross-build guide](cross-build.md)
2. Add bulk upload for large result outputs. Outputs still travel inline in the signed submission, which is limited to the 1 MiB RPC request size.
3. Run participant traffic only through self-hosted relay and lookup services that follow the [operator policy](operator-policy.md). Verify n0 public-service retention before recommending those services for participants.
4. Before any binary, container, or crates.io release, generate per-binary license texts and notices. [Distribution and notices](distribution.md)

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

- **License.** MIT OR Apache-2.0 covers the code, the protocol specification, and the documentation. The repository now has `LICENSE-MIT`, `LICENSE-APACHE`, and a README. Every manifest, including the spikes, declares the license expression. Inbound contributions use the same license, with no CLA or DCO.
- **Distribution.** Phase 1 ships as source from tagged Git commits. The root and workspace crates set `publish = false`, so the path-only dependencies are not a blocker. No notices bundle is needed until Hydra ships binaries. [Distribution and notices](distribution.md)
- **Operator policy.** The approved policy limits identifying relay and lookup logs to 7 days and raw experiment evidence to 30 days after results are recorded. It keeps trace logging off outside declared diagnostic windows, requires Mainline to be off on lookup servers, and keeps n0 public services to synthetic controls only. [Operator policy](operator-policy.md)

[Close-out checks](handoff-history.md#phase-0-close-out--december-12-2026)

## Iroh separate-network privacy and relay-only recovery · December 12, 2026

All five 128 MiB transfers verified within 21.1–96.8 seconds of link restoration after a 20-second outage, with one same-store retry each and only relay paths observed. In the control checks, both service operators saw the peers’ public source sockets, the lookup operator saw requested endpoint IDs, and signed lookup records contained one relay URL and zero IP fields. [Mac–EC2 results](handoff-history.md#iroh-separate-network-privacy-and-relay-only-recovery--december-12-2026)

AWS confirmed both trial stacks, instances, root volumes, and security groups were removed. [Teardown record](handoff-history.md#teardown)

## Iroh control-plane separate-network series · December 11, 2026

The control probe passed 30/30 baselines and 10/10 recoveries, using n0 public relays and both self-hosted and public lookup in the baselines. After each 45-second recovery outage, the same reader resumed callbacks, verified a newer record, and completed a call, with only relay paths observed in relay-only trials. [Control-plane series](handoff-history.md#iroh-control-plane-separate-network-series--december-11-2026)

The probe still opens a connection for each request and tracks fetch and watch replay state separately in memory. Follow-ups are to bound `Endpoint::close`, reuse connections for calls, and persist replay state. [Probe follow-ups](handoff-history.md#decision-and-next-action)

## Phase 1 local execution

Two local workers completed distinct tasks, and the coordinator demonstrated stale-attempt rejection, idempotent replay after restart, and reassignment after an interrupted lease expired. [Local execution results](handoff-history.md#phase-1-local-execution--december-11-2026)

## Dependency and package review

The transfer graph includes MPL-2.0 `attohttpc` 0.30.1 and reaches a declared Rust 1.95 minimum. Package listing excludes machine-local Markdown files. [Dependency and packaging details](handoff-history.md#dependency-and-package-review--december-12-2026)

The workspace and both Iroh probes passed formatting, locked offline builds and tests, and all-targets Clippy. The recovery harness passed Python compilation and mock checks for forwarding the relay policy and CA and rejecting direct-path evidence. [Verification commands](handoff-history.md#verification-and-next-action)

## Earlier stages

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
