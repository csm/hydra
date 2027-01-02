# Distribution and notices

Decided December 12, 2026, at the end of Phase 0.

## Decisions

- **License.** The repository is licensed under MIT OR Apache-2.0. This covers the code, the protocol specification, and the documentation. Every manifest declares `license = "MIT OR Apache-2.0"`. Iroh and most of the dependency graph use the same expression.
- **Distribution format.** Phase 1 ships as source from tagged Git commits. Participants build with `cargo build --locked` and the checked-in lockfiles. The workspace crates set `publish = false`, so Cargo refuses to publish them to crates.io.
- **Contributions.** Inbound contributions use the same license as outbound releases, under section 5 of the Apache-2.0 license. No CLA or DCO is required at this stage.

## Notices obligations

A source distribution does not redistribute third-party code, because Cargo downloads each dependency with its own license files. Hydra therefore needs no third-party notices bundle while it ships source only.

A binary does redistribute third-party code. `scripts/cross-build build` writes two files beside each Linux binary:

- `<binary>.THIRD-PARTY-NOTICES.txt` has the license and notice texts. Ship this file with the binary.
- `<binary>.licenses.json` is the inventory, with the license, source, and text hashes of each component.

`scripts/notices` generates the Cargo part from the lockfile, target, and features of each binary. `scripts/notices_runtime.py` adds the code that Cargo does not list. [Cross-build](cross-build.md#third-party-notices) describes that code.

### Policy

[`infra/notices/policy.json`](../infra/notices/policy.json) holds the policy. Generation fails in these cases:

- No allowed license satisfies the license expression of a package. The allowlist has permissive licenses only, so MPL-2.0 fails.
- The collected texts do not match an allowed license choice.
- A file name looks like legal text, but the script did not collect the file. If the file is not legal text, add it to `ignored_files` with a reason.
- A package with a supplement changes version.

A supplement is a license text from the upstream repository, at the commit that the crate records. Use one only when the crate does not ship a sufficient text. Record the URL, commit, and SHA-256 value. Never write a copyright line that upstream does not state.

Run the policy check without a build:

```sh
scripts/notices check --binary hydra --manifest-dir . --target x86_64-unknown-linux-musl --features network
```

### Open points before a release

The tools check texts and hashes. They do not give a legal opinion. The project owner decides these points:

- **Six crates without a license file.** `enum-assoc`, `reloadable-core`, `reloadable-state`, `rustls-cert-file-reader`, `rustls-cert-read`, and `rustls-cert-reloadable-resolver` declare MIT, or MIT OR Apache-2.0, but publish no license text in the crate or upstream. The notices use the SPDX MIT text with its blank copyright line. Accept this, or ask the upstream authors to add a license file.
- **Other binaries.** The notices cover the three Linux binaries only. A macOS binary, a container image, or a `llama-server` build needs its own review. A container image also redistributes its base image.
- **Notices in source headers.** The scripts read license files. For Cargo packages, they do not search source files for copyright comments.

## Revisit triggers

Review this decision again in any of these cases:

- Hydra plans prebuilt binaries, container images, or a crates.io release. Publishing to crates.io needs versioned dependencies in place of path-only ones, and probably a different crate name.
- A dependency adds a copyleft license or a license outside the permissive list above.
- The protocol specification moves into a separate document that other implementations must follow.
