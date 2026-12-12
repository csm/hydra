# Distribution and notices

Decided December 12, 2026, at the end of Phase 0.

## Decisions

- **License.** The repository is licensed under MIT OR Apache-2.0. This covers the code, the protocol specification, and the documentation. Every manifest declares `license = "MIT OR Apache-2.0"`. Iroh and most of the dependency graph use the same expression.
- **Distribution format.** Phase 1 ships as source from tagged Git commits. Participants build with `cargo build --locked` and the checked-in lockfiles. The workspace crates set `publish = false`, so Cargo refuses to publish them to crates.io.
- **Contributions.** Inbound contributions use the same license as outbound releases, under section 5 of the Apache-2.0 license. No CLA or DCO is required at this stage.

## Notices obligations

A source distribution does not redistribute third-party code, because Cargo downloads each dependency with its own license files. Hydra therefore needs no third-party notices bundle while it ships source only.

Prepare notices before the first binary or container release. For each shipped binary:

1. Generate the dependency inventory from that binary's lockfile, target, and features. Use `cargo tree --locked --target TARGET -e normal,build`, or a tool such as `cargo-about`.
2. Include the full license text for every license in the inventory. Phase 0 found BSD-2-Clause, BSD-3-Clause, CDLA-Permissive-2.0, ISC, Unicode-3.0, and Zlib alongside MIT and Apache-2.0. [Dependency review](handoff-history.md#dependency-and-package-review--december-12-2026)
3. Include each Apache-2.0 dependency's `NOTICE` file, if it has one.
4. For MPL-2.0 code, state where its source is available. The Phase 0 transfer probe pulls in `attohttpc` 0.30.1 under MPL-2.0. The probe is not distributed. Recheck any Phase 1 binary that uses `iroh-blobs`.

## Revisit triggers

Review this decision again in any of these cases:

- Hydra plans prebuilt binaries, container images, or a crates.io release. Publishing to crates.io needs versioned dependencies in place of path-only ones, and probably a different crate name.
- A dependency adds a copyleft license or a license outside the permissive list above.
- The protocol specification moves into a separate document that other implementations must follow.
