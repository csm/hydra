# Hydra handoff

Updated January 1, 2027.

## Next stages

1. **Generate per-binary license texts and notices before any release.** Do this before any binary, container, or crates.io release. [Distribution and notices](distribution.md)
2. **Phase 5: collaborative training.** Run a small-model local-SGD/DiLoCo experiment and measure convergence, bandwidth, and useful throughput against a conventional baseline. [Roadmap](../DESIGN.md#development-roadmap)
3. **Phase 6: open network.** Harden workers, add federated discovery and project governance, so independent operators can host projects and contribute under documented trust and resource policies. [Roadmap](../DESIGN.md#development-roadmap)
4. **Phase 7: research.** Elastic model parallelism, sharded inference, and modular models, with measurable benefits under realistic network and churn conditions. [Roadmap](../DESIGN.md#development-roadmap)

## Phase 4 pilot rerun · January 1, 2027

The December pilot evidence was under `target/` and a storage cleanup deleted it. A search of the Mac and the NUC found no copy. The December report and lineage cannot be regenerated, so this round ran a new pilot from the same pins with a new project key. [AGENTS.md](../AGENTS.md) now forbids evidence in `target/`.

**Result.** Seed 43 scored 22/96 on the held-out rows and the unchanged parent scored 4/96. The paired 95% bootstrap interval for the difference is +10.4 to +27.1 percentage points over all assigned rows. Consensus covered 66 parent rows, 41 candidate rows, and 30 paired rows. The signed protocol requires 90 paired rows, so the run does not report a measured improvement. December had 27/96, 4/96, and 29 paired rows.

**Dataset.** The Mac rebuilt the dataset from the pinned sources. The NUC (Ubuntu 22.04.5 x86-64, kernel `5.8.18-glk`, clean `e31a2d7` build) reproduced the manifest and all 43 artifacts byte for byte.

**Training.** Each seed used 512 steps and 126,089 tokens, on a separate EC2 `g6.2xlarge` in `us-west-2b` (L4, Ubuntu 24.04, kernel `7.0.0-1021-aws`, driver `620.70.10`, PyTorch `2.7.1+cu128`). Seed 42 took 130.9 s on `i-0914e634de8288e5a`. Seed 43 took 137.5 s on `i-01f11ff49c63d7f34`. The Mac active and NUC standby exported byte-identical evidence for both.

**Training reproduction.** A second coordinator reran seed 42 on `i-01f11ff49c63d7f34` in 142.3 s within the same budget, from the same signed input digest. All 96 tensors differ, with relative L2 3.6e-6 and maximum absolute difference 1.1e-6. Training repeats to rounding error, and not byte for byte. The rerun adapter passed `--validate-adapter` on CUDA. It was not converted or scored.

**Evaluation.** Workers were Mac Metal, Mac CPU (M3 Max, macOS 26.5.2, arm64), and Graviton2 `c6g.large` `i-097e6fb0946f76e90` (Ubuntu 24.04.5), all with llama.cpp `b13171`. Development scores were 24/64 for seed 42 and 25/64 for seed 43, so the rule selected seed 43 by one row. The six held-out catalogs took 2,680.7 s, with 516 attempts, 516 accepted results, 132 tiebreaks, and no execution failures. The relay counted 4,570,095 bytes in each direction. On the 12-row Metal reference, the parent scored 3 and seed 43 scored 4.

**Network.** All hosts ran Hydra 0.1.0 from one frozen build of this working tree (`build/source.tar.gz`, SHA-256 `a96072eda1ef6493821d85ae36335aef498d83d9eeb405dcfe7457288f3e013e`) with Iroh 1.5.0. The relay (1.7.0) and pkarr lookup (1.5.0) ran on Mac loopback with an endpoint allowlist. The NUC and EC2 hosts reached them through SSH reverse forwards. The policy was relay-only on every host.

**Report.** The v4 report has SHA-256 `5ad771f044699c506be79a9c533e08df0951fd5215e3f7a3aba718a7187ea6d4` and the unsigned manifest has `82f158d8e9da41f041ca39b09d3d96ffb8f161b87844bbb5d629136beb6aa9c0`. The Mac built the report three times with the same bytes. The NUC verified the sealed copy and then rebuilt the selection, lineage, report, and manifest with the frozen x86-64 build. All four matched the Mac byte for byte. To repeat this, run `regenerate.sh HYDRA_BINARY NEW_OUTPUT_DIR` in the pilot directory.

**Sign-off.** The project owner signed the candidate manifest on January 1, 2027. This completes the Phase 4 exit. `candidate verify` passed with the evidence options, which rebuild the manifest and require equality. The signed file has SHA-256 `82ca6cfdbe6a6480ce0c787dbf9e304066b3dbfb0e505e26fe0f1bca1e757e5a`. Publication of the model is a separate decision and is not made.

**New tools.** `hydra inference evaluation candidate build|sign|verify`, `hydra training compare`, `scripts/evidence`, `scripts/phase4-l4/`, `scripts/phase4-eval/run-catalogs`, and `scripts/ec2-test --profile l4` with a self-termination deadline, verified collection, and verified teardown.

**Checks on the Mac.** `cargo test --workspace --all-features --locked --offline` and `cargo test -p hydra --no-default-features --locked --offline` passed, as did `cargo fmt`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, and the Python tests for `ec2-test` (26), `hydra-services` (131), `evidence` (15), and `phase4-eval` (17). AWS lists no remaining volumes, stacks, or per-run security groups.

### Gaps and deviations

- The owner acknowledged the four gaps in the manifest: `improvement_criterion_unmet`, `paired_consensus_below_minimum`, `unavailable_metric:retry_history`, and `unavailable_metric:transfer_bytes_by_profile`.
- The same operator ran the pilot and the reproduction checks. They used separate hosts, and not a second person.
- Worker keys were generated on the Mac and installed over SSH, because the catalog needs both keys before the second GPU host can exist.
- The worker state file of the seed 42 host was not collected. Both coordinators hold its signed result.
- The `llama-server` builds embed a prebuilt web UI that the build downloads from Hugging Face. The source pin does not cover it. The signed profiles pin the exact binaries.
- This round did not repeat the December tests of network loss, lease replay, and standby promotion.

### Retained evidence

| Directory | Contents | Second copy | Needed by | Safe to delete |
| --- | --- | --- | --- | --- |
| `~/hydra-evidence/phase4-pilot-20270101/` (17 GB) | Sealed pilot: builds, dataset, training, models, evaluation, report, unsigned manifest, `regenerate.sh`. Inventory SHA-256 `5d936a16adbe75fac40e2db3e13cf5196526600dbdb92751b48b93f006f6069b`. Private: it has answer labels | NUC, same path, verified against the same inventory. Repeated model files are hard links there | Model publication, and later comparisons with this candidate | No |
| `~/hydra-evidence/candidate-signed-20270101.json` | Signed candidate manifest. It has no prompts or labels | NUC, same path | Model publication | No |
| `~/hydra-evidence/phase4-rebuild-20270101/` (9.5 MB) | Dataset sources and coordinator, and `project.key`, the pilot signing key | Dataset: NUC `phase4-dataset-nuc-20270101`. **Key: no recorded copy** | Any new signature for this project | No |
| `~/hydra-evidence/phase4-pilot-20270101-keys/` | Worker, coordinator, and TLS keys of the finished run | None | Nothing | Yes |
| `~/hydra-evidence/phase4-graviton-runner/` | Graviton `llama-server` build | In the pilot directory | Nothing | Yes |
| `~/hydra-evidence/phase4-l4-scripts/` | Logs of the sandbox tests without a GPU | None | Nothing | Yes |
| NUC `~/hydra-evidence/phase4-pilot-20270101-regenerated/` | Records that the NUC rebuilt | Identical to the pilot directory | Nothing | Yes |
| NUC `~/hydra-evidence/phase4-dataset-nuc-20270101/` | Independent dataset reproduction | Same artifacts in the pilot directory | Nothing | Yes |
| NUC `~/hydra-evidence/phase4-pilot-standby-20270101/` | Stopped standby and its adapter exports | Same results in the pilot directory | Nothing | Yes |
