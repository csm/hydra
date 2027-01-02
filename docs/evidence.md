# Evidence retention

Hydra runs produce signed snapshots, exported adapters, records, and reports that must survive disk cleanups and rebuilds. Use `scripts/evidence` to seal, verify, and copy evidence directories.

## Where evidence belongs

Save each run's evidence in `~/hydra-evidence/<run-name>/` from the start of the run. Everything in `target/` and in temporary directories is disposable. Phase 4 lost its December 2026 pilot evidence when a disk cleanup removed `target/`.

Keep evidence outside the repository and outside any `target/` directory or directory containing a `CACHEDIR.TAG` file. Cargo marks `target/` with `CACHEDIR.TAG`, which tells Time Machine and other backup tools to skip it. `scripts/evidence seal` and `scripts/evidence copy` refuse those destinations, including any ancestor directory.

## When to seal

Seal an evidence directory as soon as a run finishes and its files are final:

```sh
scripts/evidence seal /path/to/evidence-dir
```

`seal` writes `evidence-inventory.json` (version 1, canonical sorted JSON ending with LF) with the size and SHA-256 of every regular file below the directory, excluding the inventory itself. It prints the inventory's SHA-256. Record that digest alongside your run notes or signed manifest. `seal` refuses directories that already contain an inventory or that hold symlinks, sockets, or other non-regular files.

Verify a directory at any time, optionally pinning the expected inventory digest:

```sh
scripts/evidence verify /path/to/evidence-dir --inventory-sha256 "$inventory_sha256"
```

## Making a second copy

Copy sealed evidence to another device or volume so a single disk failure or cleanup cannot remove the only copy:

```sh
scripts/evidence copy /path/to/evidence-dir /Volumes/backup/evidence-dir
```

`copy` verifies the source, writes to a temporary sibling directory with private permissions (`0700` for directories and files no more open than the source), fsyncs, verifies the staged copy, and renames it into place. It refuses if the destination already exists.

macOS Finder adds `.DS_Store` files to folders it opens. `verify` reports them as extra files. Delete them before you copy.

## Key handling

`hydra keygen` writes 32-byte private key files with no group or other permissions. Keep private keys out of shared evidence archives and store them separately with backups. By default, `seal` and `copy` refuse when they find a 32-byte regular file with no group or other permissions and name it without printing its contents. Pass `--include-keys` only when you intentionally seal or copy a private archive that includes keys.

## What this tool does not prove

An inventory and matching SHA-256 digest establish that the files have not changed since they were sealed. They do not prove who created the files, whether the computation was correct, or whether an unsigned directory was tampered with before sealing. Use Hydra's signed manifests, catalogs, and results for attribution.
