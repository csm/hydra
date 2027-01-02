"""Tests for run-catalogs with fake hydra, worker and relay metrics programs."""

import hashlib
import json
import os
import signal
import stat
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

DRIVER = Path(__file__).with_name("run-catalogs")
NAMES = ["seed-42-0", "seed-42-1", "seed-43-0", "seed-43-1"]
KEYS = ["aa", "bb", "cc"]

# One program plays hydra and the workers. It reads `scenario.json` in the test directory.
FAKE = r'''
import hashlib, json, os, signal, sys, time
from pathlib import Path
root = Path(os.environ["FAKE_ROOT"])
scenario = json.loads((root / "scenario.json").read_text())
args = sys.argv[1:]
with open(root / "calls", "a") as calls:
    calls.write(" ".join(args) + "\n")

def write(path, value):
    temporary = Path(str(path) + ".tmp%d" % os.getpid())
    temporary.write_text(json.dumps(value))
    temporary.replace(path)

if args[0] == "inference":
    directory, name = Path(args[-2]), args[-1]
    directory.mkdir(exist_ok=True)
    stage = json.loads((Path(args[-4]) / (name + ".json")).read_text())
    write(directory / "state.json", {"generation": stage["project"]["generation"]})
elif args[0] == "status":
    directory = Path(args[1])
    generation = json.loads((directory / "state.json").read_text())["generation"]
    decision = {"consensus": "5"} if (directory / "done").exists() else "needs_tiebreak"
    replicas = [{"accepted": {"signer": key}} for key in ("aa", "bb")] + [{"accepted": None}]
    tasks = [{"id": n, "inference": {"decision": decision if n else "unresolved",
                                    "replicas": replicas}} for n in range(32)]
    if not (directory / "done").exists():
        tasks[0]["inference"]["decision"] = None
    print(json.dumps({"generation": generation, "tasks": tasks}, indent=2))
elif args[0] == "serve-coordinator":
    signal.signal(signal.SIGINT, lambda *_: sys.exit(0))
    (root / "pid.coordinator").write_text(str(os.getpid()))
    print(json.dumps({"endpoint_id": "publisher-id"}, indent=2), flush=True)
    time.sleep(60)
elif args[0] == "verify-recovery":
    sys.exit(scenario.get("verify_status", 0))
elif args[0] == "cache-add":
    data = Path(args[2]).read_bytes()
    print(json.dumps({"digest": hashlib.sha256(data).hexdigest(), "size": len(data)}))
elif args[0] == "worker":
    name, key, catalog, generation, publisher = args[1:]
    assert publisher == "publisher-id"
    (root / ("pid." + name)).write_text(str(os.getpid()))
    outbox = root / ("outbox-%s-%s" % (name, generation))
    if scenario.get("exit_early") == [name, catalog]:
        sys.exit(3)
    if scenario.get("hang") == catalog:
        time.sleep(60)
    state = {"generation": int(generation), "worker": key, "pending": {"task": 1}}
    write(outbox, state)
    directory = root / "coordinators" / catalog
    if name == "w1":
        time.sleep(0.05)
        if scenario.get("relay", True):
            write(root / "relay.json", json.loads((root / "relay.json").read_text()) + 100)
        time.sleep(0.05)
        (directory / "done").write_text("")
    time.sleep(scenario.get("pending_seconds", 0) if name == "w2" else 0.08)
    state["pending"] = None
    write(root / ("drained-" + name + "-" + catalog), time.time())
    write(outbox, state)
    time.sleep(60)
'''


class Metrics(BaseHTTPRequestHandler):
    def do_GET(self):
        value = int(json.loads((self.server.root / "relay.json").read_text()))
        body = (f"# TYPE relayserver_bytes_sent counter\nrelayserver_bytes_sent_total {value}\n"
                f"# TYPE relayserver_bytes_recv counter\nrelayserver_bytes_recv_total {value}\n")
        self.send_response(200)
        self.end_headers()
        self.wfile.write(body.encode())

    def log_message(self, *_):
        pass


