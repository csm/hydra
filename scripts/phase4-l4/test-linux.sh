#!/bin/bash
set -euo pipefail

# Repeatable Linux+systemd verification for scripts/phase4-l4/{launcher,worker,apparmor-hydra-phase4-launcher}.
# Skips cleanly off Linux or when systemd/root/required tools are unavailable.

if [[ "$(uname -s)" != "Linux" ]]; then
    printf 'SKIP: phase4-l4 sandbox tests require Linux with systemd (found %s)\n' "$(uname -s)"
    exit 0
fi

if [[ "$EUID" -ne 0 ]]; then
    printf 'SKIP: phase4-l4 sandbox tests require root (run with sudo)\n'
    exit 0
fi

for cmd in systemd-run systemctl unshare timeout python3 stat id useradd userdel install awk grep mktemp; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        printf 'SKIP: missing required command: %s\n' "$cmd"
        exit 0
    fi
done

if [[ ! -d /run/systemd/system ]]; then
    printf 'SKIP: systemd is not PID 1 on this host\n'
    exit 0
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
PYTHON_BIN="$(command -v python3)"
TEST_ID="htest-$$"
TEST_USER="hydra-t-$$"
# Keep test root outside /tmp and /var/tmp so PrivateTmp=yes does not hide it.
TEST_ROOT="$(mktemp -d /opt/hydra-phase4-test-XXXXXX)"
ORIG_AA_RESTRICT=""
AA_PROFILE_LOADED=0
AA_PROFILE_PATH="/tmp/hydra-phase4-test-aa-${TEST_ID}"
UNIT_LAUNCHER_CONF="/etc/hydra-phase4/launcher.conf"
UNIT_HOST_CONF="/etc/hydra-phase4/host.conf"
BACKUP_DIR=""
CREATED_LAUNCHER_DIR=0
CREATED_ETC_DIR=0
TEST_LAUNCHER="/usr/local/libexec/hydra-phase4/launcher"
TEST_WORKER_UNIT="hydra-train-worker.service"
SERVER_PID=""
ORIG_LAUNCHER=""

pass() {
    printf 'PASS: %s\n' "$1"
}

fail() {
    printf 'FAIL: %s\n' "$1" >&2
    exit 1
}

cleanup() {
    set +e
    if [[ -n "$SERVER_PID" ]]; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    systemctl stop "${TEST_ID}-kill.service" 2>/dev/null || true
    systemctl reset-failed "${TEST_ID}-kill.service" 2>/dev/null || true
    systemctl stop "$TEST_WORKER_UNIT" 2>/dev/null || true
    systemctl reset-failed "$TEST_WORKER_UNIT" 2>/dev/null || true
    if [[ "$AA_PROFILE_LOADED" -eq 1 ]]; then
        apparmor_parser -R "$AA_PROFILE_PATH" 2>/dev/null || true
    fi
    rm -f "$AA_PROFILE_PATH"
    if [[ -n "$ORIG_AA_RESTRICT" ]]; then
        sysctl -w "kernel.apparmor_restrict_unprivileged_userns=${ORIG_AA_RESTRICT}" >/dev/null 2>&1 || true
    fi
    if [[ -n "$BACKUP_DIR" && -d "$BACKUP_DIR" ]]; then
        if [[ -f "${BACKUP_DIR}/launcher.conf" ]]; then
            cp -a "${BACKUP_DIR}/launcher.conf" "$UNIT_LAUNCHER_CONF"
        else
            rm -f "$UNIT_LAUNCHER_CONF"
        fi
        if [[ -f "${BACKUP_DIR}/host.conf" ]]; then
            cp -a "${BACKUP_DIR}/host.conf" "$UNIT_HOST_CONF"
        else
            rm -f "$UNIT_HOST_CONF"
        fi
        if [[ -f "${BACKUP_DIR}/launcher" ]]; then
            cp -a "${BACKUP_DIR}/launcher" "$TEST_LAUNCHER"
        else
            rm -f "$TEST_LAUNCHER"
        fi
        rm -rf "$BACKUP_DIR"
    fi
    if [[ "$CREATED_LAUNCHER_DIR" -eq 1 ]]; then
        rmdir /usr/local/libexec/hydra-phase4 2>/dev/null || true
    fi
    if [[ "$CREATED_ETC_DIR" -eq 1 ]]; then
        rmdir /etc/hydra-phase4 2>/dev/null || true
    fi
    userdel "$TEST_USER" 2>/dev/null || true
    chmod -R u+w "$TEST_ROOT" 2>/dev/null || true
    rm -rf "$TEST_ROOT"
}
trap cleanup EXIT

