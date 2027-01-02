# Phase 4 L4 worker scripts

Prepare an ephemeral Ubuntu 24.04 x86-64 EC2 L4 host and run `hydra work-remote` with the Python trainer sandboxed inside a systemd service.

## Files

- `setup` — idempotent root setup script. Verifies an uploaded bundle's `SHA256SUMS`, checks scratch free space first, installs `uv` `0.13.10` by pinned SHA-256 (`bf65ac1a0af10f92c522d91ac096c7c0a39657647b155577e7836c2cbbb4526c`), installs the locked training environment with CPython `3.12.16` (`--locked --extra training`) and `UV_PYTHON_INSTALL_DIR` on scratch, fetches the pinned parent with `stage.py`, locks `env`, `python`, and `parent` as root-owned read-only (world-readable so the uid-mapped trainer can read them), installs the narrow AppArmor profile, and writes a secret-free host log.
- `launcher` — installed at `/usr/local/libexec/hydra-phase4/launcher` (`root:hydra-train`, mode `0750`). Passed to Hydra as `--training-python`. Reads only root-owned `/etc/hydra-phase4/launcher.conf` (no caller env overrides, no `eval`, no setuid transition), refuses uid 0, lowers `nproc`/`nofile`, bounds runtime to 600 s with `timeout --foreground --kill-after=3s`, enters a new user namespace mapping the current uid/gid to itself and a fresh network namespace containing only `lo`, and `exec`s the locked Python with `"$@"` unchanged. `stdout` carries only the runner's output.
- `apparmor-hydra-phase4-launcher` — narrow AppArmor profile for `/usr/local/libexec/hydra-phase4/launcher` (`flags=(unconfined) { userns, }`). Allows unprivileged user namespace creation for this single launcher on Ubuntu 24.04 while keeping `kernel.apparmor_restrict_unprivileged_userns=1` globally. Because the launcher is `0750 root:hydra-train`, only `hydra-train` (and root, which `launcher` refuses) can invoke it.
- `worker` — manages the transient `hydra-train-worker.service` via `systemd-run` / `systemctl` under unprivileged user `hydra-train` with `MemoryMax=16G`, `MemorySwapMax=0`, `TasksMax=1024`, `LimitNOFILE=8192`, `NoNewPrivileges=yes`, `PrivateTmp=yes`, `ProtectSystem=strict`, `ProtectHome=yes`, `ReadWritePaths=<scratch>/hydra-phase4/state`, `ReadOnlyPaths=<scratch>/hydra-phase4/parent`, and `KillMode=control-group`. The worker keeps normal networking. Transport policy (`--path-policy relay-only|any` or `--loopback`) is required with no silent default.
- `test-linux.sh` — repeatable Linux+systemd verification script. Reports `SKIP` off Linux.

## Upload directory layout

Create a single directory on the operator machine containing the built Linux `hydra` binary, `launcher`, and `spikes/phase4-compatibility/`, then generate `SHA256SUMS`:

```sh
bundle=$(mktemp -d)
cp /path/to/linux-x86_64/hydra "$bundle/hydra"
cp scripts/phase4-l4/{launcher,apparmor-hydra-phase4-launcher} "$bundle/"
git archive HEAD spikes/phase4-compatibility | tar -x -C "$bundle"
(cd "$bundle" && find . -type f ! -name SHA256SUMS | sed "s|^\./||" | LC_ALL=C sort | xargs shasum -a 256 > SHA256SUMS)
```

`git archive` leaves out local files such as `.venv`. Upload that directory plus `scripts/phase4-l4/{setup,worker}` to the host (for example via `scp`). Stop the worker before re-running `setup`.

## Commands on the L4 host

Prepare the host (replace `/opt/dlami/nvme` with the mounted NVMe scratch path):

```sh
sudo ./setup --bundle /home/ubuntu/hydra-bundle --scratch /opt/dlami/nvme
```

Generate the worker key on the host (never uploaded) and print its public key for `hydra training stage`:

