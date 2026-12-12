# Hydra experiment history

See the [current handoff](handoff.md) for project status and next steps. Entries here record the results and follow-up plans at the time of each run.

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