run_in_service() {
    local mem_max="$1"
    shift
    systemd-run --wait --pipe --collect --quiet \
        --property="User=${TEST_USER}" \
        --property="Group=${TEST_USER}" \
        --property="WorkingDirectory=${TEST_ROOT}/state/tmp" \
        --property="MemoryMax=${mem_max}" \
        --property="MemorySwapMax=0" \
        --property="TasksMax=256" \
        --property="LimitNOFILE=4096" \
        --property="NoNewPrivileges=yes" \
        --property="PrivateTmp=yes" \
        --property="ProtectSystem=strict" \
        --property="ProtectHome=yes" \
        --property="ReadWritePaths=${TEST_ROOT}/state" \
        --property="ReadOnlyPaths=${TEST_ROOT}/parent" \
        --property="KillMode=control-group" \
        --setenv="PATH=/usr/local/bin:/usr/bin:/bin" \
        --setenv="HOME=${TEST_ROOT}/state/home" \
        --setenv="TMPDIR=${TEST_ROOT}/state/tmp" \
        --setenv="PYTHONNOUSERSITE=1" \
        -- "$@"
}

# Prepare isolated test root & user; back up any existing /etc/hydra-phase4 or launcher.
BACKUP_DIR="$(mktemp -d)"
if [[ ! -d /etc/hydra-phase4 ]]; then
    install -d -o root -g root -m 0755 /etc/hydra-phase4
    CREATED_ETC_DIR=1
else
    [[ -f "$UNIT_LAUNCHER_CONF" ]] && cp -a "$UNIT_LAUNCHER_CONF" "${BACKUP_DIR}/launcher.conf"
    [[ -f "$UNIT_HOST_CONF" ]] && cp -a "$UNIT_HOST_CONF" "${BACKUP_DIR}/host.conf"
fi
if [[ ! -d /usr/local/libexec/hydra-phase4 ]]; then
    install -d -o root -g root -m 0755 /usr/local/libexec/hydra-phase4
    CREATED_LAUNCHER_DIR=1
else
    [[ -f "$TEST_LAUNCHER" ]] && cp -a "$TEST_LAUNCHER" "${BACKUP_DIR}/launcher"
fi

chmod 0755 "$TEST_ROOT"
useradd --system --user-group --no-create-home --home-dir "${TEST_ROOT}/state/home" --shell /usr/sbin/nologin "$TEST_USER"
TEST_UID="$(id -u "$TEST_USER")"
TEST_GID="$(id -g "$TEST_USER")"

install -d -o "$TEST_USER" -g "$TEST_USER" -m 0700 \
    "${TEST_ROOT}/state" "${TEST_ROOT}/state/cache" "${TEST_ROOT}/state/home" "${TEST_ROOT}/state/tmp"
install -d -o root -g root -m 0755 "${TEST_ROOT}/parent"
printf 'immutable-parent\n' > "${TEST_ROOT}/parent/model.safetensors"
chown -R root:root "${TEST_ROOT}/parent"
chmod 0555 "${TEST_ROOT}/parent"
chmod 0444 "${TEST_ROOT}/parent/model.safetensors"

install -o root -g "$TEST_USER" -m 0750 "${SCRIPT_DIR}/launcher" "$TEST_LAUNCHER"

