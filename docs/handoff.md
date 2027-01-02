# Hydra handoff

Updated December 27, 2026.

## Next stages

1. **Reproduce the pilot evidence independently and complete the Phase 4 exit.** Reproduce the dataset, rerun one training seed within the frozen budget, verify the artifact lineage, and regenerate the v4 report from the retained snapshots and supplemental evidence before owner review of the candidate manifest. Include the consensus and measurement gaps in that review. [Implementation order](phase-4.md#implementation-order-and-exit-checks)
2. **Generate per-binary license texts and notices before any release.** Do this before any binary, container, or crates.io release. [Distribution and notices](distribution.md)
3. **Phase 5: collaborative training.** Run a small-model local-SGD/DiLoCo experiment and measure convergence, bandwidth, and useful throughput against a conventional baseline. [Roadmap](../DESIGN.md#development-roadmap)
4. **Phase 6: open network.** Harden workers, add federated discovery and project governance, so independent operators can host projects and contribute under documented trust and resource policies. [Roadmap](../DESIGN.md#development-roadmap)
5. **Phase 7: research.** Elastic model parallelism, sharded inference, and modular models, with measurable benefits under realistic network and churn conditions. [Roadmap](../DESIGN.md#development-roadmap)

## Phase 4 report evidence · December 27, 2026

New development stages sign a v2 run binding that covers both committed adapters, the merge and conversion records, the two GGUFs, and the matched parent. Training export and offline recovery recognize the exact frozen pilot bundle digest from December 21. Training initialization, claims, execution, submissions, and replication still require the current bundle. The original v1 development catalogs support a retrospective lineage check through `hydra inference evaluation develop verify-lineage`. [Development run guide](phase-4.md#score-development-rows-and-select-the-candidate)

The v4 report reads the verified snapshots for attempt counts, tiebreaks, and accepted execution failures. It accepts pinned relay samples and the single-host observations as supplemental evidence. The v600 relay samples cover all six catalog windows, with 1,017,117 bytes counted in each direction. The snapshots record 515 allocations, 515 accepted results, 131 tiebreaks, and zero accepted execution failures. Per-profile transfer bytes and same-attempt replay and reconnect counts remain unavailable from the retained data. [Report run guide](phase-4.md#stage-serve-and-reconstruct-the-evaluation)

The single-host reference ran both GGUFs on the sealed 12-row subset on the M3 Max Mac (macOS 26.5.2 arm64) with Hydra 0.1.0, Rust 1.97.1, and llama.cpp `b13171` (`88405c1`). It used the qualified Metal profile with two threads and a 99-layer offload setting. The parent scored 3/12 with 11 valid completions and 11.887 s of executor time. Seed 43 scored 4/12 with 10 valid completions and 11.642 s of executor time.

Two v4 reconstructions produced byte-identical reports with SHA-256 `4124b66d1de372c72ca3994cd6b89496aaeb3c9bba6ad7015f02622d72a3e176`. The distributed scores and bootstrap interval match the frozen report. The pilot still has 29 paired consensus rows against the required 90. The retrospective lineage verified both seed GGUFs and matched the held-out parent and selected candidate pins. The record SHA-256 is `5c2735057a4954f5ebe251225656eb8f08f951e52257111cace6605a94782f2e`. The report, reference observations, transfer samples, lineage record, and reconstruction commands are private under `target/phase4-report-evidence.v9p0hi5k`. This run used the retained network snapshots and ran the reference locally.

The local v2 staging smoke produced four signed catalogs in scratch generations 17–20. Their signed lineage matches the retrospective record. The first catalog initialized and passed `hydra verify-recovery` on the same Mac with Hydra 0.1.0 and Iroh 1.5.0. The smoke catalogs were never served. The frozen training snapshot passed recovery verification, and a fresh seed 42 export reproduced the original receipt and both adapter files byte for byte.

On the same Mac, `cargo --config 'profile.release.package.hydra.debug=1' test --workspace --release --all-features --locked --offline -j 2 -- --test-threads=8` passed 120 tests. `cargo --config 'profile.test.package.hydra.debug=1' test --features network --locked --offline --test replication_process_loss` passed both debug-only recovery tests. The focused evidence checks also passed with `--no-default-features`. Formatting, `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings`, the five Python preflight tests, Markdown links, and `git diff --check` passed.
