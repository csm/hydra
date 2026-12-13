# Hydra

Hydra is a protocol and reference implementation for a distributed AI computing commons. Volunteers contribute spare compute to independent projects. Projects publish signed records, distribute content-addressed artifacts and collect verified results over Iroh. See [DESIGN.md](DESIGN.md) for the architecture and roadmap.

The project is in early development. Phase 1 delivered the execution substrate. Phase 2 is developing distributed batch inference. See the [current handoff](docs/handoff.md).

## Build from source

Hydra is distributed as source from tagged Git commits. No binary or crates.io releases exist yet. A participant builds the tagged commit with Cargo and the checked-in lockfile.

```sh
git clone https://github.com/csm/hydra.git
cd hydra
git checkout <tag>
cargo build --locked --release
```

The [Phase 1 run guide](docs/phase-1.md) shows a project with a coordinator and workers. The [Phase 2 guide](docs/phase-2.md) describes model staging, shard planning, and offline validation. Feasibility experiment instructions and results live under `spikes/`.

## Operators

Relay and address-lookup operators can see participants' public IP addresses and endpoint IDs. Read the [operator logging and retention policy](docs/operator-policy.md) before running or joining a Hydra network.

## License

Hydra is licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option. This applies to the code, the protocol specification and the documentation in this repository.

Third-party dependencies keep their own licenses. A source build downloads them through Cargo. Before Hydra ships binaries, each release must include the license texts and notices for the dependencies compiled into that binary. See [Distribution and notices](docs/distribution.md).

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