write_launcher_conf() {
    local timeout_s="$1"
    local kill_after_s="$2"
    cat > "$UNIT_LAUNCHER_CONF" <<EOF
PYTHON_BIN=${PYTHON_BIN}
TIMEOUT_SECONDS=${timeout_s}
KILL_AFTER_SECONDS=${kill_after_s}
NPROC_LIMIT=256
NOFILE_LIMIT=4096
EOF
    chown root:root "$UNIT_LAUNCHER_CONF"
    chmod 0644 "$UNIT_LAUNCHER_CONF"
}

write_launcher_conf 15 1

# Optional AppArmor test: enforce kernel.apparmor_restrict_unprivileged_userns=1 if supported.
if [[ -w /proc/sys/kernel/apparmor_restrict_unprivileged_userns ]] \
    && command -v apparmor_parser >/dev/null 2>&1 \
    && [[ -r /sys/module/apparmor/parameters/enabled ]] \
    && [[ "$(cat /sys/module/apparmor/parameters/enabled)" == "Y" ]]; then
    ORIG_AA_RESTRICT="$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns)"
    cp "${SCRIPT_DIR}/apparmor-hydra-phase4-launcher" "$AA_PROFILE_PATH"
    apparmor_parser -r "$AA_PROFILE_PATH"
    AA_PROFILE_LOADED=1
    sysctl -w kernel.apparmor_restrict_unprivileged_userns=1 >/dev/null

    # Confirm plain unshare is denied without the profile.
    if run_in_service 256M /usr/bin/unshare --user --map-current-user --net -- /usr/bin/id >/dev/null 2>&1; then
        fail "plain unshare unexpectedly succeeded under kernel.apparmor_restrict_unprivileged_userns=1"
    fi
    pass "apparmor blocks plain unshare when restrict_unprivileged_userns=1"
fi

# 1 & 2. Only lo inside launcher; non-root uid/gid mapped to itself; clean stdout.
out="$(run_in_service 256M "$TEST_LAUNCHER" -c \
    'import json, os, socket; print(json.dumps({"euid": os.geteuid(), "egid": os.getegid(), "ifs": sorted(n for _, n in socket.if_nameindex()), "uid_map": open("/proc/self/uid_map").read().strip(), "attr": open("/proc/self/attr/current").read().strip() if os.path.exists("/proc/self/attr/current") else None}, sort_keys=True))')"
printf '  identity/netns output: %s\n' "$out"
"$PYTHON_BIN" - "$out" "$TEST_UID" "$TEST_GID" <<'PY' || fail "identity/netns check failed"
import json, sys
data = json.loads(sys.argv[1])
uid, gid = int(sys.argv[2]), int(sys.argv[3])
assert data["euid"] == uid and data["euid"] != 0, data
assert data["egid"] == gid and data["egid"] != 0, data
assert data["ifs"] == ["lo"], data
fields = data["uid_map"].split()
assert fields == [str(uid), str(uid), "1"], data
PY
pass "only lo inside launcher, non-root uid/gid mapped to itself, stdout clean JSON"

if [[ "$AA_PROFILE_LOADED" -eq 1 ]]; then
    pass "launcher succeeds inside systemd (NoNewPrivileges=yes) under apparmor restrict_unprivileged_userns=1"
fi

# 3 & 4. Hostile argument passthrough & exact stdout cleanliness.
# Test launcher directly (matching how Hydra execs it inside the service, with no
# systemd-run argv layer between Hydra and launcher). Build '$' inside Python so
# the outer systemd-run call running the harness script does not expand it first.
arg_out="$(run_in_service 256M "$PYTHON_BIN" -c '
import json, subprocess, sys
launcher = sys.argv[1]
dollar = chr(36)
expected = [
    "--flag",
    "-B",
    "spaces and tabs\there",
    "single \x27quote\x27 and \"double\"",
    f"{dollar}HOME {dollar}{{PATH}} `id` {dollar}(echo pwned); | && > /tmp/nope",
    "%s %%u \\backslash\\",
    "line1\nline2\n",
    "",
]
raw = subprocess.check_output([launcher, "-c", "import json, sys; print(json.dumps(sys.argv[1:]))", *expected])
# Assert stdout has exactly one JSON line and no launcher banner/noise.
assert raw.endswith(b"\n") and raw.count(b"\n") == 1, raw
actual = json.loads(raw.decode())
assert actual == expected, f"mismatch: {actual!r} != {expected!r}"
print(raw.decode().rstrip("\n"))
' "$TEST_LAUNCHER")"
printf '  direct launcher argv output: %s\n' "$arg_out"
pass "hostile arguments pass through launcher unchanged and stdout is exact"

