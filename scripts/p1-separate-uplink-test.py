#!/usr/bin/env python3
"""Offline checks for the p1-separate-uplink harness (no AWS, no network)."""
import importlib.util
import json
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace

HARNESS = Path(__file__).with_name("p1-separate-uplink")
spec = importlib.util.spec_from_loader("p1uplink", loader=None)
module = importlib.util.module_from_spec(spec)
module.__file__ = str(HARNESS)
exec(compile(HARNESS.read_bytes(), str(HARNESS), "exec"), module.__dict__)

# 0. Startup JSON arrives pretty-printed over several lines: a per-line parse
# must fail until the buffer holds the whole document, then yield the ID.
pretty = '{\n  "endpoint_id": "ab12"\n}'
buffered = ""
for line in pretty.splitlines(keepends=True):
    buffered += line
    if buffered != pretty:
        try:
            module.parse_endpoint_id(buffered)
        except ValueError:
            pass
        else:
            raise AssertionError("partial startup JSON must not parse")
assert module.parse_endpoint_id(buffered) == "ab12"
assert module.parse_endpoint_id('{"endpoint_id": "cd34"}') == "cd34"

# 1. Uplink interface comes from the default route, and empty input raises
# instead of silently producing a wrong interface.
dev = module.parse_default_interface('[{"dst":"default","dev":"eth0"}]')
assert dev == "eth0", dev
for bad in ("[]", '[{"dst":"default"}]'):
    try:
        module.parse_default_interface(bad)
    except ValueError:
        pass
    else:
        raise AssertionError("expected ValueError for %r" % bad)

# 2. Regression: an empty post-cut lookup confirms the cut, never crashes.
assert module.cut_confirmed("") is True
assert module.cut_confirmed("[]") is True
assert module.cut_confirmed('[{"type":"blackhole"}]') is True
assert module.cut_confirmed('[{"dev":"eth0","gateway":"10.0.0.1"}]') is False

# 3. The single-shot cut schedules a detached idempotent failsafe, cuts,
# and reports the route for confirmation in one round trip.
cut = module.build_cut_script("203.0.113.7", 240)
assert "nohup" in cut and "sleep 240" in cut
assert "del blackhole 203.0.113.7/32" in cut
assert "add blackhole 203.0.113.7/32" in cut
assert "ip -j route get 203.0.113.7" in cut
assert cut.strip().endswith("exit $ADD_RC")
assert module.build_restore_command("203.0.113.7").strip().endswith("del blackhole 203.0.113.7/32")

# 4. Restore runs even when the trial body fails after the cut.
calls = []


def fake_ssh(self, stack, *remote, timeout=60, check=False):
    calls.append(" ".join(remote))
    result = SimpleNamespace(stdout="", stderr="", returncode=0)
    if remote[:3] == ("ip", "-j", "route"):
        result.stdout = '[{"dev":"eth0","gateway":"10.0.0.1"}]'
    return result


with tempfile.TemporaryDirectory() as tmp:
    args = SimpleNamespace(
        region="us-west-2", worker_a="wa", worker_b="wb",
        services_ip="203.0.113.7", relay_url="https://relay.example",
        lookup_url="https://lookup.example/pkarr", ca="/tmp/ca",
        remote_ca="/tmp/rca", hydra="/bin/true", remote_hydra="hydra",
        ssh_transport="ec2-test", lease_seconds=90, input_mib=128,
        cut_after_mib=32, outage_seconds=180, path_policy="relay-only",
        output=str(Path(tmp) / "evidence"),
    )
    harness = module.Harness(args)
    harness.ssh = fake_ssh.__get__(harness)
    harness.out.mkdir(mode=0o700, parents=True)
    harness.events = open(harness.out / "events.jsonl", "w")
    try:
        harness.cut_link("eth0", 240)
        raise RuntimeError("simulated trial failure after cut")
    except RuntimeError:
        pass
    finally:
        harness.restore_link()
        harness.events.close()
    joined = "\n".join(calls)
    assert "add blackhole 203.0.113.7/32" in joined, joined
    assert "del blackhole 203.0.113.7/32" in joined, joined
    events = [json.loads(line) for line in (harness.out / "events.jsonl").read_text().splitlines()]
    kinds = [event.get("event") for event in events]
    assert kinds.index("failsafe_scheduled") < kinds.index("link_down"), kinds
    assert "link_up" in kinds, kinds

# 5. Outages within the retry budget and non-expiring leases are rejected
# before any EC2 or coordinator work starts.
for kwargs in ({"outage_seconds": 60}, {"lease_seconds": 300, "outage_seconds": 180}):
    with tempfile.TemporaryDirectory() as tmp:
        base = dict(
            region="us-west-2", worker_a="wa", worker_b="wb",
            services_ip="203.0.113.7", relay_url="https://r", lookup_url="https://l",
            ca="/tmp/ca", remote_ca="/tmp/rca", hydra="/bin/true",
            remote_hydra="hydra", ssh_transport="ec2-test", lease_seconds=90,
            input_mib=128, cut_after_mib=32, outage_seconds=180,
            path_policy="relay-only", output=str(Path(tmp) / "evidence"),
        )
        base.update(kwargs)
        try:
            module.Harness(SimpleNamespace(**base)).run()
        except ValueError:
            pass
        else:
            raise AssertionError("expected ValueError for %r" % kwargs)

print("p1 harness offline checks passed")