```sh
sudo ./worker keygen
```

Run CUDA preflight under the exact service limits and sandbox:

```sh
sudo ./worker preflight
```

Start the worker with an explicit transport policy:

```sh
sudo ./worker start "$project_key" "$publisher_endpoint_id" \
  --path-policy relay-only \
  --relay-url "$relay_url" \
  --lookup-url "$lookup_url" \
  --authority "$authority_json" \
  --observe-claims
```

Inspect status or stop the worker (killing the entire cgroup):

```sh
sudo ./worker status
sudo ./worker stop
```

Retain `<scratch>/hydra-phase4/logs/setup-latest.log` as host evidence (it contains `nvidia-smi`, kernel, OS, AppArmor state, Python/package versions, and file digests, with no secrets).

## How Hydra interacts with the sandbox

- **`env_clear` and allowlist** (`src/training/executor.rs`): Hydra clears the environment and forwards only `PATH`, `HOME`, `TMPDIR`, and `CUDA_VISIBLE_DEVICES`, plus `PYTHONNOUSERSITE=1`. `launcher` therefore relies on no custom env vars; its config lives in `/etc/hydra-phase4/launcher.conf`. The service sets `HOME` and `TMPDIR` inside `<state>`.
- **`-B <workspace>/pilot.py` and permissions**: Hydra creates the `0700` workspace tempdir inside `<state>/cache` and writes bundle/task/shard files as `0400` owned by `hydra-train`. Mapping `hydra-train`'s uid/gid to itself keeps those files readable and the workspace writable by the trainer. Root-owned `env`, `python`, and `parent` appear as `nobody:nogroup` inside the single-uid user namespace, so `setup` makes them world-readable/traversable (`0555`/`0444`) and non-writable.
- **`pilot.py` checks**: For CUDA runs, `pilot.py` rejects `os.geteuid() == 0` and requires `{name for _, name in socket.if_nameindex()} == {"lo"}`. `unshare --user --map-current-user --net` keeps `euid` equal to `hydra-train`'s non-zero uid and creates a fresh netns whose only interface is `lo`.
- **`PR_SET_PDEATHSIG` and process-group kill**: Hydra sets `PR_SET_PDEATHSIG=SIGKILL` (preserved across non-setuid `exec`) and spawns the launcher in its own process group (`process_group(0)`). Because `timeout --foreground` must fork to monitor the child, `PR_SET_PDEATHSIG` only reaches `timeout` if Hydra dies abruptly; systemd's `KillMode=control-group` kills the entire cgroup (`timeout`, `unshare`, Python, and descendants) on worker death or `worker stop`. When Hydra's own 605 s deadline fires, `kill(-pid, SIGKILL)` reaches every descendant because `timeout --foreground` stays in Hydra's process group.
- **Argument passthrough**: `launcher` passes `"$@"` directly to `exec` with no `eval`. `worker start` uses `systemd-run` directly over D-Bus and doubles literal `$` to `$$` because `systemd-run` expands `$VAR`/`${VAR}` in transient `ExecStart=` argv by default (`--expand-environment=no` is unavailable before systemd 254).
- **Proven on the real AMI**: on January 1, 2027, `setup`, `worker preflight`, training, and `--validate-adapter` passed on two `g6.2xlarge` hosts (AMI `ami-05120fb74a62b9654`, kernel `7.0.0-1021-aws`, driver `620.70.10`, systemd 255). CUDA works in the uid-mapped user namespace with `kernel.apparmor_restrict_unprivileged_userns=1`.

## Enroll both workers with one host at a time

The training catalog names both worker keys, and the vCPU quota permits one L4 host at a time. To stage the catalog before the second host exists, generate both keys on the operator machine with `hydra keygen`. Install each key on its host over SSH as `<scratch>/hydra-phase4/state/worker.key`, owner `hydra-train`, mode `0600`. This puts the private key on two machines, so use it only for hosts that you operate.