# 3b. Verify systemd-run '$' escaping matches scripts/phase4-l4/worker.
raw_systemd_arg='$HOME ${PATH} `id` $(echo pwned); | && > /tmp/nope'
escaped_systemd_arg="${raw_systemd_arg//\$/\$\$}"
sd_out="$(run_in_service 256M "$PYTHON_BIN" -c 'import json, sys; print(json.dumps(sys.argv[1]))' "$escaped_systemd_arg")"
"$PYTHON_BIN" - "$sd_out" "$raw_systemd_arg" <<'PY' || fail "systemd-run escaped arg mismatch"
import json, sys
assert json.loads(sys.argv[1]) == sys.argv[2]
PY
printf '  systemd-run escaped argv output: %s\n' "$sd_out"
pass "systemd-run preserves hostile \$ arguments with worker escaping"

# 5. Runaway allocation killed by cgroup MemoryMax (lowered to 128M).
oom_unit="${TEST_ID}-oom"
set +e
oom_out="$(systemd-run --wait --pipe --unit="$oom_unit" \
    --property="User=${TEST_USER}" \
    --property="Group=${TEST_USER}" \
    --property="WorkingDirectory=${TEST_ROOT}/state/tmp" \
    --property="MemoryMax=128M" \
    --property="MemorySwapMax=0" \
    --property="NoNewPrivileges=yes" \
    --property="PrivateTmp=yes" \
    --property="ProtectSystem=strict" \
    --property="ProtectHome=yes" \
    --property="ReadWritePaths=${TEST_ROOT}/state" \
    --property="ReadOnlyPaths=${TEST_ROOT}/parent" \
    --property="KillMode=control-group" \
    -- "$TEST_LAUNCHER" -c 'b = bytearray(256 * 1024 * 1024); print(len(b))' 2>&1)"
oom_rc=$?
oom_result="$(systemctl show -p Result --value "${oom_unit}.service" 2>/dev/null || true)"
systemctl reset-failed "${oom_unit}.service" 2>/dev/null || true
set -e
printf '  oom test rc=%s result=%s output=%s\n' "$oom_rc" "$oom_result" "${oom_out//$'\n'/ | }"
[[ "$oom_rc" -ne 0 ]] || fail "runaway allocation was not killed by MemoryMax=128M"
[[ "$oom_result" == "oom-kill" || "$oom_out" == *"signal=KILL"* || "$oom_out" == *"status=137"* ]] \
    || fail "expected OOM/SIGKILL result, got result=$oom_result output=$oom_out"
pass "runaway allocation killed by cgroup MemoryMax=128M (rc=$oom_rc, result=$oom_result)"

# 6. Runtime bound kills child.
write_launcher_conf 2 1
t0="$(date +%s)"
set +e
run_in_service 256M "$TEST_LAUNCHER" -c 'import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(30)' >/dev/null 2>&1
to_rc=$?
set -e
elapsed=$(( $(date +%s) - t0 ))
printf '  timeout test rc=%s elapsed=%ss\n' "$to_rc" "$elapsed"
[[ "$to_rc" -eq 124 || "$to_rc" -eq 137 ]] || fail "expected timeout exit code 124 or 137, got $to_rc"
(( elapsed <= 10 )) || fail "runtime bound took too long (${elapsed}s)"
pass "runtime bound killed SIGTERM-ignoring child (rc=$to_rc, ${elapsed}s)"
write_launcher_conf 15 1

