# Hydra handoff

Updated January 1, 2027.

## Next stages

1. **Phase 5: collaborative training.** Run a small-model local-SGD/DiLoCo experiment and measure convergence, bandwidth, and useful throughput against a conventional baseline. [Roadmap](../DESIGN.md#development-roadmap)
2. **Phase 6: open network.** Harden workers, add federated discovery and project governance, so independent operators can host projects and contribute under documented trust and resource policies. [Roadmap](../DESIGN.md#development-roadmap)
3. **Phase 7: research.** Elastic model parallelism, sharded inference, and modular models, with measurable benefits under realistic network and churn conditions. [Roadmap](../DESIGN.md#development-roadmap)

Before a binary release, the project owner must decide the open points in [Distribution and notices](distribution.md#open-points-before-a-release).

## Per-binary license notices · January 1, 2027

`scripts/cross-build build` now writes a third-party notices file and a license inventory beside each binary. The build fails if it cannot account for a package, a license, or a toolchain version. This round made no release.

**Coverage.** The binaries are `hydra` (network feature), `iroh-relay` 1.7.0, and `iroh-dns-server` 1.5.0, for static x86-64 and arm64 Linux.

| Arch | `hydra` | `iroh-relay` | `iroh-dns-server` | Runtime components |
| --- | --- | --- | --- | --- |
| `~/hydra-evidence/git-before-3mf-removal-20270101/` (private) | Git bundle of `main` before the history rewrite, and `commit-map.txt` with the old and new commit IDs. It has the removed 3D-print file, so do not publish it | None | Checks of Phase 4 evidence that names commit `e31a2d7` | No |
| amd64 | 263 packages | 281 | 284 | 13 |
| arm64 | 262 packages | 280 | 282 | 14 |

The package counts include build dependencies, and the four Hydra crates in `hydra`. The build compares each list with the packages that Cargo reports it compiled.

**Licenses.** No package needs a license outside the permissive allowlist. 19 supplements cover crate versions that ship without a license file or without a text that matches their license. Each text was compared with its pinned upstream commit.

**Runtime code.** Link maps of all six binaries show code that Cargo does not list: the Rust standard library and its crates, compiler-builtins, musl 1.2.4, LLVM libunwind, and, on arm64, LLVM compiler-rt. musl and libunwind come from zig 0.11.0, and not from the Rust toolchain.

**New tools.** `scripts/notices`, `scripts/notices_runtime.py`, `infra/notices/`, and `infra/notices-runtime/`. [Cross-build](cross-build.md#third-party-notices)

**Checks.** All ran on the maintainer Mac (macOS 26.5.2, arm64) with rustc 1.97.1, cargo-zigbuild 0.24.1, and zig 0.11.0.

- `python3 scripts/notices-test.py` (12 tests) and `python3 scripts/cross-build-test.py` (26 tests) passed.
- `./scripts/cross-build build --arch all` ran twice offline. All 12 notices and inventory files were byte-identical.
- `./scripts/cross-build check` passed for arm64, and for amd64 under emulation, in `python:3.13-slim` containers with no network.
- A separate audit with its own scripts found no missing package, missing text, or hash mismatch in the six outputs. It compared 15 sampled crates with their registry sources, and all 35 texts matched.

### Gaps and deviations

- `enum-assoc` publishes no license file, so its notice uses the SPDX MIT text with its blank copyright line. It is a build-time macro and is not linked. Five crates from `rustls-cert-utils` in `iroh-relay` use the license that upstream added after their release.
- The link-map analysis is manual. A dependency change can add an object from zig `libcompiler_rt.a`, and the build would not detect it.
- `push` with notices was tested with mocks only, and not against an EC2 host.
- Builds used a warm Cargo cache. `build --online` was not run.
- No Rust code changed, so this round did not run the Cargo workspace tests.

### Retained evidence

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
