# Hydra handoff

Updated December 16, 2026.

**The owner signed off Phase 3 on December 14, 2026.** The approval covers coordinator process recovery with relay and lookup available, reviewed at `759e8e4`. [Review and verification](#phase-3-owner-review--december-14-2026) · [Experiment history](handoff-history.md)

## Phase 4 compatibility spike · December 14, 2026

The parent manifest pins nine files at `31b70e2e869a7173562077fd711b654946d38674`, including the tokenizer and the 3,422,777,952-byte Safetensors parent. The M3 Max Mac (macOS 26.5.2 arm64) fetched the public Hugging Face files using curl 8.7.1 and verified every length and SHA-256. The lock pins separate training and conversion environments. Linux x86-64 dependency resolution selects PyTorch `2.7.1+cu128` for training and `2.11.0+cpu` for conversion. [Run guide](../spikes/phase4-compatibility/README.md) · [Parent manifest](../spikes/phase4-compatibility/parent.json)

On the same Mac, CPython 3.12.16, PyTorch 2.7.1, Transformers 4.53.3, and PEFT 0.16.0 ran two synthetic CPU LoRA steps over 104 tokens. Load, training, adapter save, validation, reload, and merge took 7.21–7.32 s across the successful runs, excluding staging and final evidence hashing. Observed peak RSS reached 12.48 GiB. Validation checked 96 tensors and the merge checked all 48 target weights. The reloaded adapter and merged model chose the same top token. Their maximum logit difference was 0.000328 and RMSE was 0.000032. The initial elementwise tolerance blocked a valid merge on the Mac. The rerun enforced explicit absolute and RMS limits and final-token agreement.

On the Mac, the llama.cpp `b13171` source (`88405c1`) converted both models to F16 in 10.1–10.8 s per model with PyTorch 2.11.0 and Transformers 4.57.6, then quantized them to Q4_K_M in 28.7–29.4 s per model with two threads. Exactly the 48 LoRA target tensors differed in the quantized files. Each GGUF rendered the same chat template and produced the same 41 prompt token IDs as Transformers. Both models completed the chat on Metal with 25 of 25 layers offloaded and on arm64 CPU with zero layers offloaded, using llama.cpp `b13171` (AppleClang 17.0.0).

| Artifact | Bytes | SHA-256 |
| --- | ---: | --- |
| LoRA adapter Safetensors | 3,158,328 | `cd40a28a257694e18720fba608d97ecd3489f77aafb0e61d7bbbac4eea0c58e0` |
| Untouched parent Q4_K_M | 1,055,609,856 | `62d605844436b53eb7df228050a809bf7cb776de30e3bc4b70fa0fa8d69bdae0` |
| Merged model Q4_K_M | 1,055,609,376 | `4e625e2dcb0ffca22e6ff71a36fdb9643efe6976819ac3a1f6010723d70b3efc` |

The Python harness passed compilation, lint, and negative input checks for corrupt bytes, symlinks, unexpected files, invalid adapter options, and missing tensors. The Mac passed `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline` (91 tests), `cargo test -p hydra --no-default-features --locked --offline` (17 tests), and `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings` with Rust 1.97.1, Hydra 0.1.0, and Iroh 1.5.0.

Local verification closed on December 15. With the same host and pinned versions, the documented offline training and conversion commands reproduced byte-identical adapter, F16, and Q4_K_M files. Both regenerated models completed the chat on Metal and arm64 CPU with matching prompt token IDs. The 91 workspace tests, all-feature Clippy, Python compilation and lint, and the offline lock check passed again.

The December 16 evaluation rerun used the exact Q4_K_M pair in the table above. On the M3 Max Mac (macOS 26.5.2 arm64, CPython 3.12.16, llama.cpp `b13171` built with AppleClang 17.0.0), both models matched the Transformers chat render and all 41 prompt token IDs. With two threads, both stopped normally after two or three generated tokens. The server logs recorded 25 of 25 layers offloaded on Metal and zero on CPU. Local evidence is under `target/phase4-mac-match.OnSPb8`.

With owner approval, AWS increased the Oregon On-Demand G/VT quota from zero to 8 vCPUs (`L-DB2E81BA`). Requests pinned to individual availability zones hit `InsufficientInstanceCapacity`. A regional `g6.2xlarge` request succeeded in `us-west-2d`.

### Linux/CUDA smoke · December 16, 2026

The locked smoke passed at `6d691b0` on an EC2 `g6.2xlarge` with an AMD EPYC 7R13 CPU and NVIDIA L4 (compute capability 8.9, 22,615 MiB free at preflight). The host ran Ubuntu 24.04.5 LTS x86-64, kernel `7.0.0-1021-aws`, and NVIDIA driver `620.70.10`. The AMI root disk had 22 GiB free, so staging used the instance's pre-mounted NVMe scratch with 391 GiB free. uv 0.13.10 installed both locked environments with CPython 3.12.16. `stage.py fetch` verified all nine pinned files before they were made read-only. Training, conversion, and inference ran as an unprivileged user in a network namespace with only loopback.

PyTorch `2.7.1+cu128` with CUDA 12.8, Transformers 4.53.3, and PEFT 0.16.0 completed two CUDA LoRA steps over 104 synthetic tokens in 0.30 s. The training command took 41.74 s wall-clock, with 27.89 s measured inside the runner from load through merge and save. Peak PyTorch GPU memory was 6.62 GiB allocated and 6.65 GiB reserved. Peak process RSS was 13.42 GiB. The runner validated all 96 adapter tensors and checked the merge of all 48 target weights. Reloaded adapter and merged logits agreed on the final top token (504), with maximum absolute difference `0.00021935` and RMSE `0.00001045`.

PyTorch `2.11.0+cpu` and Transformers 4.57.6 converted the untouched parent and merged model. llama.cpp `b13171` (`88405c1`, GNU 13.3.0) quantized each to Q4_K_M with two threads. Conversion took 12.72–14.19 s per model, quantization 54.84–54.85 s, and the full conversion command 175.91 s wall-clock. Both GGUFs completed the same chat on the Linux x86-64 CPU with zero GPU layers and matched the Transformers template and all 41 prompt token IDs. Exactly the 48 LoRA targets differed between the two quantized models. The Linux and Mac builds of the untouched parent Q4_K_M had the same length and different SHA-256 digests.

| Linux artifact | Bytes | SHA-256 |
| --- | ---: | --- |
| LoRA adapter Safetensors | 3,158,328 | `7f27b0a33b73e8c047913b05dc0191f193af9ef013fb931237711729b65a1eb0` |
| Untouched parent F16 | 3,424,736,256 | `024993f4e682e40a739223083ddcbc19c2364932a4b390ebd1175e6a2d549592` |
| Merged model F16 | 3,424,735,776 | `12114ffde949428ca7b9de275e13db86e62729f54a4d7d2ac2d6c465631e3147` |
| Untouched parent Q4_K_M | 1,055,609,856 | `35da0d866e03ccdf6572f249c738f4a9e0bb537f1e00b5e910290a4591fac733` |
| Merged model Q4_K_M | 1,055,609,376 | `d5edbfeccf896eed7258a96cf416584eaa4f7038e8e746aa53985ad3321207a2` |

The documented `train.py --device cuda` and `convert.py --threads 2 --gpu-layers 0 --device none` commands both exited zero. The Mac copy of `training.json`, `evidence.json`, the adapter, run logs, `CMakeCache.txt`, and the source and lock pins is under `target/phase4-cuda-20261216.VGx4F0`. The transferred adapter hashes and the training digest embedded in conversion evidence were verified locally.

The instance stayed in `shutting-down` after the initial termination request. After the evidence was saved, a forced termination was requested and SSH ingress was revoked. AWS confirmed the instance terminated and the root volume and security group were deleted.

### Independent CUDA runner qualification · December 16, 2026

A separate EC2 `g6.2xlarge` in `us-west-2a` reproduced the locked `train.py --device cuda` smoke at `6d691b0`. The host ran Ubuntu 24.04.5 x86-64, kernel `7.0.0-1021-aws`, and NVIDIA L4 with driver `620.70.10`. The runner used CPython 3.12.16, PyTorch `2.7.1+cu128` with CUDA 12.8, Transformers 4.53.3, and PEFT 0.16.0. The verified inputs were read-only. Training ran as an unprivileged user in a network namespace with only loopback.

Two steps over 104 tokens took 0.299 s. The command finished in 53.57 s, with 37.51 s measured inside the runner and peak RSS of 13.26 GiB. Peak GPU allocated and reserved memory were 6.62 GiB and 6.65 GiB. The runner validated 96 adapter tensors and checked 48 merge targets. The adapter and merged model agreed on final top token 504, with maximum logit difference `0.00021935` and RMSE `0.00001045`. The copied 3,158,328-byte adapter independently verified as `7f27b0a33b73e8c047913b05dc0191f193af9ef013fb931237711729b65a1eb0`, byte-identical to the earlier L4 run. The merged Safetensors inventory also recorded identical digests. Local evidence is under `target/phase4-cuda-verified.4J1GC6`.

An earlier second-host run exited successfully. Its local collector lacked execute permission, and the training and conversion outputs were lost when that host shut down. The verified rerun exercised training, adapter validation, reload, and merge. The first CUDA trial above supplies the Linux conversion evidence. AWS confirmed both second-host trial instances terminated and their root volumes and SSH security groups were deleted.

### Matched GGUF evaluation profiles · December 16, 2026

The NUC and Graviton2 passed with the exact Mac-converted parent and merged GGUFs listed above. Both hosts verified each length and SHA-256, matched the Transformers-rendered chat and all 41 prompt token IDs, and generated `4.` with a normal stop. They used llama.cpp `b13171` (`88405c1`), two threads, a 512-token context, one loopback slot, zero GPU layers, temperature 0, seed 42, and a 32-token completion limit.

- **NUC.** Celeron N4020 with SSE4.2 and no AVX, Ubuntu 22.04.5 x86-64, kernel `5.8.18-glk`, Python 3.10.12, and GNU 11.4.0. The parent and merged models started in 4.89 s and 4.95 s and completed their requests in 32.29 s and 32.35 s. The approved server SHA-256 was `f4c169e398d1f640438fbb388d922fe2b4110c2a54b1f0cc453f141ae95e1bfc`. The remote trial directory was removed. Local evidence is under `target/phase4-nuc-smoke`.
- **Graviton2.** EC2 `t4g.small` in `us-west-2`, Ubuntu 24.04.5 arm64, kernel `7.0.0-1021-aws`, and GNU 12.2.0 with NEON and DOTPROD. Prompt and generation time reported by the server totaled about 1.82 s per model. The approved server SHA-256 was `6cd3f2c1bef7ff072dd56b9f7fc9059f109db5886ff6891ccce2fc8322bfb7d7`. `scripts/ec2-test down` removed the host, root volume, and security group. An independent status check confirmed the stack was absent. Local evidence is under `target/phase4-arm-1216-test`.

The Mac Metal, Mac arm64 CPU, NUC SSE4.2 CPU, and Linux Graviton2 CPU now have matching-file smoke evidence. The experiment used one synthetic prompt per model and profile. The pilot's 96 held-out prompts still require model-bound preflight.

## Phase 4 plan · December 14, 2026

The proposed pilot uses two independent SmolLM2-1.7B-Instruct LoRA runs, deterministic GSM8K preparation, and a paired 96-row evaluation. The candidate and untouched parent use the same conversion and inference settings. The signed candidate manifest binds the inputs, attempt evidence, selected adapter, and reproducible report. [Phase 4 plan](phase-4.md)

On the M3 Max Mac (macOS 26.5.2 arm64), Python 3.14.3 fetched the two public GSM8K source files from GitHub at revision `b0bb162abedc65e1fdd8e93ed090fd7598ee68bc`. Both matched the documented lengths, row counts, and SHA-256 pins. `cargo test --workspace --all-features --locked --offline` passed all 91 tests, including loopback networking, on the same host with Rust 1.97.1, Hydra 0.1.0, and Iroh 1.5.0. Formatting and local Markdown link checks passed.

### Held-out data decision · December 16, 2026

Phase 2 screened all 1,319 GSM8K test prompts and generated completions for the 1,207 within the v1 limit of 160 prompt tokens. The exposure audit reproduced that count by tokenizing the pinned test file with the Phase 2 prompt, model, and Mac `llama-server` binary. The historical run records the aggregate count. The reconstruction identifies eligible rows, and all 54 separately documented completion rows fall within that set. The audit found no cross-split or within-test duplicate questions after NFC and whitespace folding with Unicode 16.0. [Phase 2 screening record](handoff-history.md#phase-2-sustained-throughput--december-13-2026) · [Dataset rules](phase-4.md#dataset-preparation)

Excluding all screened prompts leaves zero rows. Excluding historical completions leaves 112 rows with 161–253 prompt tokens under the old recipe. Excluding the two individually documented prompt-only rejections as well would leave 110. The audit script and per-row token counts are under `target/phase4-exposure-audit.aFFGt7`.

The owner chose a fresh held-out benchmark. Phase 4 now uses Scale AI's GSM1k for the 96-row comparison and GSM8K train for 512 training and 64 development rows. The M3 Max Mac verified the pinned 389,520-byte Arrow stream and parsed 1,205 non-null questions and positive integer answers using CPython 3.14.3 and PyArrow 23.0.1. The Arrow answer field is `int64`. The generated dataset card describes it as a string. The normalized audit found four GSM1k questions matching GSM8K train and zero matching GSM8K test. Exclude all eight matching records. Retain GSM8K test for the exposure and duplicate audit. The new intake evidence is under `target/phase4-gsm1k-intake.8Xhk5M`. [Updated pilot plan and source pins](phase-4.md#dataset-preparation)

The selection check used Unicode 16.0.0 NFC and `White_Space`. After exclusions it found 7,469 eligible GSM8K train rows and 1,201 eligible GSM1k rows. The documented seed and BLAKE3 encoding produced 512 training rows, 64 development rows, and 96 test rows, with the first 12 test rows as the reference subset. The offline rerun reproduced the scratch selection file byte for byte. Its SHA-256 is `2f0ca25618937bc41afeba2c9648e34a164b51e921f551c351edfbf22b237345`.

The dataset's paper names MIT for the full release. Confirm the applicable grant before redistributing its prompts in pilot catalogs. Dataset preparation and the distributed interruption/retry gate remain open.

The M3 Max Mac passed `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline`, `cargo test -p hydra --no-default-features --locked --offline`, and `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings` with Rust 1.97.1, Hydra 0.1.0, and Iroh 1.5.0. `git diff --check` and local documentation link checks passed.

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

## Next work

1. **Implement deterministic dataset preparation.** Build the bounded intake and versioned preprocessing recipe for GSM8K training and development and GSM1k evaluation. Reproduce the manifest and shards on an independent host, then run a distributed interruption and verified retry. Confirm the GSM1k grant before redistributing prompts in pilot catalogs. [Implementation order](phase-4.md#implementation-order-and-exit-checks)
2. Before any binary, container, or crates.io release, generate per-binary license texts and notices. [Distribution and notices](distribution.md)

## Phase 2 sign-off · December 13, 2026

The owner signed off at `743725a`. A Metal Mac, an SSE4.2 NUC, and an arm64 EC2 worker completed 12- and 36-shard GSM8K batches with pinned SmolLM2-1.7B and llama.cpp. The coordinator validated signed results and deduplicated an exact replay. The Mac-to-NUC cold model transfer resumed from retained bytes before the worker claimed a lease. The NUC set the pace in the sustained run, and EC2 exhausted its CPU credits. [Sign-off and experiment results](handoff-history.md#phase-2-sign-off--december-13-2026) · [Run guide](phase-2.md)

- Phase 3 addresses the single coordinator and fixed replica slots that can stall a shard when a worker goes offline.
- The 1 MiB catalog limit prevents a single batch of all 1,319 GSM8K rows. The sustained run used local TLS forwarding to work around LAN catalog timeouts. Stop inference workers by signaling the process group so `llama-server` exits.
- Model accuracy and cross-hardware agreement remain open for Phase 4 and later.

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