# 7. SIGKILL of stand-in worker kills trainer stand-in via KillMode=control-group.
worker_marker="${TEST_ROOT}/state/tmp/worker.pid"
trainer_marker="${TEST_ROOT}/state/tmp/trainer.pid"
rm -f "$worker_marker" "$trainer_marker"
systemd-run --unit="${TEST_ID}-kill" \
    --property="User=${TEST_USER}" \
    --property="Group=${TEST_USER}" \
    --property="WorkingDirectory=${TEST_ROOT}/state/tmp" \
    --property="MemoryMax=256M" \
    --property="MemorySwapMax=0" \
    --property="NoNewPrivileges=yes" \
    --property="PrivateTmp=yes" \
    --property="ProtectSystem=strict" \
    --property="ProtectHome=yes" \
    --property="ReadWritePaths=${TEST_ROOT}/state" \
    --property="ReadOnlyPaths=${TEST_ROOT}/parent" \
    --property="KillMode=control-group" \
    --property="Restart=no" \
    -- "$PYTHON_BIN" -c '
import os, subprocess, sys, time
launcher, worker_marker, trainer_marker = sys.argv[1:4]
open(worker_marker, "w").write(str(os.getpid()))
child = subprocess.Popen(
    [launcher, "-c", "import os, sys, time; open(sys.argv[1], \"w\").write(str(os.getpid())); time.sleep(60)", trainer_marker],
    start_new_session=True,
)
child.wait()
' "$TEST_LAUNCHER" "$worker_marker" "$trainer_marker"

for _ in $(seq 1 50); do
    [[ -s "$worker_marker" && -s "$trainer_marker" ]] && break
    sleep 0.1
done
[[ -s "$worker_marker" && -s "$trainer_marker" ]] || fail "worker/trainer stand-ins did not start"
w_pid="$(cat "$worker_marker")"
t_pid="$(cat "$trainer_marker")"
kill -KILL "$w_pid"
for _ in $(seq 1 50); do
    if ! kill -0 "$t_pid" 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if kill -0 "$t_pid" 2>/dev/null; then
    kill -KILL "$t_pid" 2>/dev/null || true
    fail "trainer stand-in (pid $t_pid) survived SIGKILL of worker (pid $w_pid)"
fi
printf '  worker pid=%s killed; trainer pid=%s gone\n' "$w_pid" "$t_pid"
pass "SIGKILL of stand-in worker kills trainer stand-in (KillMode=control-group)"

# 8. Killing process group as Hydra does leaves no survivors (including grandchild).
pg_child_marker="${TEST_ROOT}/state/tmp/pg_child.pid"
pg_grand_marker="${TEST_ROOT}/state/tmp/pg_grand.pid"
pg_child_script="${TEST_ROOT}/state/tmp/pg_child.py"
pg_grand_script="${TEST_ROOT}/state/tmp/pg_grand.py"
rm -f "$pg_child_marker" "$pg_grand_marker"
cat > "$pg_grand_script" <<'PY'
import os, sys, time
open(sys.argv[1], "w").write(str(os.getpid()))
time.sleep(60)
PY
cat > "$pg_child_script" <<'PY'
import os, subprocess, sys, time
cm, gm, grand_script = sys.argv[1:4]
open(cm, "w").write(str(os.getpid()))
g = subprocess.Popen([sys.executable, grand_script, gm])
g.wait()
PY
chown "$TEST_USER:$TEST_USER" "$pg_grand_script" "$pg_child_script"
pg_out="$(run_in_service 256M "$PYTHON_BIN" -c '
import os, signal, subprocess, sys, time
launcher, child_script, grand_script, cm, gm = sys.argv[1:6]
proc = subprocess.Popen(
    [launcher, child_script, cm, gm, grand_script],
    start_new_session=True,
)
for _ in range(50):
    if os.path.exists(cm) and os.path.exists(gm):
        c_pid = int(open(cm).read())
        g_pid = int(open(gm).read())
        break
    time.sleep(0.1)
else:
    raise RuntimeError("children did not start")
