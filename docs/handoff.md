# Hydra handoff

Updated January 1, 2027.

## Next stages

1. **Phase 5: collaborative training.** Pin the TinyStories files and the ~10M-parameter model, prove one local DiLoCo round, then add the versioned round protocol on loopback. Spend no GPU budget until that loopback protocol works. The exit criterion is to measure convergence, bandwidth, and useful throughput against a conventional baseline. [Phase 5 plan](phase-5.md) · [Roadmap](../DESIGN.md#development-roadmap)
2. **Phase 6: open network.** Harden workers, add federated discovery and project governance, so independent operators can host projects and contribute under documented trust and resource policies. [Roadmap](../DESIGN.md#development-roadmap)
3. **Phase 7: research.** Elastic model parallelism, sharded inference, and modular models, with measurable benefits under realistic network and churn conditions. [Roadmap](../DESIGN.md#development-roadmap)

Before a binary release, the project owner must decide the open points in [Distribution and notices](distribution.md#open-points-before-a-release).

## Phase 5 plan · January 1, 2027

This round opened Phase 5. It wrote the [Phase 5 plan](phase-5.md) and linked it from [DESIGN.md](../DESIGN.md#development-roadmap). The project owner then confirmed the first-experiment choices. No training, corpus download, or network experiment ran. No protocol or runner code changed.

**Confirmed experiment.** Train a randomly initialized model of about 10 million parameters from scratch with DiLoCo. Do not average the Phase 4 LoRA adapters. Those adapters start from different seeds, so they do not share an initialization. Full-parameter SmolLM2-1.7B is out of scope for this first run: the parent Safetensors file is 3,422,777,952 bytes, the Phase 4 training output cap is 8,421,380 bytes, and the default coordinator output limit is 128 MiB. The corpus is TinyStories at Hugging Face revision `f54c09fd23315a6f9c86f9dc80f725de7d8f9c64` under CDLA-Sharing-1.0. SHA-256 pins for `TinyStories-train.txt` and `TinyStories-valid.txt` are not yet recorded.

**Round rule.** The coordinator owns the global weights, outer momentum, round number, and membership. Each round is a new catalog generation. Workers submit a local checkpoint; the coordinator computes the pseudo-gradient. The first pilot resets inner AdamW state each round, waits for every enrolled worker, and rejects a stale base. Checkpoints stream through the artifact cache. They do not travel in the 16 MiB replication RPC.

**Hosts and spend.** Prove the protocol on two loopback processes first. Spend no GPU budget until that loopback protocol works. The Oregon G/VT quota currently fits one `g6.2xlarge` at a time, and `scripts/ec2-test` refuses a second running g6. The measured pilot then uses two simultaneous L4 hosts after a quota increase.

**Exit.** Phase 5 has a measurement-only exit. Report convergence, bandwidth, and useful throughput even if DiLoCo is worse than the baseline.

**Checks.** All ran on the maintainer Mac (macOS 26.5.2, arm64). `git diff --check` passed. Local Markdown links in `docs/phase-5.md`, `docs/handoff.md`, and `DESIGN.md` resolved. No Rust code changed, so this round did not run the Cargo workspace tests.

### Gaps and deviations

- TinyStories file hashes, the exact ~10M architecture pin, and a compatibility smoke are still missing.
- Simultaneous two-L4 training is not available under the current quota. The measured pilot needs a quota increase, and no GPU spend is authorized until the loopback protocol works.
- The L4 host lifetime and spend cap for the measured pilot are unset.

### Retained evidence

This round created no new evidence directory.

| Directory | Contents | Second copy | Needed by | Safe to delete |
| --- | --- | --- | --- | --- |
| `~/hydra-evidence/notices-linkmaps-20270101/` (14 MB) | Link maps of the six binaries, with `SHA256SUMS` | None | The next toolchain review can compare against it. It can be made again | Yes, after that review |
| `~/hydra-evidence/phase4-pilot-20270101/` (17 GB) | Sealed pilot: builds, dataset, training, models, evaluation, report, unsigned manifest, `regenerate.sh`. Inventory SHA-256 `5d936a16adbe75fac40e2db3e13cf5196526600dbdb92751b48b93f006f6069b`. Private: it has answer labels | NUC, same path, verified against the same inventory. Repeated model files are hard links there | Model publication, and later comparisons with this candidate | No |
| `~/hydra-evidence/candidate-signed-20270101.json` | Signed candidate manifest. It has no prompts or labels | NUC, same path | Model publication | No |
| `~/hydra-evidence/phase4-rebuild-20270101/` (9.5 MB) | Dataset sources and coordinator, and `project.key`, the pilot signing key | Dataset: NUC `phase4-dataset-nuc-20270101`. Key: in the project owner's password manager, as the owner reported on January 1, 2027 | Any new signature for this project | No |
| `~/hydra-evidence/phase4-pilot-20270101-keys/` | Worker, coordinator, and TLS keys of the finished run | None | Nothing | Yes |
| `~/hydra-evidence/phase4-graviton-runner/` | Graviton `llama-server` build | In the pilot directory | Nothing | Yes |
| `~/hydra-evidence/phase4-l4-scripts/` | Logs of the sandbox tests without a GPU | None | Nothing | Yes |
| NUC `~/hydra-evidence/phase4-pilot-20270101-regenerated/` | Records that the NUC rebuilt | Identical to the pilot directory | Nothing | Yes |
| NUC `~/hydra-evidence/phase4-dataset-nuc-20270101/` | Independent dataset reproduction | Same artifacts in the pilot directory | Nothing | Yes |
| NUC `~/hydra-evidence/phase4-pilot-standby-20270101/` | Stopped standby and its adapter exports | Same results in the pilot directory | Nothing | Yes |
