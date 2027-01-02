# Cross-build Linux binaries

The Mac builds every Linux binary that the EC2 test hosts run. EC2 hosts never compile. Use `scripts/cross-build` to build, check, and copy the binaries.

## Prerequisites

Install these tools once on the Mac.

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
cargo install cargo-zigbuild --locked
brew install zig
```

The third-party notices are reviewed for rustc 1.97.1, cargo-zigbuild 0.24.1, and zig 0.11.0. `build` stops if a version is different. `brew install zig` installs the newest zig, which can be different. See [Toolchain upgrades](#toolchain-upgrades).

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

The command copies the binaries, their notices and inventory files, and `manifest.json` from `target/dist/<arch>/` to `~/hydra-bin/` on a host that `ec2-test up` created. It uses the same SSH settings as `ec2-test ssh`. With `--arch auto`, it runs `uname -m` on the host to select the architecture. Before the copy, it checks each file against the manifest. After the copy, it runs `sha256sum -c` on the host. The command fails if a hash differs. A manifest from an older script version fails with a message to run `build` again.

## Output

Each build writes to `target/dist/<arch>/`:

- `hydra`, `iroh-relay`, and `iroh-dns-server`
- `<binary>.THIRD-PARTY-NOTICES.txt` for each binary
- `<binary>.licenses.json`, the inventory for each binary
- `manifest.json`

Keep the notices file with its binary when you give the binary to another person.

The manifest records:

- the SHA-256 value, size, target triple, and `file` description of each binary
- the file name and SHA-256 value of the notices and inventory of each binary
- the names and versions of the runtime components
- the service crate versions
- the `hydra` git commit and a flag that shows uncommitted changes
- the `rustc`, `cargo-zigbuild`, and `zig` versions

Before a build finishes, the script asserts that each binary is a statically linked ELF file for the right machine. Record the manifest with each test result.

## Third-party notices

`build` writes the notices after it builds each binary. The build fails if the notices fail. Two sources supply the content:

- `scripts/notices` lists the Cargo packages. See [Distribution and notices](distribution.md).
- `scripts/notices_runtime.py` lists the code that Cargo does not list.

The script also reads the JSON messages of each `cargo zigbuild` run. It fails if Cargo compiled a package that the inventory does not list. It fails if a build script links a C++ library.

### Runtime components

| Component | Version | Source of the text |
| --- | --- | --- |
| Rust standard library | 1.97.1 | `share/doc/rust/` in the toolchain |
| `gimli`, `hashbrown`, `libc`, `rustc-demangle` in the standard library | see the inventory | `COPYRIGHT-library.html` |
| `addr2line`, `adler2`, `memchr`, `miniz_oxide`, `object` in the standard library | see the inventory | pinned in `infra/notices-runtime/` |
| `compiler-builtins` and its `libm` | 0.1.160 | pinned |
| LLVM compiler-rt, `aarch64` only | llvm-project `dcc3606807c9` | pinned |
| musl libc and crt objects | 1.2.4 | zig `lib/zig/libc/musl/` |
| LLVM libunwind | bundled with zig 0.11.0 | zig `lib/zig/libunwind/` |

`COPYRIGHT-library.html` does not have sections for `addr2line`, `adler2`, `memchr`, `miniz_oxide`, and `object`. The standard library links them, so the repository pins their license files. `infra/notices-runtime/pins.json` records the URL and SHA-256 value of each pinned file.

### Link evidence

The link maps of all six binaries on January 1, 2027 showed these facts:

- `libc.a`, `crt1.o`, `crti.o`, `crtn.o`, and `libunwind.a` come from the zig cache. zig builds them from its own sources.
- cargo-zigbuild removes the Rust `crt` objects and `-lc` from the link. The Rust `self-contained/libc.a` is not linked.
- zig `libcompiler_rt.a` is on the link line, but the linker takes no object from it. Rust `compiler-builtins` supplies those functions.
- The `ring` and `blake3` C and assembly objects belong to Cargo packages.

The build does not repeat this analysis. A dependency change can make the linker take an object from zig `libcompiler_rt.a`, and the notices would not list it.

### Toolchain upgrades

Do these steps for a new rustc, cargo-zigbuild, or zig version:

1. Link each binary again and keep the linker arguments. Add `-- --print link-args -C save-temps` to `cargo-zigbuild rustc`.
2. Run the printed command with `ZIG_VERBOSE_LINK=1`. zig prints its `ld.lld` command.
3. Run that command with `zig ld.lld` and add `-Map=FILE`.
4. Compare the map with the list above. Update the constants and components in `scripts/notices_runtime.py`.
5. Replace the pinned files and `pins.json`.
6. Run `python3 scripts/cross-build-test.py`.

## Why musl and static

The targets are `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`. The binaries are static. They do not depend on the glibc version in the Ubuntu AMI. The same binary runs on any Linux host of the same architecture.

## EC2 architecture

Set `HYDRA_EC2_ARCH` to `amd64` or `arm64`. See [EC2 test host](ec2-test-host.md). Use `arm64` with a `t4g` instance type to run the Arm binaries natively.