os.kill(-proc.pid, signal.SIGKILL)
proc.wait()
alive = []
for _ in range(20):
    alive = [p for p in (proc.pid, c_pid, g_pid) if os.path.exists(f"/proc/{p}/stat") and open(f"/proc/{p}/stat").read().split()[2] != "Z"]
    if not alive:
        break
    time.sleep(0.05)
print(f"pgid={proc.pid} child={c_pid} grandchild={g_pid} alive={alive}")
assert not alive, f"survivors after kill(-pgid, SIGKILL): {alive}"
' "$TEST_LAUNCHER" "$pg_child_script" "$pg_grand_script" "$pg_child_marker" "$pg_grand_marker")"
printf '  %s\n' "$pg_out"
pass "kill(-pgid, SIGKILL) leaves no survivors (launcher, python, grandchild)"

# 9. Parent directory is not writable (both from service and from launcher).
parent_out="$(run_in_service 256M "$TEST_LAUNCHER" -c '
import errno, os, sys
p = sys.argv[1]
results = {}
for name, path in [("write_existing", os.path.join(p, "model.safetensors")), ("create_new", os.path.join(p, "evil"))]:
    try:
        with open(path, "w") as f:
            f.write("x")
        results[name] = "ALLOWED"
    except OSError as e:
        results[name] = errno.errorcode.get(e.errno, str(e.errno))
print(results)
assert results["write_existing"] in ("EROFS", "EACCES"), results
assert results["create_new"] in ("EROFS", "EACCES"), results
' "${TEST_ROOT}/parent")"
printf '  parent write check: %s\n' "$parent_out"
pass "parent directory is not writable inside launcher"

# 10. Worker service can reach non-loopback network while trainer inside launcher cannot.
# Pick a non-loopback IPv4 address on this host (or bind 0.0.0.0 and connect to non-lo addr).
NON_LO_IP="$("$PYTHON_BIN" -c '
import socket, subprocess, json
out = subprocess.check_output(["ip", "-4", "-j", "addr", "show", "scope", "global"]).decode()
addrs = [a["local"] for iface in json.loads(out) for a in iface.get("addr_info", []) if a.get("family") == "inet"]
print(addrs[0] if addrs else "")
' 2>/dev/null || true)"
if [[ -z "$NON_LO_IP" ]]; then
    fail "no global IPv4 interface found to test network isolation"
fi
SERVER_INFO="${TEST_ROOT}/server.port"
"$PYTHON_BIN" -c '
import socket, sys, threading
ip, port_file = sys.argv[1:3]
srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind((ip, 0))
srv.listen(5)
open(port_file, "w").write(str(srv.getsockname()[1]))
while True:
    conn, _ = srv.accept()
    conn.sendall(b"ok\n")
    conn.close()
' "$NON_LO_IP" "$SERVER_INFO" &
SERVER_PID=$!
for _ in $(seq 1 30); do
    [[ -s "$SERVER_INFO" ]] && break
    sleep 0.1
done
SERVER_PORT="$(cat "$SERVER_INFO")"

net_worker="$(run_in_service 256M "$PYTHON_BIN" -c '
import socket, sys
s = socket.create_connection((sys.argv[1], int(sys.argv[2])), timeout=3)
data = s.recv(16).decode().strip()
s.close()
assert data == "ok", data
print(data)
' "$NON_LO_IP" "$SERVER_PORT")"
[[ "$net_worker" == "ok" ]] || fail "worker service could not reach ${NON_LO_IP}:${SERVER_PORT}"

net_trainer="$(run_in_service 256M "$TEST_LAUNCHER" -c '
import errno, socket, sys
try:
    s = socket.create_connection((sys.argv[1], int(sys.argv[2])), timeout=3)
    s.close()
    print("CONNECTED")
    sys.exit(1)
except OSError as e:
    print(errno.errorcode.get(e.errno, str(e)))
' "$NON_LO_IP" "$SERVER_PORT")"
printf '  network test (%s:%s): worker=%s trainer=%s\n' "$NON_LO_IP" "$SERVER_PORT" "$net_worker" "$net_trainer"
[[ "$net_trainer" == "ENETUNREACH" ]] || fail "expected ENETUNREACH inside trainer, got $net_trainer"
pass "service reaches non-loopback network while trainer gets ENETUNREACH"

