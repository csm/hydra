# Hydra handoff

Updated December 27, 2026.

## Phase 4 report evidence · December 27, 2026

New development stages sign a v2 run binding that covers both committed adapters, the merge and conversion records, the two GGUFs, and the matched parent. Training export and offline recovery recognize the exact frozen pilot bundle digest from December 21. Training initialization, claims, execution, submissions, and replication still require the current bundle. The original v1 development catalogs support a retrospective lineage check through `hydra inference evaluation develop verify-lineage`. [Development run guide](phase-4.md#score-development-rows-and-select-the-candidate)

The v4 report reads the verified snapshots for attempt counts, tiebreaks, and accepted execution failures. It accepts pinned relay samples and the single-host observations as supplemental evidence. The v600 relay samples cover all six catalog windows, with 1,017,117 bytes counted in each direction. The snapshots record 515 allocations, 515 accepted results, 131 tiebreaks, and zero accepted execution failures. Per-profile transfer bytes and same-attempt replay and reconnect counts remain unavailable from the retained data. [Report run guide](phase-4.md#stage-serve-and-reconstruct-the-evaluation)

The single-host reference ran both GGUFs on the sealed 12-row subset on the M3 Max Mac (macOS 26.5.2 arm64) with Hydra 0.1.0, Rust 1.97.1, and llama.cpp `b13171` (`88405c1`). It used the qualified Metal profile with two threads and a 99-layer offload setting. The parent scored 3/12 with 11 valid completions and 11.887 s of executor time. Seed 43 scored 4/12 with 10 valid completions and 11.642 s of executor time.

Two v4 reconstructions produced byte-identical reports with SHA-256 `4124b66d1de372c72ca3994cd6b89496aaeb3c9bba6ad7015f02622d72a3e176`. The distributed scores and bootstrap interval match the frozen report. The pilot still has 29 paired consensus rows against the required 90. The retrospective lineage verified both seed GGUFs and matched the held-out parent and selected candidate pins. The record SHA-256 is `5c2735057a4954f5ebe251225656eb8f08f951e52257111cace6605a94782f2e`. The report, reference observations, transfer samples, lineage record, and reconstruction commands are private under `target/phase4-report-evidence.v9p0hi5k`. This run used the retained network snapshots and ran the reference locally.

The local v2 staging smoke produced four signed catalogs in scratch generations 17–20. Their signed lineage matches the retrospective record. The first catalog initialized and passed `hydra verify-recovery` on the same Mac with Hydra 0.1.0 and Iroh 1.5.0. The smoke catalogs were never served. The frozen training snapshot passed recovery verification, and a fresh seed 42 export reproduced the original receipt and both adapter files byte for byte.

On the same Mac, `cargo --config 'profile.release.package.hydra.debug=1' test --workspace --release --all-features --locked --offline -j 2 -- --test-threads=8` passed 120 tests. `cargo --config 'profile.test.package.hydra.debug=1' test --features network --locked --offline --test replication_process_loss` passed both debug-only recovery tests. The focused evidence checks also passed with `--no-default-features`. Formatting, `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, the five Python preflight tests, Markdown links, and `git diff --check` passed.

## Phase 4 paired held-out evaluation · December 22, 2026

The frozen Hydra build verified the signed protocol, locked seed 43 selection, and final-pair preflight. The private `heldout-stage-v600` run has BLAKE3 `47b3b9cf04fea54e673a88cba64ea008ac8a09b3f88968bea1a3f55bb31ca089`. Generations 11–13 assign the matched parent and generations 14–16 assign seed 43. Each catalog has 32 rows. Both models have the same ordered 96 held-out rows. All six coordinator directories passed `verify-recovery` after initialization. The initial snapshots recorded zero leases and votes, and the report command rejected them as incomplete. The Mac Metal and CPU caches hold both models. The stage, inventory, initial status, and run commands are under `target/phase4-live-pilot.j34GGdXE`.

The owner refreshed AWS credentials on December 22. Evaluation resumed with the Metal and CPU profiles on the M3 Max Mac (macOS 26.5.2 arm64) and a Graviton2 `c6g.large` worker (`i-0d7a56c7c2004d87f`, `us-west-2c`, Ubuntu 24.04.5 arm64, kernel `7.0.0-1021-aws`). Both hosts used the frozen Hydra 0.1.0 build with Rust 1.97.1, Iroh 1.5.0, and the pinned llama.cpp `b13171` runners. The Graviton2 worker connected through the Mac's allowlisted Iroh relay 1.7.0 and pkarr lookup 1.5.0 with relay-only policy over SSH reverse forwards. Both GGUFs verified and were cached before their respective catalogs ran. All six snapshots reached 32 terminal rows, cleared worker outboxes, and passed `verify-recovery`.

The paired report recorded 4/96 exact matches for the parent and 27/96 for seed 43. The 95% paired bootstrap interval for the difference was +14.6 to +33.3 percentage points using all assigned rows. Consensus covered 66 parent rows, 45 candidate rows, and 29 paired rows. Both models had zero terminal failures. The signed protocol requires at least 90 paired consensus rows, so its statistical improvement criterion was unmet. The report also lists transfer bytes, retry history, and the single-host reference as pending.

The six catalogs took 2,679.2 s in total and committed 515 signed observations. Mac Metal and Mac CPU each supplied 191, and Graviton2 supplied 133. The snapshots contain 131 tiebreaks, zero allocated attempts without an accepted result, and zero execution failures. The same initial workers and profiles voted for both models on 91 rows. Relay byte counters increased by 1,017,117 bytes in each direction across the six catalogs. The per-catalog timestamps, relay counters, snapshots, and signed observations are retained under `target/phase4-live-pilot.j34GGdXE`.

Two invocations of `hydra inference evaluation report` from the retained snapshots produced byte-identical `heldout-report-v600.json` with SHA-256 `2923c45ea372720d22826130c5aeb440b079492fb913419df773784cb0dc7551`. Keep the report private because it includes answer labels. AWS confirmed termination of the Graviton2 instance and deletion of its encrypted root volume and SSH group. The SSH reverse forwards and Mac relay and lookup listeners were closed.

## Phase 4 signed pilot · December 21, 2026

The signed generation 2 training catalog was staged from `6c8732a` with the recipe's wall limit changed to 600 seconds. The saved source archive and pinned Mac and Linux builds are under `target/phase4-live-pilot.j34GGdXE`. The strings in the bindings match recipe BLAKE3 `6c351c2c51abd6f87122ca29051d6278a8a4e412384c84c25111279c4bd6ae0c` and runner bundle SHA-256 `2589cea539f3458e179c294438cbaf71cba1c46d5e01b2c836ad79d1dd0119b6`. The recipe SHA-256 is `bd89fa51cab4ce4a34c67fcd4daa0a30a5bde2aaf1ee5d8b1bc531dc90caa1df`. The signed evaluation protocol verified with the saved build. The 4,200-second lease remains in effect.

Seed 42 committed after 139.069 s, 512 steps, and 126,089 tokens on EC2 L4 `i-050592cff8e38ace2` in `us-west-2d` (Ubuntu 24.04.5 x86-64, kernel `7.0.0-1021-aws`, driver `620.70.10`, CPython 3.12.16, PyTorch `2.7.1+cu128`). The signed result recorded 10.96 GiB peak RSS and 8.96 GiB peak CUDA reserved. A partial input stopped before training and resumed at byte 131,618 on the same attempt. After the relay and lookup tunnel was cut during training, the worker completed and kept its pending signed result. Reconnecting and restarting the worker replayed identical signed bytes and cleared the outbox without a second attempt. The Mac active and NUC standby verified recovery and exported byte-identical signed evidence. The NUC preserved the same evidence after promotion to epoch 2. The Mac replacement standby verified at epoch 3 before work resumed. Both coordinators ran Hydra 0.1.0 with the pinned build above, Rust 1.97.1, and Iroh 1.5.0, through Mac relay 1.7.0 and pkarr lookup 1.5.0 under relay-only policy.

Seed 43 committed after 132.873 s, 512 steps, and 126,089 tokens on a second EC2 L4, `i-07f702fe612a148e0` in `us-west-2b`, with the same OS, driver and software. The signed result recorded 10.96 GiB peak RSS and 9.07 GiB CUDA reserved. It used global attempt 2 and authority epoch 3. The NUC and Mac replacement both passed `hydra verify-recovery` and had identical revision 7 head bytes. The head held both accepted results and one attempt per seed. Both exports matched the signed worker receipts. Training packages were 3,159,863 bytes each and the active transferred them to its standby before acknowledgment. The weights SHA-256 values were `fd0e330e6348a70c477847ca7db148220514a241e9cc60573547918afddd55c1` for seed 42 and `24cb65e8b0070a0ae38dddc164431dd93eb11ff1a8ebd6970c696533ec327ccc` for seed 43.

The Mac merged both committed adapters in fp32 and converted them with llama.cpp `b13171` (`88405c1`, AppleClang 17.0.0) using identical Q4_K_M settings. Each conversion record binds the adapter component hashes through its merge record. Both pairs produced the same parent GGUF SHA-256 `62d605844436b53eb7df228050a809bf7cb776de30e3bc4b70fa0fa8d69bdae0`. The seed 42 model SHA-256 is `48b5b1e5124b3ffca938054ff56c83ede03f5d83889223e12b0fff71c8be94bc` and seed 43 is `24af515a17ef98ac2839541b27593f59af6512ae7956251412067603f766c8a7`. Both passed the 64-row development preflight. The four signed 32-row development catalogs use generations 3–6 and bind the recorded protocol and models.

AWS verified teardown of both L4 instances, encrypted root volumes, and SSH groups. The initial development run reached 17 terminal rows of the first 32, with 11 rows waiting for a third vote. The Celeron N4020 NUC took long enough on the first row to make it impractical as the sole tiebreak worker. The partial generation 3 snapshot was retained and the development catalogs were restaged at generations 7–10 with Mac Metal, Mac CPU, and the previously qualified Graviton2 ARM CPU profile. The Graviton2 worker (`i-0f8b71da1de84a4a4`, Ubuntu 24.04.5 arm64, kernel `7.0.0-1021-aws`) runs Hydra 0.1.0 from the pinned build and llama.cpp `b13171` with runner SHA-256 `6cd3f2c1bef7ff072dd56b9f7fc9059f109db5886ff6891ccce2fc8322bfb7d7`. The stage is `development-stage-graviton-v600` and its run BLAKE3 is `aa03ad65fd00f9cb9ab7ed3ea544c78c485ebd390fabc31a3e827f32f75847df`.

All four restarted catalogs reached 32 terminal rows and passed `hydra verify-recovery`. The Mac Metal worker contributed 122 signed votes, the Mac CPU worker 127, and the Graviton2 worker 82. Seed 42 scored 20/64 and seed 43 scored 24/64. Both had consensus on 41 rows, 23 unresolved rows, and zero terminal failures. The selector chose seed 43 and a second invocation produced the same selection bytes. `development-selection-graviton-v600.json` has SHA-256 `7584113708f1a6974d44d6fd9a87ed6ad3244461b75dd5c696dfb8053b8d3e2c`.

The locked seed 43 GGUF and its matched parent passed model-bound preflight on all 96 held-out prompts on the Mac. Paired token counts were identical and ranged from 83 to 211, with zero rejections at 512 context, 320 prompt, and 192 completion tokens. The preflight settings matched the signed protocol. `final-pair-preflight-v600.json` has SHA-256 `a1e9e4690502d8bd608ebb3783bd9a012ee5e2b62318a09f91c3a2f0d1fb73dc`. AWS verified the Graviton2 instance, root volume, and SSH group were removed, and the pilot relay and lookup listeners were stopped.

On the Mac, the frozen source passed 115 release tests with `cargo test --workspace --release --all-features --locked --offline -j 2 -- --test-threads=2`. The two process-loss tests require debug assertions and passed with `cargo test --features network --locked --offline --test replication_process_loss` against the same frozen source. The working-tree training regression, five Python preflight tests, default synthetic merge, and repeat of the committed seed 43 merge passed. The repeat produced the same merged files and adapter component hashes.

## Phase 4 pilot preparation · December 21, 2026

The owner chose a 600-second wall limit per training attempt. The pilot uses the qualified 512-step, 131,072-token, 10 GiB CUDA, and 64 MiB output bounds.

The M3 Max Mac resealed the dataset under a fresh pilot signing key. The prior qualification directory retained the signed manifest and artifacts. The new manifest body equals the qualification manifest body in every field, including all shard and label references. `hydra dataset reproduce` returned the new manifest byte for byte. Hydra signed and verified the v1 evaluation protocol before any training lease. A second signing invocation emitted identical bytes. The protocol is 1,428 bytes, with BLAKE3 `2fe2a6a2f2e8fedeafa90f19ae77031a1d30d8daafa2c0d46b604461a2da9fd5` and SHA-256 `9a9519045f1a2546693fbf8c114afd50ea69b2462a0e5ff06b6b3f81f0c8c0f8`. Evidence is under `target/phase4-live-pilot.j34GGdXE`. Keep the project key private.

The Mac active coordinator (macOS 26.5.2 arm64) and the EC2 worker used Hydra 0.1.0 at `6c8732a` with Rust 1.97.1 and Iroh 1.5.0. The Celeron N4020 NUC standby (Ubuntu 22.04.5 x86-64, kernel `5.8.18-glk`) used the retained December 17 Hydra 0.1.0 build with SHA-256 `22792d385cf287642a578c8d80dd2e4d63ceebe22a67e499364adde59c64bfec`. The `g6.2xlarge` L4 worker submitted one signed synthetic BLAKE3 result through allowlisted Iroh relay 1.7.0 and pkarr lookup 1.5.0 on the Mac. SSH reverse forwards carried the relay and lookup connections and Hydra required relay-only paths. Both coordinators passed `hydra verify-recovery`. CUDA preflight on the L4 passed in an unprivileged, loopback-only systemd sandbox with a 16 GiB cgroup memory cap, a 600-second runtime limit, read-only parent files, and process and file limits. The sandbox used CPython 3.12.16 and PyTorch `2.7.1+cu128`.

On that L4 host (`i-0acbd5abd50bfee63`, `us-west-2b`, Ubuntu 24.04.5 kernel `7.0.0-1021-aws`), a standalone seed 42 run under the same sandbox completed 512 steps and 126,089 tokens in 136.45 s, peaking at 10.96 GiB RSS and 8.96 GiB CUDA reserved. The NVIDIA driver was `620.70.10`. The Mac received both adapter files over SSH, matched their recorded digests, and loaded all 96 tensors against the pinned parent with smoke top token 34. Across the two earlier seed 42 qualification runs, the largest absolute weight difference was `2.07e-6` and the largest relative L2 difference was `4.64e-6`. This rehearsal used the qualification recipe bytes with the operator sandbox enforcing 600 seconds.

A second network rehearsal used the 3,158,328-byte adapter weights as input to a synthetic BLAKE3 task on the same three hosts and builds. The transfer stopped at byte 1,049,228. The operator stopped the active coordinator and promoted the NUC. The same worker resumed from byte 1,049,228 under attempt 2 and authority epoch 2. The promoted snapshot verified at revision 5 with one accepted result and no remaining lease.

On the Mac, `cargo test --workspace --all-features --locked --offline` passed 117 tests and `cargo test -p hydra --no-default-features --locked --offline` passed 35. `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, `cargo fmt --all --check`, `git diff --check`, and the five Python preflight tests passed. These checks used the qualification code before the recipe freeze.

AWS confirmed the rehearsal L4 instance terminated and its encrypted root volume and SSH security group were deleted. The Mac relay and lookup listeners and SSH tunnels were closed. The NUC rehearsal snapshots were removed after the promoted head was saved locally.

## Phase 4 L4 pilot runner qualification · December 21, 2026

The full 512-step `pilot.py` workload passed on two separate EC2 `g6.2xlarge` instances in `us-west-2b` (`i-021185b55936ef686`, then `i-0e340861380685acb`; the 8-vCPU G quota allows one at a time). Each host ran AMD EPYC 7R13 with an NVIDIA L4 (compute capability 8.9) and driver `620.70.10`. Each used Ubuntu 24.04 kernel `7.0.0-1021-aws` from AMI `ami-05120fb74a62b9654` (Deep Learning Base OSS Nvidia Driver GPU AMI 20261215). The software was CPython 3.12.16, PyTorch `2.7.1+cu128` with CUDA 12.8, Transformers 4.53.3, and PEFT 0.16.0. Inputs were the 16 sealed training shards, with BLAKE3 digests checked against `target/phase4-dataset-final.5xvCSlRE/manifest.json`. Preflight, training, and validation ran as an unprivileged user in a network namespace with only loopback. Each step had a timeout, `nproc` and `nofile` limits, and the runner's own allocator cap, file-size limit, and alarm.

| Host | Seed | Runner wall | Peak CUDA reserved | Peak RSS | Adapter weights SHA-256 |
| --- | ---: | ---: | ---: | ---: | --- |
| A | 42 | 140.7 s | 8.961 GiB | 10.95 GiB | `0f1554bb10e8179c85fd8c17347142390b727d33d59af5d8bf8a87f0b7b11620` |
| A | 43 | 144.1 s | 9.074 GiB | 10.95 GiB | `d03721afd660a9bafeafce9884a23e9f29d99f42c78c0db0684a7f786c781ea3` |
| B | 42 | 131.7 s | 8.961 GiB | 10.95 GiB | `e267f2061da82d966b15b38133d6c7ecb51fc6092af520c8f2492f18196e2730` |
| B | 43 | 136.1 s | 9.074 GiB | 10.95 GiB | `75eeeceb8de8e5010b6c3829a242a8a60d5ee2835734f2043a5a949da7276364` |

- **Counts.** Every run trained 512 steps over 126,089 tokens and wrote 96 adapter tensors. `nvidia-smi` peaked at 9,534 MiB used. The verifier checked task bytes, task SHA-256, adapter file digests, and counts.
- **Validation.** Host B validated its own exported adapters and host A's with `--validate-adapter`. All four loaded against the pinned parent and gave smoke top token 34, the same as training.
- **Cross-host numerics.** The same seed did not give byte-identical weights on the two hosts. Every tensor differed. Seed 42 had maximum absolute difference 2.68e-6, RMSE 7.37e-8 and relative L2 5.62e-6. Seed 43 had 2.79e-5, 7.62e-8 and 5.85e-6. The earlier two-step smoke was byte-identical across L4 hosts. The pilot rerun check must compare numerically, not by digest.
- **Runner fix.** The first host-A attempt failed before training. `pilot.py` passed an unindexed `cuda` device to `torch.cuda.set_per_process_memory_fraction`, which PyTorch 2.7.1 rejects. The runner now passes the current device index. This changes the embedded runner digest to `9ebe6a6b…`. No training catalog had been published. The workspace tests passed again: 117 all-feature and 35 no-default-feature.
- **Validation input.** `--validate-adapter` accepts only the exported two-file form. Raw training output also contains PEFT's `README.md` and is refused. The first host-A run hit this, so host B validated both hosts' adapters.
- **Proposed bounds.** These are not yet frozen in `pilot-recipe.json`. Keep 512 steps, 131,072 tokens, and the 10 GiB CUDA cap, which leaves 0.93 GiB above the measured peak. Keep 64 MiB output. Set the operator memory limit to at least 14 GiB RSS. The 3,600 s wall limit is 25 times the measured runtime. Shortening it would change the recipe digest, so it needs an owner decision.
- **Teardown.** The run script's wait loop gave up while instances were still `shutting-down`, and the first attempt for host B hit `VcpuLimitExceeded` for that reason. Teardown was finished by hand. AWS confirmed all three instances terminated and their root volumes and SSH security groups deleted. A final query found no remaining instances, volumes, or groups from these runs. Evidence is under `target/phase4-l4-qual-a.OHwON1` (failed attempt), `target/phase4-l4-qual-a2.xIovqh`, and `target/phase4-l4-qual-b2.SWkHph`.

## Phase 4 evaluation protocol and development selection · December 20, 2026

Hydra can sign the fixed v1 evaluation protocol before training and score both seeds on the 64 development rows. The protocol binds the sealed dataset. It records the selection rule, rendering, token limits, generation settings, scoring rules, and reporting criteria. `stage` checks every preflight setting against the protocol. The report takes its bootstrap and claim criteria from the protocol. [Development selection runbook](phase-4.md#score-development-rows-and-select-the-candidate)

- **Development selection.** `hydra dataset export-development` exports the 64 development prompts without targets. `preflight.py --split development` checks both seed GGUFs. `develop stage` signs four 32-row catalogs. `develop select` verifies the signed votes and prints a canonical selection record. The record scores all 64 rows per seed. Ties go to the lower seed. Missing evidence produces no record.
- **Locked test comparison.** The test `stage` and `report` require the development stage, its four coordinators, and its dataset cache. Each re-runs selection and requires the stored record byte for byte. The candidate must be the selected GGUF. Test generations must follow the development generations. The test run binding is version 3, and the report schema is version 3.
- **Limits.** The selection record is unsigned. A holder of the project key who also rewrites the development evidence can still produce a consistent set. Nothing yet binds each seed GGUF to its committed adapter and conversion record. Transfer bytes, retry history, and the 12-row single-host reference remain pending in the report.

The M3 Max Mac (macOS 26.5.2 arm64) ran Hydra 0.1.0 from `8396d3c` plus this work with Rust 1.97.1. `cargo test --workspace --all-features --locked --offline` passed 117 tests. `cargo test -p hydra --no-default-features --locked --offline` passed 35. `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, `git diff --check`, Python compilation, and five preflight tests passed. The synthetic development fixture makes the `hydra` unit suite take about four minutes in a debug build. No network or GPU trial ran.

## Phase 4 training and model-bound evaluation · December 17, 2026

Hydra can stage the two-seed LoRA catalog from a sealed dataset, gate claims on an enrolled L4 runner, and accept and recover a signed adapter package. Each seed has a designated worker key and a durable two-attempt history. The coordinator checks the package's component digests, approved PEFT configuration, 96 Safetensors tensor keys and shapes, offsets, and finite weights before committing the result. The evaluator can stage and initialize six signed 32-row catalogs and reconstruct paired scores and bootstrap bounds from completed snapshots. [Training and evaluation runbook](phase-4.md#stage-and-run-the-training-catalog)

- **Training fit.** The pinned tokenizer gave 143–544 tokens per complete training example and 126,089 tokens across all 512. The provisional recipe keeps the full examples with a 576-token sequence limit and a 131,072-token budget. On the M3 Max Mac (macOS 26.5.2 arm64), one 544-token step with CPython 3.12.16 and PyTorch 2.7.1 took 3.73 s for forward, backward, and optimizer work. Load through adapter save, reload, and finite-logit smoke took 6.19 s, with 10.43 GB peak RSS. Independent load validation also checked all 96 tensors of the retained CUDA smoke adapter against the pinned parent.
- **Private preflight.** On the M3 Max Mac, `hydra dataset export-evaluation` reproduced the verified question export byte for byte. llama.cpp `b13171` (`88405c1`, AppleClang 17.0.0) reproduced the preflight against the retained Mac parent and merged compatibility GGUFs. Both models returned identical counts of 83–211 tokens for all 96 frozen prompts, with zero rejections at 512 context, 320 prompt, and 192 completion tokens. Local evidence is under `target/phase4-integration`. Preflight must be repeated on the final selected candidate and matched parent.
- **Model-bound execution.** Two local worker keys per GGUF ran a 303-token synthetic prompt through `hydra work` on the Mac with llama.cpp `b13171`, two CPU threads and zero GPU layers. All four completions stopped at EOS and yielded consensus `4`. Both coordinator snapshots passed `hydra verify-recovery`. These trials used the retained compatibility models and local artifacts.
- **Synthetic report and training tests.** The test rebuilt a byte-identical report from a signed toy dataset, six catalogs, and 384 signed replica submissions. Swapped coordinators and tampered preflight artifacts were rejected. The training regression checked capability gating, live lease replay, expiry, stale-result refusal, adapter validation, exact submission replay, and attempt caps after reload. It simulated lease clearing on promotion. A live replicated training run remains pending.
- **GSM1k pilot scope.** The owner approved use of Scale AI’s public Hugging Face release on workers under the owner's control. Evaluation staging accepts this internal run without a grant file. The signed run retains any optional grant record supplied at staging. [Scale AI dataset card](https://huggingface.co/datasets/ScaleAI/gsm1k) · [GSM1k paper](https://papers.nips.cc/paper_files/paper/2024/file/53384f2090c6a5cac952c598fd67992f-Paper-Datasets_and_Benchmarks_Track.pdf#page=4)

On the same Mac, `cargo test --features network --locked --offline inference::evaluation::` passed five tests after the grant-file change. The tests staged all six synthetic catalogs and rebuilt the paired report without a grant file. Formatting, all-feature Clippy, and the stage command's help check passed.

The M3 Max Mac ran Hydra 0.1.0 from `dbf5dd4` plus this work, with Rust 1.97.1 and Iroh 1.5.0. `cargo test --workspace --all-features --locked --offline` passed 105 tests, including Iroh loopback. `cargo test -p hydra --no-default-features --locked --offline` passed 26. `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, `cargo zigbuild --release --features network --target x86_64-unknown-linux-musl --locked --offline`, `git diff --check`, local Markdown links, Python compilation, and three preflight tests passed.

## Phase 4 dataset preparation · December 16, 2026

`hydra dataset stage`, `seal`, and `reproduce` implement the bounded offline intake and signed dataset build. The selected rows match the frozen 512 training, 64 development, 96 evaluation, and 12 reference row lists. The v1 recipe binds the parent tokenizer and emits ordered ChatML shards. Evaluation artifacts and labels stay in a private cache. [Dataset runbook](phase-4.md#build-and-reproduce-the-dataset)

- **Distributed retry.** The M3 Max Mac (macOS 26.5.2 arm64) and Celeron N4020 NUC (Ubuntu 22.04.5 x86-64, kernel `5.8.18-glk`) completed 18 GSM8K tasks with Hydra 0.1.0 built from `c49852b` plus the dataset changes, Rust 1.97.1, and Iroh 1.5.0. A private Mac-hosted Iroh relay 1.7.0 and lookup 1.5.0 served both hosts over relay-only transport, with TLS over SSH forwarding for the NUC. The transfer test hook interrupted task 0 at 2,341 of 20,489 input bytes. Attempt 1 expired without a committed result. Attempt 2 resumed at byte 2,341 and committed the verified shard. All 18 tasks ended with one accepted result each and no live leases. The relay recorded 2,041,840 payload bytes in each direction.
- **Independent build.** Both hosts ran CPython 3.14.3, PyArrow 23.0.1, and BLAKE3 1.0.8 with hash-locked wheels. The NUC independently fetched the pinned sources and reproduced the intake plan, signed manifest, and all 43 artifact SHA-256 values covering 21 raw shards, 21 prepared shards, and one evaluation label file. The final manifest SHA-256 is `d8926bfc906b1de7b7f5c2f9b96b198b1d59dd8f168360f3ac336d533dc2f502`. The intake plan SHA-256 is `3237675faeb14565744dba4467a2af22ad682f004717fc72722cc6350e06eb65`. Linux enforced the 4 GiB hard address-space limit. macOS used a 1 GiB RSS threshold sampled every 50 ms because its `RLIMIT_AS` call returned `EINVAL`. The sample can miss short peaks.
- **Verification.** The run passed `verify-recovery` and rejected an incomplete seal and a tampered manifest. Evaluation inputs and outputs contained no labels. Local evidence is in `target/phase4-dataset-final.5xvCSlRE`.

On the Mac, `cargo test --workspace --all-features --locked --offline` passed 94 tests and `cargo test -p hydra --no-default-features --locked --offline` passed 19. `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, `git diff --check`, and local Markdown link checks passed. The Python intake suite passed nine tests on each host. The trial services stopped and the NUC scratch directory was removed after verification.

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

The dataset's paper names MIT for the full release. The later [dataset preparation check](#phase-4-dataset-preparation--december-16-2026) reproduced the selection and verified the distributed retry.

The M3 Max Mac passed `cargo fmt --all --check`, `cargo test --workspace --all-features --locked --offline`, `cargo test -p hydra --no-default-features --locked --offline`, and `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings` with Rust 1.97.1, Hydra 0.1.0, and Iroh 1.5.0. `git diff --check` and local documentation link checks passed.

## Next work

1. **Reproduce the pilot evidence independently.** Reproduce the dataset, rerun one training seed within the frozen budget, verify the artifact lineage, and regenerate the v4 report from the retained snapshots and supplemental evidence before owner review of the candidate manifest. Include the consensus and measurement gaps in that review. [Implementation order](phase-4.md#implementation-order-and-exit-checks)
2. Before any binary, container, or crates.io release, generate per-binary license texts and notices. [Distribution and notices](distribution.md)

## Phase 3 sign-off · December 14, 2026

The owner signed off at `759e8e4` on coordinator process recovery with relay and lookup available. Phase 3 added synchronous standby replication, signed promotion that fences the former active, and elastic replica reassignment. The Mac–NUC pilots preserved acknowledged results, resumed work, and restored matching coordinator state on independent storage. Host power loss and WAN partition recovery remain untested. [Phase 3 history and verification](handoff-history.md#phase-3-owner-review--december-14-2026) · [Recovery runbook](phase-3.md)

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