class RunCatalogs(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = root = Path(temporary.name)
        (root / "fake.py").write_text(FAKE)
        hydra = root / "hydra"
        hydra.write_text(f"#!/bin/sh\nexec {sys.executable} -S {root}/fake.py \"$@\"\n")
        hydra.chmod(0o700)
        (root / "stage").mkdir()
        listed = []
        for index, name in enumerate(NAMES):
            body = json.dumps({"project": {
                "generation": 10 + index, "workers": KEYS,
                "tasks": [{"id": n, "recipe": {"ModelBoundEvalV1": {
                    "model": {"digest": "d" * 64, "size": 1}}}} for n in range(32)]}}).encode()
            (root / "stage" / f"{name}.json").write_bytes(body)
            listed.append({"catalog": {"digest": hashlib.sha256(body).hexdigest(), "size": len(body)}})
        (root / "stage" / "inventory.json").write_text(
            json.dumps({"run": {"digest": "e" * 64, "size": 1}, "catalogs": listed}))
        (root / "cache").mkdir()
        (root / "cache" / ("d" * 64)).write_text("model")
        self.relay(1000)
        self.scenario()
        server = ThreadingHTTPServer(("127.0.0.1", 0), Metrics)
        server.root = root
        threading.Thread(target=server.serve_forever, args=(0.05,), daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        workers = []
        for index, key in enumerate(KEYS):
            name = f"w{index + 1}"
            workers.append({
                "name": name, "public_key": key,
                "start": [str(hydra), "worker", name, key, "{catalog}", "{generation}", "{publisher}"],
                "state": ["find", str(root), "-name", f"outbox-{name}-{{generation}}",
                          "-exec", "cat", "{}", ";"],
                "has_model": ["test", "-f", str(root / "cache" / "{digest}")],
            })
        self.config = {
            "hydra": str(hydra), "kind": "development", "stage": str(root / "stage"),
            "project_key": "project", "coordinators": str(root / "coordinators"),
            "coordinator_key": str(root / "key"),
            "transport": {"relay_url": "https://relay/", "lookup_url": "https://lookup/pkarr",
                          "ca": str(root / "ca"), "path_policy": "relay-only"},
            "metrics_url": f"http://127.0.0.1:{server.server_address[1]}/metrics",
            "output": str(root / "out"), "catalog_timeout_seconds": 30, "workers": workers,
        }

    def relay(self, value):
        (self.root / "relay.json").write_text(json.dumps(value))

    def scenario(self, **values):
        (self.root / "scenario.json").write_text(json.dumps(values))

    def start(self, *only):
        (self.root / "config.json").write_text(json.dumps(self.config))
        argv = [sys.executable, str(DRIVER), "--config", str(self.root / "config.json")]
        environment = dict(os.environ, FAKE_ROOT=str(self.root), HYDRA_EVAL_POLL_SECONDS="0.05")
        return subprocess.Popen(argv + (["--only", *only] if only else []), env=environment,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

    def drive(self, *only):
        child = self.start(*only)
        _, errors = child.communicate(timeout=60)
        return child.returncode, errors

    def read(self, relative):
        return json.loads((self.root / "out" / relative).read_text())

    def assert_stopped(self):
        for path in self.root.glob("pid.*"):
            with self.assertRaises(ProcessLookupError, msg=path.name):
                os.kill(int(path.read_text()), 0)

    def test_happy_path(self):
        status, errors = self.drive()
        self.assertEqual(status, 0, errors)
        manifest = self.read("transfer.json")
        self.assertEqual((manifest["version"], len(manifest["catalogs"])), (1, 4))
        first = manifest["catalogs"][0]
        sample = (self.root / "out" / first["before"]["file"]).read_bytes()
        self.assertEqual(first["before"]["artifact"]["size"], len(sample))
        self.assertIn(b"_sent_total 1000\n", sample)
        self.assertEqual(first["after"]["file"], "seed-42-0/after.prom")
        times = self.read("seed-43-1/complete.json")
        self.assertLessEqual(times["started_utc"], times["ended_utc"])
        self.assertGreater(times["served_seconds"], 0)
        mode = (self.root / "out" / "seed-42-0" / "before.prom").stat().st_mode
        self.assertEqual(stat.S_IMODE(mode), 0o600)
        calls = (self.root / "calls").read_text()
        self.assertIn("inference evaluation develop init", calls)
        self.assertIn("--path-policy relay-only", calls)
        self.assert_stopped()
        # A second run skips every catalog and keeps the manifest.
        before = (self.root / "out" / "transfer.json").read_bytes()
        status, errors = self.drive()
        self.assertEqual(status, 0, errors)
        self.assertEqual(errors.count("already complete"), 4)
        self.assertEqual((self.root / "out" / "transfer.json").read_bytes(), before)

    def test_resume_keeps_the_original_before_sample(self):
        self.scenario(exit_early=["w1", "seed-42-0"])
        self.assertEqual(self.drive()[0], 1)
        original = (self.root / "out" / "seed-42-0" / "before.prom").read_bytes()
        self.relay(1500)
        self.scenario()
        status, errors = self.drive()
        self.assertEqual(status, 0, errors)
        self.assertEqual((self.root / "out" / "seed-42-0" / "before.prom").read_bytes(), original)
        self.assertEqual(self.read("seed-42-0/complete.json")["attempts"], 2)
        self.assertEqual(len(self.read("transfer.json")["catalogs"]), 4)
        calls = (self.root / "calls").read_text()
        self.assertEqual(calls.count("develop init"), 4)

    def test_missing_model_fails_before_sampling(self):
        (self.root / "cache" / ("d" * 64)).unlink()
        status, errors = self.drive()
        self.assertEqual(status, 1)
        self.assertIn("missing in the cache of w1", errors)
        self.assertFalse((self.root / "out" / "seed-42-0" / "before.prom").exists())
        self.assertNotIn("serve-coordinator", (self.root / "calls").read_text())

    def test_early_worker_exit_cleans_up_and_keeps_evidence(self):
        self.scenario(exit_early=["w3", "seed-42-0"])
        stopped = self.root / "stopped"
        self.config["workers"][0]["stop"] = ["touch", str(stopped) + "-{catalog}"]
        status, errors = self.drive()
        self.assertEqual(status, 1)
        self.assertIn("w3 exited early with status 3", errors)
        self.assertTrue(Path(str(stopped) + "-seed-42-0").exists())
        self.assertTrue((self.root / "coordinators" / "seed-42-0" / "state.json").exists())
        self.assertFalse((self.root / "out" / "seed-42-0" / "after.prom").exists())
        self.assertEqual(self.read("seed-42-0/attempt-1.json")["outcome"], "failed")
        self.assert_stopped()

    def test_time_limit(self):
        self.scenario(hang="seed-42-0")
        self.config["catalog_timeout_seconds"] = 1
        status, errors = self.drive()
        self.assertEqual(status, 1)
        self.assertIn("time limit reached", errors)
        self.assert_stopped()

    def test_interrupt_stops_everything(self):
        self.scenario(hang="seed-42-0")
        child = self.start()
        deadline = time.monotonic() + 20
        while len(list(self.root.glob("pid.*"))) < 4 or \
                any(not p.read_text() for p in self.root.glob("pid.*")):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.02)
        child.send_signal(signal.SIGINT)
        _, errors = child.communicate(timeout=30)
        self.assertEqual(child.returncode, 130, errors)
        self.assert_stopped()

    def test_pending_outbox_delays_the_stop(self):
        self.scenario(pending_seconds=1.5)
        status, errors = self.drive("seed-42-0")
        self.assertEqual(status, 0, errors)
        drained = float((self.root / "drained-w2-seed-42-0").read_text())
        after = (self.root / "out" / "seed-42-0" / "after.prom").stat().st_mtime
        self.assertGreaterEqual(after, drained - 0.05)
        self.assertFalse((self.root / "out" / "transfer.json").exists())

    def test_wrong_state_path_is_not_read_as_drained(self):
        self.config["workers"][0]["state"] = ["true"]
        status, errors = self.drive("seed-42-0")
        self.assertEqual(status, 1)
        self.assertIn("state of w1 is empty but it signed results", errors)
        self.assertFalse((self.root / "out" / "seed-42-0" / "after.prom").exists())
        self.assert_stopped()

    def test_relay_restart_between_attempts_invalidates_the_window(self):
        self.scenario(exit_early=["w1", "seed-42-0"])
        self.assertEqual(self.drive()[0], 1)
        self.relay(5)
        self.scenario()
        status, errors = self.drive()
        self.assertEqual(status, 0, errors)
        self.assertIn("went backwards", self.read("seed-42-0/invalid-window.json")["reason"])
        # Only the window that spans the restart is left out.
        self.assertEqual(len(self.read("transfer.json")["catalogs"]), 3)

    def test_relay_restart_between_catalogs_omits_decreasing_windows(self):
        self.assertEqual(self.drive("seed-42-0")[0], 0)
        self.relay(5)
        status, errors = self.drive()
        self.assertEqual(status, 0, errors)
        self.assertEqual(len(self.read("transfer.json")["catalogs"]), 1)

    def test_out_of_order_is_refused(self):
        status, errors = self.drive("seed-42-1")
        self.assertEqual(status, 1)
        self.assertIn("seed-42-0 is not complete", errors)
        self.assertFalse((self.root / "calls").exists())

    def test_strict_config(self):
        good = json.dumps(self.config)
        for change, expected in [
            (lambda c: c.update(extra=1), "unknown fields ['extra']"),
            (lambda c: c.pop("metrics_url"), "missing fields ['metrics_url']"),
            (lambda c: c["transport"].pop("path_policy"), "missing fields ['path_policy']"),
            (lambda c: c["transport"].update(path_policy="default"), "relay-only or any"),
            (lambda c: c["workers"].pop(), "exactly three"),
            (lambda c: c["workers"][0].update(shell=True), "unknown fields ['shell']"),
            (lambda c: c["workers"][0].update(start="hydra work-remote"), "list of strings"),
            (lambda c: c["workers"][1].update(public_key="aa"), "must differ"),
            (lambda c: c.update(catalog_timeout_seconds=0), "must be positive"),
        ]:
            self.config = json.loads(good)
            change(self.config)
            status, errors = self.drive()
            self.assertEqual(status, 1, expected)
            self.assertIn(expected, errors)
        self.assertFalse((self.root / "out").exists())


if __name__ == "__main__":
    unittest.main()