# 11. worker CLI requires explicit transport policy (no silent default).
cat > "$UNIT_HOST_CONF" <<EOF
SCRATCH_DIR=${TEST_ROOT}
INSTALL_DIR=${TEST_ROOT}
ENV_DIR=${TEST_ROOT}/env
PYTHON_DIR=${TEST_ROOT}/python
PARENT_DIR=${TEST_ROOT}/parent
SPIKE_DIR=${TEST_ROOT}/spikes
STATE_DIR=${TEST_ROOT}/state
CACHE_DIR=${TEST_ROOT}/state/cache
LAUNCHER=${TEST_LAUNCHER}
HYDRA_BIN=/bin/false
SERVICE_USER=${TEST_USER}
SERVICE_UNIT=${TEST_WORKER_UNIT}
EOF
chown root:root "$UNIT_HOST_CONF"
chmod 0644 "$UNIT_HOST_CONF"

set +e
pol_err="$("${SCRIPT_DIR}/worker" start proj pub --relay-url https://relay.example --lookup-url https://lookup.example/pkarr 2>&1)"
pol_rc=$?
set -e
printf '  missing policy rc=%s err=%s\n' "$pol_rc" "$pol_err"
[[ "$pol_rc" -ne 0 ]] || fail "worker start silently accepted missing --path-policy"
[[ "$pol_err" == *"--path-policy"* ]] || fail "unexpected error for missing --path-policy: $pol_err"
pass "worker start refuses missing transport policy (no silent default)"

# 12. worker start/status/stop end-to-end with stub hydra binary and hostile authority arg.
stub_hydra="${TEST_ROOT}/stub-hydra"
stub_argv_log="${TEST_ROOT}/state/tmp/stub-argv.json"
cat > "$stub_hydra" <<PY
#!${PYTHON_BIN}
import json, sys, time
open("${stub_argv_log}", "w").write(json.dumps(sys.argv[1:]))
time.sleep(30)
PY
chmod 0755 "$stub_hydra"
install -o "$TEST_USER" -g "$TEST_USER" -m 0600 /dev/null "${TEST_ROOT}/state/worker.key"
sed -i "s|^HYDRA_BIN=.*|HYDRA_BIN=${stub_hydra}|" "$UNIT_HOST_CONF"
hostile_auth='/tmp/auth $HOME ${PATH}; "quoted"'
"${SCRIPT_DIR}/worker" start proj pub \
    --path-policy relay-only \
    --relay-url https://relay.example \
    --lookup-url https://lookup.example/pkarr \
    --authority "$hostile_auth" \
    --once >/dev/null
for _ in $(seq 1 50); do
    [[ -s "$stub_argv_log" ]] && break
    sleep 0.1
done
[[ -s "$stub_argv_log" ]] || fail "stub hydra did not record argv"
"$PYTHON_BIN" - "$stub_argv_log" "$hostile_auth" "$TEST_LAUNCHER" "${TEST_ROOT}/parent" <<'PY' || fail "worker start argv mismatch"
import json, sys
argv = json.load(open(sys.argv[1]))
auth, launcher, parent = sys.argv[2:5]
assert "--path-policy" in argv and argv[argv.index("--path-policy") + 1] == "relay-only", argv
assert "--authority" in argv and argv[argv.index("--authority") + 1] == auth, argv
assert "--training-python" in argv and argv[argv.index("--training-python") + 1] == launcher, argv
assert "--training-parent" in argv and argv[argv.index("--training-parent") + 1] == parent, argv
assert "--once" in argv, argv
PY
"${SCRIPT_DIR}/worker" status >/dev/null
"${SCRIPT_DIR}/worker" stop >/dev/null
pass "worker start/status/stop passes explicit policy and hostile args unchanged"

printf 'ALL PHASE4-L4 SANDBOX TESTS PASSED.\n'
