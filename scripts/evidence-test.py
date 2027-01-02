#!/usr/bin/env python3
"""Unit tests for scripts/evidence."""
import hashlib
import importlib.machinery
import importlib.util
import json
import os
from pathlib import Path
import socket
import stat
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("evidence")


def load_module():
    loader = importlib.machinery.SourceFileLoader("evidence_mod", str(SCRIPT))
    spec = importlib.util.spec_from_loader("evidence_mod", loader)
    mod = importlib.util.module_from_spec(spec)
    loader.exec_module(mod)
    return mod


ev = load_module()


def run_cli(*args):
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        text=True,
        capture_output=True,
        check=False,
    )


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


class EvidenceTests(unittest.TestCase):
    def make_sample(self, root):
        d = Path(root) / "evidence"
        d.mkdir(mode=0o700)
        (d / "b.txt").write_bytes(b"hello world\n")
        (d / "b.txt").chmod(0o644)
        sub = d / "sub"
        sub.mkdir(mode=0o755)
        (sub / "a.bin").write_bytes(b"\x00\x01\x02\x03")
        (sub / "a.bin").chmod(0o640)
        return d

    def test_seal_and_verify_canonical_inventory(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = self.make_sample(tmp)
            seal = run_cli("seal", str(d))
            self.assertEqual(seal.returncode, 0, seal.stderr)
            inv_path = d / "evidence-inventory.json"
            raw = inv_path.read_bytes()
            self.assertTrue(raw.endswith(b"\n"))
            self.assertEqual(seal.stdout.strip(), sha256_bytes(raw))
            expected = {
                "files": [
                    {
                        "path": "b.txt",
                        "sha256": sha256_bytes(b"hello world\n"),
                        "size": 12,
                    },
                    {
                        "path": "sub/a.bin",
                        "sha256": sha256_bytes(b"\x00\x01\x02\x03"),
                        "size": 4,
                    },
                ],
                "version": 1,
            }
            self.assertEqual(
                raw.decode("utf-8"),
                json.dumps(expected, indent=2, sort_keys=True) + "\n",
            )
            verify = run_cli("verify", str(d), "--inventory-sha256", seal.stdout.strip())
            self.assertEqual(verify.returncode, 0, verify.stderr)
            self.assertEqual(verify.stdout.strip(), seal.stdout.strip())

    def test_seal_refuses_existing_inventory(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = self.make_sample(tmp)
            first = run_cli("seal", str(d))
            self.assertEqual(first.returncode, 0, first.stderr)
            second = run_cli("seal", str(d))
            self.assertNotEqual(second.returncode, 0)
            self.assertIn("inventory already exists", second.stderr)

    def test_seal_refuses_target_and_ancestor_target(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "target"
            target.mkdir()
            r1 = run_cli("seal", str(target))
            self.assertNotEqual(r1.returncode, 0)
            self.assertIn("'target' directory", r1.stderr)

            nested = target / "run1"
            nested.mkdir()
            (nested / "x.txt").write_text("x")
            r2 = run_cli("seal", str(nested))
            self.assertNotEqual(r2.returncode, 0)
            self.assertIn("'target' directory", r2.stderr)

    def test_seal_refuses_cachedir_tag_on_dir_and_ancestor(self):
        with tempfile.TemporaryDirectory() as tmp:
            parent = Path(tmp) / "cache"
            parent.mkdir()
            (parent / "CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55\n")
            r1 = run_cli("seal", str(parent))
            self.assertNotEqual(r1.returncode, 0)
            self.assertIn("CACHEDIR.TAG", r1.stderr)

            child = parent / "sub"
            child.mkdir()
            r2 = run_cli("seal", str(child))
            self.assertNotEqual(r2.returncode, 0)
            self.assertIn("CACHEDIR.TAG", r2.stderr)

    def test_seal_refuses_symlink_and_socket(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = self.make_sample(tmp)
            link = d / "link.txt"
            link.symlink_to(d / "b.txt")
            r1 = run_cli("seal", str(d))
            self.assertNotEqual(r1.returncode, 0)
            self.assertIn("non-regular file (symlink) refused: link.txt", r1.stderr)
            link.unlink()

            sock_path = d / "s.sock"
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            try:
                sock.bind(str(sock_path))
                r2 = run_cli("seal", str(d))
                self.assertNotEqual(r2.returncode, 0)
                self.assertIn("non-regular file (socket) refused: s.sock", r2.stderr)
            finally:
                sock.close()
                sock_path.unlink(missing_ok=True)

    def test_seal_refuses_root_symlink(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = self.make_sample(tmp)
            link = Path(tmp) / "ev-link"
            link.symlink_to(d)
            r = run_cli("seal", str(link))
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("directory must not be a symlink", r.stderr)

    def test_seal_and_copy_refuse_private_key_unless_allowed(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = self.make_sample(tmp)
            secret = b"K" * 32
            key = d / "project.key"
            key.write_bytes(secret)
            key.chmod(0o600)

            r_seal = run_cli("seal", str(d))
            self.assertNotEqual(r_seal.returncode, 0)
            self.assertIn("refusing possible private key file", r_seal.stderr)
            self.assertIn("project.key", r_seal.stderr)
            self.assertNotIn("KKKKKKKK", r_seal.stderr)
            self.assertNotIn("KKKKKKKK", r_seal.stdout)

            r_seal_ok = run_cli("seal", "--include-keys", str(d))
            self.assertEqual(r_seal_ok.returncode, 0, r_seal_ok.stderr)

            dest1 = Path(tmp) / "copy1"
            r_copy = run_cli("copy", str(d), str(dest1))
            self.assertNotEqual(r_copy.returncode, 0)
            self.assertIn("refusing possible private key file", r_copy.stderr)
            self.assertIn("project.key", r_copy.stderr)
            self.assertNotIn("KKKKKKKK", r_copy.stderr)
            self.assertFalse(dest1.exists())

            dest2 = Path(tmp) / "copy2"
            r_copy_ok = run_cli("copy", "--include-keys", str(d), str(dest2))
            self.assertEqual(r_copy_ok.returncode, 0, r_copy_ok.stderr)
            self.assertEqual(r_copy_ok.stdout.strip(), r_seal_ok.stdout.strip())
            self.assertEqual(stat.S_IMODE((dest2 / "project.key").lstat().st_mode), 0o600)

    def test_verify_detects_corrupted_resized_missing_and_extra(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = self.make_sample(tmp)
            self.assertEqual(run_cli("seal", str(d)).returncode, 0)

            (d / "b.txt").write_bytes(b"hello worlX\n")
            r_changed = run_cli("verify", str(d))
            self.assertNotEqual(r_changed.returncode, 0)
            self.assertIn("changed: b.txt", r_changed.stderr)

            (d / "b.txt").write_bytes(b"short")
            r_resized = run_cli("verify", str(d))
            self.assertNotEqual(r_resized.returncode, 0)
            self.assertIn("resized: b.txt", r_resized.stderr)
            self.assertIn("changed: b.txt", r_resized.stderr)

            (d / "sub" / "a.bin").unlink()
            r_missing = run_cli("verify", str(d))
            self.assertNotEqual(r_missing.returncode, 0)
            self.assertIn("missing: sub/a.bin", r_missing.stderr)

            (d / "extra.txt").write_text("oops")
            r_extra = run_cli("verify", str(d))
            self.assertNotEqual(r_extra.returncode, 0)
            self.assertIn("extra: extra.txt", r_extra.stderr)

    def test_verify_rejects_wrong_inventory_sha256(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = self.make_sample(tmp)
            seal = run_cli("seal", str(d))
            self.assertEqual(seal.returncode, 0, seal.stderr)
            bad = "0" * 64
            r = run_cli("verify", str(d), "--inventory-sha256", bad)
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("inventory sha256 mismatch", r.stderr)

    def test_verify_rejects_untrusted_inventories(self):
        valid_entry = {"path": "a.txt", "sha256": "a" * 64, "size": 1}
        cases = [
            (
                json.dumps({"version": 2, "files": []}),
                "unsupported inventory version: 2",
            ),
            (
                json.dumps({"version": True, "files": []}),
                "unsupported inventory version: True",
            ),
            (
                json.dumps({"version": 1, "files": [], "extra": 1}),
                "unknown inventory field: extra",
            ),
            (
                json.dumps(
                    {
                        "version": 1,
                        "files": [{**valid_entry, "note": "x"}],
                    }
                ),
                "unknown inventory entry field: note",
            ),
            (
                json.dumps(
                    {
                        "version": 1,
                        "files": [{**valid_entry, "path": "/etc/passwd"}],
                    }
                ),
                "absolute path refused in inventory: /etc/passwd",
            ),
            (
                json.dumps(
                    {
                        "version": 1,
                        "files": [{**valid_entry, "path": "../escape"}],
                    }
                ),
                "parent traversal path refused in inventory: ../escape",
            ),
            (
                json.dumps(
                    {
                        "version": 1,
                        "files": [{**valid_entry, "path": "sub/../a.txt"}],
                    }
                ),
                "parent traversal path refused in inventory: sub/../a.txt",
            ),
            (
                json.dumps({"version": 1, "files": [valid_entry, valid_entry]}),
                "duplicate path in inventory: a.txt",
            ),
            (
                json.dumps(
                    {
                        "version": 1,
                        "files": [
                            {**valid_entry, "path": "b.txt"},
                            {**valid_entry, "path": "a.txt"},
                        ],
                    }
                ),
                "unsorted path in inventory: a.txt",
            ),
            (
                '{"version": 1, "version": 1, "files": []}',
                "duplicate JSON field: version",
            ),
            (
                json.dumps(
                    {
                        "version": 1,
                        "files": [{"path": "evidence-inventory.json", "sha256": "a" * 64, "size": 1}],
                    }
                ),
                "inventory must not list itself: evidence-inventory.json",
            ),
        ]
        for raw_json, expected_msg in cases:
            with self.subTest(expected_msg=expected_msg):
                with tempfile.TemporaryDirectory() as tmp:
                    d = Path(tmp) / "ev"
                    d.mkdir()
                    (d / "evidence-inventory.json").write_text(raw_json, encoding="utf-8")
                    r = run_cli("verify", str(d))
                    self.assertNotEqual(r.returncode, 0)
                    self.assertIn(expected_msg, r.stderr)

    def test_copy_preserves_private_modes_and_checks_dest_refusals(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = self.make_sample(tmp)
            readonly = src / "ro.txt"
            readonly.write_bytes(b"readonly")
            readonly.chmod(0o444)
            execfile = src / "run.sh"
            execfile.write_bytes(b"#!/bin/sh\n")
            execfile.chmod(0o755)

            seal = run_cli("seal", str(src))
            self.assertEqual(seal.returncode, 0, seal.stderr)

            dest = Path(tmp) / "archive"
            r_copy = run_cli("copy", str(src), str(dest))
            self.assertEqual(r_copy.returncode, 0, r_copy.stderr)
            self.assertEqual(r_copy.stdout.strip(), seal.stdout.strip())
            self.assertEqual(stat.S_IMODE(dest.lstat().st_mode), 0o700)
            self.assertEqual(stat.S_IMODE((dest / "sub").lstat().st_mode), 0o700)
            self.assertEqual(stat.S_IMODE((dest / "b.txt").lstat().st_mode), 0o600)
            self.assertEqual(stat.S_IMODE((dest / "sub" / "a.bin").lstat().st_mode), 0o600)
            self.assertEqual(stat.S_IMODE((dest / "ro.txt").lstat().st_mode), 0o400)
            self.assertEqual(stat.S_IMODE((dest / "run.sh").lstat().st_mode), 0o700)

            r_exists = run_cli("copy", str(src), str(dest))
            self.assertNotEqual(r_exists.returncode, 0)
            self.assertIn("destination already exists", r_exists.stderr)

            target = Path(tmp) / "target"
            target.mkdir()
            r_target = run_cli("copy", str(src), str(target / "ev"))
            self.assertNotEqual(r_target.returncode, 0)
            self.assertIn("'target' directory", r_target.stderr)

            tagged = Path(tmp) / "tagged"
            tagged.mkdir()
            (tagged / "CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55\n")
            r_tag = run_cli("copy", str(src), str(tagged / "ev"))
            self.assertNotEqual(r_tag.returncode, 0)
            self.assertIn("CACHEDIR.TAG", r_tag.stderr)

    def test_copy_refuses_destination_inside_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = self.make_sample(tmp)
            self.assertEqual(run_cli("seal", str(src)).returncode, 0)
            for dest in (src / "inner", src / "sub" / "inner"):
                r = run_cli("copy", str(src), str(dest))
                self.assertNotEqual(r.returncode, 0)
                self.assertIn("destination must not be inside the source", r.stderr)
            self.assertEqual(run_cli("verify", str(src)).returncode, 0)

    def test_copy_from_target_to_safe_dest_succeeds(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "target"
            src = target / "old-run"
            src.mkdir(parents=True, mode=0o700)
            data = b"rescued bytes"
            (src / "out.bin").write_bytes(data)
            inv = {
                "version": 1,
                "files": [{"path": "out.bin", "size": len(data), "sha256": sha256_bytes(data)}],
            }
            (src / "evidence-inventory.json").write_bytes(
                (json.dumps(inv, indent=2, sort_keys=True) + "\n").encode("utf-8")
            )
            dest = Path(tmp) / "safe-copy"
            r = run_cli("copy", str(src), str(dest))
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual((dest / "out.bin").read_bytes(), data)

    def test_copy_leaves_no_partial_dest_on_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = self.make_sample(tmp)
            self.assertEqual(run_cli("seal", str(src)).returncode, 0)
            (src / "b.txt").write_bytes(b"corrupted!!!")
            dest = Path(tmp) / "bad-copy"
            r = run_cli("copy", str(src), str(dest))
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("changed: b.txt", r.stderr)
            self.assertFalse(dest.exists())
            siblings = [p.name for p in Path(tmp).iterdir() if p.name.startswith(".bad-copy.copy-")]
            self.assertEqual(siblings, [])

    def test_streaming_chunk_hash(self):
        with tempfile.TemporaryDirectory() as tmp:
            big = Path(tmp) / "big.bin"
            chunk = b"0123456789abcdef" * 65536  # 1 MiB
            expected = hashlib.sha256()
            with big.open("wb") as f:
                for i in range(3):
                    block = chunk[:-1] + bytes([i])
                    f.write(block)
                    expected.update(block)
            size, digest, _ = ev.hash_regular_file(big, "big.bin")
            self.assertEqual(size, 3 * len(chunk))
            self.assertEqual(digest, expected.hexdigest())


if __name__ == "__main__":
    unittest.main()
