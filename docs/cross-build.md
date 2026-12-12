# Cross-build Linux binaries

The Mac builds every Linux binary that the EC2 test hosts run. EC2 hosts never compile. Use `scripts/cross-build` to build, check, and copy the binaries.

## Prerequisites

Install these tools once on the Mac.

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
cargo install cargo-zigbuild --locked
brew install zig
```

Docker must run on the Mac for `check`. Colima works. The `check` command uses the `python:3.13-slim` image. Build the first time with the Cargo registry cache filled, or use `--online`.

## Build

```text
./scripts/cross-build build [--arch amd64|arm64|all] [--online]
```

The default architecture is `all`. The command builds `hydra` with the `network` feature. It also builds `iroh-relay` 1.7.0 and `iroh-dns-server` 1.5.0.

Builds use `--locked --offline`. The service crates must be in the Cargo registry cache. Add `--online` to download missing crates. The script checks each `.crate` file against the registry index checksum and against the SHA-256 value pinned in the script. It extracts the sources to `target/cross/src/`. The services share the target directory `target/cross/services`.

## Check

```text
./scripts/cross-build check [--arch amd64|arm64|all]
```

The command builds the `local_execution` and `remote_execution` test executables for the Linux target. It runs them in `python:3.13-slim` with `--network none`. It also runs `iroh-relay --help` and `iroh-dns-server --help`. The test executables embed the Mac path of `hydra`, so the script places `hydra` at that same path in the container.

The `amd64` check runs under emulation on an Arm Mac. It is slower than the `arm64` check.

## Push

```text
./scripts/cross-build push --name NAME [--region REGION] [--arch auto|amd64|arm64]
```

The command copies `target/dist/<arch>/` to `~/hydra-bin/` on a host that `ec2-test up` created. It uses the same SSH settings as `ec2-test ssh`. With `--arch auto`, it runs `uname -m` on the host to select the architecture. After the copy, it runs `sha256sum -c` on the host. The command fails if a hash differs.

## Output

Each build writes to `target/dist/<arch>/`:

- `hydra`, `iroh-relay`, and `iroh-dns-server`
- `manifest.json`

The manifest records:

- the SHA-256 value, size, target triple, and `file` description of each binary
- the service crate versions
- the `hydra` git commit and a flag that shows uncommitted changes
- the `rustc`, `cargo-zigbuild`, and `zig` versions

Before a build finishes, the script asserts that each binary is a statically linked ELF file for the right machine. Record the manifest with each test result.

## Why musl and static

The targets are `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`. The binaries are static. They do not depend on the glibc version in the Ubuntu AMI. The same binary runs on any Linux host of the same architecture.

## EC2 architecture

Set `HYDRA_EC2_ARCH` to `amd64` or `arm64`. See [EC2 test host](ec2-test-host.md). Use `arm64` with a `t4g` instance type to run the Arm binaries natively.
