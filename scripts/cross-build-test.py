#!/usr/bin/env python3
"""Unit tests for scripts/cross-build and scripts/notices_runtime.py. They run no real build."""
import argparse
import contextlib
import hashlib
import importlib.machinery
import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.dont_write_bytecode = True


def load_module(name, filename):
    loader = importlib.machinery.SourceFileLoader(name, str(Path(__file__).with_name(filename)))
    spec = importlib.util.spec_from_loader(name, loader)
    mod = importlib.util.module_from_spec(spec)
    loader.exec_module(mod)
    return mod


cb = load_module("cross_build_mod", "cross-build")
rt = load_module("notices_runtime_mod", "notices_runtime.py")

X86 = "x86_64-unknown-linux-musl"
ARM = "aarch64-unknown-linux-musl"


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def copyright_html():
    sections = "".join(
        f"<h3>\U0001f4e6 {name}-{version}</h3>\n<p><b>License:</b> MIT</p>\n"
        f"<details><summary><code>LICENSE-MIT</code></summary><pre>\nCopyright (c) {name} authors\n</pre></details>\n"
        for name, version, _ in rt.STD_CRATES_IN_HTML
    )
    return f"<html><body><h1>Notices</h1><p><b>Copyright:</b> The Rust Project</p>\n{sections}</body></html>\n"


def make_toolchain(root):
    docs = root / "sysroot" / "share" / "doc" / "rust"
    write(docs / "COPYRIGHT-library.html", copyright_html())
    for name in ("Apache-2.0", "MIT", "Unicode-3.0"):
        write(docs / "licenses" / f"{name}.txt", f"{name} text\n")
    musl = root / "zig" / "libc" / "musl"
    write(musl / "COPYRIGHT", "musl COPYRIGHT\n")
    write(musl / "src" / "internal" / "version.h", f'#define VERSION "{rt.REVIEWED["musl_version"]}"\n')
    write(musl / "src" / "math" / "pow.c", "/*\n * Copyright (c) 2018, Arm Limited.\n */\nint x;\n")
    write(root / "zig" / "libunwind" / "LICENSE.TXT", "libunwind license\n")
    return {**{key: value for key, value in rt.REVIEWED.items() if key != "musl_version"},
            "sysroot": str(root / "sysroot"), "zig_lib": str(root / "zig")}


class RuntimeTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.toolchain = make_toolchain(self.root)

    def collect(self, triple=X86, **kwargs):
        return rt.collect_runtime(triple, toolchain=self.toolchain, **kwargs)

    def test_components(self):
        components = self.collect()
        names = [part["name"] for part in components]
        self.assertIn("rust-std", names)
        self.assertIn("musl", names)
        self.assertIn("libunwind", names)
        self.assertIn("compiler-builtins", names)
        self.assertNotIn("compiler-rt", names)
        for name, _, _ in (*rt.STD_CRATES_IN_HTML, *rt.STD_CRATES_PINNED):
            self.assertIn(f"rust-std/{name}", names)
        for part in components:
            self.assertEqual(set(part), {"name", "version", "license", "source", "texts"})
            self.assertTrue(part["texts"], part["name"])
            self.assertFalse(part["source"].startswith("/"))
            for entry in part["texts"]:
                self.assertFalse(entry["path"].startswith("/"))
                self.assertTrue(entry["text"].strip())
        musl = next(part for part in components if part["name"] == "musl")
        self.assertIn("Arm Limited", musl["texts"][1]["text"])

    def test_aarch64_adds_compiler_rt(self):
        self.assertIn("compiler-rt", [part["name"] for part in self.collect(ARM)])

    def test_unreviewed_target(self):
        with self.assertRaisesRegex(rt.RuntimeNoticesError, "not reviewed"):
            self.collect("riscv64gc-unknown-linux-musl")

    def test_wrong_versions(self):
        for key in ("rustc_release", "rustc_commit", "zig_version", "zigbuild_version"):
            with self.subTest(key=key):
                changed = {**self.toolchain, key: "9.9.9"}
                with self.assertRaisesRegex(rt.RuntimeNoticesError, "9.9.9.*reviewed"):
                    rt.collect_runtime(X86, toolchain=changed)

    def test_wrong_musl_version(self):
        write(self.root / "zig/libc/musl/src/internal/version.h", '#define VERSION "1.2.9"\n')
        with self.assertRaisesRegex(rt.RuntimeNoticesError, "musl version"):
            self.collect()

    def test_missing_toolchain_files(self):
        for relative in ("sysroot/share/doc/rust/COPYRIGHT-library.html", "sysroot/share/doc/rust/licenses/MIT.txt",
                         "zig/libc/musl/COPYRIGHT", "zig/libc/musl/src/internal/version.h",
                         "zig/libunwind/LICENSE.TXT"):
            with self.subTest(relative=relative):
                path = self.root / relative
                saved = path.read_bytes()
                path.unlink()
                with self.assertRaisesRegex(rt.RuntimeNoticesError, "Cannot read"):
                    self.collect()
                path.write_bytes(saved)

    def test_missing_crate_section(self):
        path = self.root / "sysroot/share/doc/rust/COPYRIGHT-library.html"
        write(path, copyright_html().replace("gimli-0.32.3", "gimli-0.33.0"))
        with self.assertRaisesRegex(rt.RuntimeNoticesError, "gimli 0.32.3"):
            self.collect()

    def test_changed_and_missing_pin(self):
        pins = self.root / "pins"
        write(pins / "compiler-rt" / "LICENSE.TXT", "changed\n")
        write(pins / "pins.json", json.dumps({"files": {"compiler-rt/LICENSE.TXT": {"sha256": "0" * 64}}}))
        with self.assertRaisesRegex(rt.RuntimeNoticesError, "SHA-256"):
            self.collect(pins_dir=pins)
        (pins / "compiler-rt" / "LICENSE.TXT").unlink()
        with self.assertRaisesRegex(rt.RuntimeNoticesError, "Cannot read"):
            self.collect(pins_dir=pins)

    def test_repository_pins(self):
        pins = rt.load_pins(rt.PINS)
        on_disk = {path.relative_to(rt.PINS).as_posix() for path in rt.PINS.rglob("*") if path.is_file()}
        self.assertEqual(set(pins) | {"pins.json"}, on_disk)
        self.assertIn("Alexei Sibidanov", pins[f"compiler-builtins-{rt.COMPILER_BUILTINS}/libm-source-headers.txt"])

    def test_comment_headers_keeps_each_comment_once(self):
        source = self.root / "source"
        write(source / "a.c", "/* Copyright A */\nint a;\n")
        write(source / "b.c", "/* Copyright A */\nint b;\n")
        write(source / "c.rs", "// Copyright C\n// Permission granted\nfn c() {}\n")
        write(source / "d.c", "/* no notice */\n")
        text = rt.comment_headers(source, (".c", ".rs"))
        self.assertEqual(text.count("Copyright A"), 1)
        self.assertIn("Files: a.c, b.c", text)
        self.assertIn("// Copyright C\n// Permission granted", text)
        self.assertNotIn("no notice", text)


class HtmlTests(unittest.TestCase):
    PRE = "Copyright (c) 2014 Alex &lt;a@example.org&gt;\n\n    Indented   text &#34;quoted&#34;\n"

    def test_keeps_pre_content_and_copyright_lines(self):
        text = rt.html_to_text(
            "<div><p>\n  <b>Copyright:</b>\n  2019 The Crossbeam Project Developers</p>\n"
            "<p><b>Copyright:</b> 1991-2024 Unicode, Inc</p></div>\n"
            f"<details><summary><code>LICENSE-MIT</code></summary>\n<pre>\n{self.PRE}</pre></details>")
        self.assertIn("Copyright: 2019 The Crossbeam Project Developers\n", text)
        self.assertIn("Copyright: 1991-2024 Unicode, Inc\n", text)
        self.assertIn("LICENSE-MIT\n", text)
        self.assertIn('Copyright (c) 2014 Alex <a@example.org>\n\n    Indented   text "quoted"\n', text)
        self.assertNotIn("<pre>", text)
        self.assertNotIn("<b>", text)

    def test_keeps_link_target(self):
        text = rt.html_to_text('<p>The <a href="https://example.org/l">MIT</a> license.</p>')
        self.assertEqual(text, "The MIT <https://example.org/l> license.\n")

    def test_installed_toolchain_html_loses_nothing(self):
        try:
            sysroot = rt.detect_toolchain()["sysroot"]
            source = (Path(sysroot) / "share/doc/rust/COPYRIGHT-library.html").read_text(encoding="utf-8")
        except (rt.RuntimeNoticesError, OSError):
            self.skipTest("the Rust toolchain documents are not installed")
        import html
        import re
        text = rt.html_to_text(source)
        for block in re.findall(r"<pre>(.*?)</pre>", source, re.S):
            self.assertIn(html.unescape(block).removeprefix("\n"), text)
        position = 0
        for word in html.unescape(re.sub(r"<[^>]*>", " ", source)).split():
            position = text.find(word, position)
            self.assertGreaterEqual(position, 0, word)
            position += len(word)


class PackageTests(unittest.TestCase):
    def test_parse_package_id(self):
        cases = {
            "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.228": ("serde", "1.0.228"),
            "registry+https://github.com/rust-lang/crates.io-index#wasip2@1.0.1+wasi-0.2.4":
                ("wasip2", "1.0.1+wasi-0.2.4"),
            "path+file:///src/hydra#0.1.0": ("hydra", "0.1.0"),
            "path+file:///src/hydra/crates/network#hydra-network@0.1.0": ("hydra-network", "0.1.0"),
            "path+file:///src/cross/iroh-relay-1.7.0#iroh-relay@1.7.0": ("iroh-relay", "1.7.0"),
            "git+https://github.com/example/tool?rev=abc#2.0.0-rc.1": ("tool", "2.0.0-rc.1"),
        }
        for package_id, expected in cases.items():
            with self.subTest(package_id=package_id):
                self.assertEqual(cb.parse_package_id(package_id), expected)
        for bad in ("serde 1.0.0", "path+file:///src/hydra#name", ""):
            with self.subTest(bad=bad), self.assertRaises(cb.CrossBuildError):
                cb.parse_package_id(bad)

    def test_compiled_packages(self):
        messages = [
            {"reason": "compiler-artifact", "package_id": "registry+x#a@1.0.0", "fresh": True},
            {"reason": "build-script-executed", "package_id": "registry+x#b@2.0.0"},
            {"reason": "compiler-message", "package_id": "registry+x#c@3.0.0"},
            {"reason": "build-finished", "success": True},
        ]
        output = "\n".join(["noise", *(json.dumps(message) for message in messages)])
        self.assertEqual(cb.compiled_packages(output), {("a", "1.0.0"), ("b", "2.0.0")})
        with self.assertRaisesRegex(cb.CrossBuildError, "no compiled packages"):
            cb.compiled_packages("")

    def test_cxx_library_needs_review(self):
        message = {"reason": "build-script-executed", "package_id": "registry+x#a@1.0.0",
                   "linked_libs": ["static=a_core"]}
        self.assertEqual(cb.compiled_packages(json.dumps(message)), {("a", "1.0.0")})
        for library in ("stdc++", "static=c++", "dylib=c++abi"):
            message["linked_libs"] = [library]
            with self.subTest(library=library), self.assertRaisesRegex(cb.CrossBuildError, "C\+\+ library"):
                cb.compiled_packages(json.dumps(message))

    def test_cargo_build_asks_for_messages_and_shows_errors(self):
        message = json.dumps({"reason": "compiler-artifact", "package_id": "registry+x#a@1.0.0"})
        with mock.patch.object(cb, "run", return_value=message) as run:
            self.assertEqual(cb.cargo_build(["cargo", "zigbuild"], cb.ROOT), {("a", "1.0.0")})
        self.assertEqual(run.call_args.args[0][-1], "--message-format=json-render-diagnostics")
        self.assertTrue(run.call_args.kwargs["show_stderr"])

    def test_check_inventory(self):
        cb.check_inventory("hydra", {("a", "1.0.0")}, [["a", "1.0.0"], ["b", "1.0.0"]])
        with self.assertRaisesRegex(cb.CrossBuildError, "hydra miss compiled packages: a 2.0.0"):
            cb.check_inventory("hydra", {("a", "2.0.0")}, [["a", "1.0.0"]])


class FakeNotices:
    class NoticesError(Exception):
        pass

    def __init__(self, packages=(("a", "1.0.0"),), content="notices\n", error=None):
        self.packages, self.content, self.error = packages, content, error

    def generate(self, *, binary, out_dir, **kwargs):
        if self.error:
            raise self.NoticesError(self.error)
        result = {"packages": [list(package) for package in self.packages]}
        for key, suffix in cb.NOTICES_SUFFIXES.items():
            (out_dir / (binary + suffix)).write_text(self.content)
            result[key] = {"file": binary + suffix, "sha256": sha256_bytes(self.content.encode())}
        return result


class BuildNoticesTests(unittest.TestCase):
    def build(self, notices, compiled=frozenset({("a", "1.0.0")})):
        with tempfile.TemporaryDirectory() as tmp:
            return cb.build_notices(notices, "hydra", cb.ROOT, [], X86, Path(tmp), [], False, set(compiled))

    def test_entries(self):
        entries = self.build(FakeNotices())
        self.assertEqual(entries["notices"]["file"], "hydra.THIRD-PARTY-NOTICES.txt")
        self.assertEqual(entries["inventory"]["file"], "hydra.licenses.json")

    def test_failures(self):
        with self.assertRaisesRegex(cb.CrossBuildError, "no license texts"):
            self.build(FakeNotices(error="no license texts"))
        with self.assertRaisesRegex(cb.CrossBuildError, "miss compiled packages"):
            self.build(FakeNotices(), compiled={("b", "1.0.0")})
        with self.assertRaisesRegex(cb.CrossBuildError, "local path"):
            self.build(FakeNotices(content=f"source {Path.home()}/x\n"))


class DistTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.out = Path(temporary.name) / "arm64"
        self.out.mkdir()
        patcher = mock.patch.object(cb, "DIST", Path(temporary.name))
        patcher.start()
        self.addCleanup(patcher.stop)
        binaries = {}
        for name in cb.BINARIES:
            binaries[name] = {"sha256": self.stage(name)}
            for key, suffix in cb.NOTICES_SUFFIXES.items():
                binaries[name][key] = {"file": name + suffix, "sha256": self.stage(name + suffix)}
        self.manifest = {"format": cb.MANIFEST_FORMAT, "binaries": binaries}
        self.save()

    def stage(self, name):
        data = f"content of {name}".encode()
        (self.out / name).write_bytes(data)
        return sha256_bytes(data)

    def save(self):
        (self.out / "manifest.json").write_text(json.dumps(self.manifest))

    def names(self):
        return [*(name + suffix for name in cb.BINARIES for suffix in ("", *cb.NOTICES_SUFFIXES.values()))]

    def test_valid_manifest(self):
        self.assertEqual(cb.read_manifest("arm64"), self.manifest)
        lines = cb.checksum_lines(self.manifest).splitlines()
        self.assertEqual([line.split("  ")[1] for line in lines], self.names())

    def test_old_manifest(self):
        del self.manifest["format"]
        for entry in self.manifest["binaries"].values():
            del entry["notices"], entry["inventory"]
        self.save()
        with self.assertRaisesRegex(cb.CrossBuildError, "old format.*build --arch arm64 again"):
            cb.read_manifest("arm64")

    def test_incomplete_and_invalid_manifest(self):
        del self.manifest["binaries"]["hydra"]["inventory"]
        self.save()
        with self.assertRaisesRegex(cb.CrossBuildError, "incomplete"):
            cb.read_manifest("arm64")
        (self.out / "manifest.json").write_text("{")
        with self.assertRaisesRegex(cb.CrossBuildError, "not valid JSON"):
            cb.read_manifest("arm64")

    def test_wrong_file_name(self):
        self.manifest["binaries"]["hydra"]["notices"]["file"] = "../elsewhere"
        self.save()
        with self.assertRaisesRegex(cb.CrossBuildError, "wrong notices file name"):
            cb.read_manifest("arm64")

    def test_changed_and_missing_notices(self):
        for name in ("hydra.THIRD-PARTY-NOTICES.txt", "iroh-relay.licenses.json", "iroh-dns-server"):
            with self.subTest(name=name):
                path = self.out / name
                saved = path.read_bytes()
                path.write_bytes(b"changed")
                with self.assertRaisesRegex(cb.CrossBuildError, "does not match"):
                    cb.read_manifest("arm64")
                path.unlink()
                with self.assertRaisesRegex(cb.CrossBuildError, "is missing"):
                    cb.read_manifest("arm64")
                path.write_bytes(saved)

    def test_push_copies_and_checks_notices(self):
        calls = []

        def fake_run(command, **kwargs):
            calls.append((command, kwargs))
            return ""

        host = mock.Mock()
        host.address.return_value = ("i-1", "192.0.2.1")
        host.ssh_options.return_value = []
        ec2 = mock.Mock(WorkflowError=RuntimeError)
        ec2.TestHost.return_value = host
        args = argparse.Namespace(region="us-west-2", name="test", arch="arm64")
        with mock.patch.object(cb, "run", fake_run), mock.patch.object(cb, "load_script", return_value=ec2), \
                mock.patch.dict(os.environ, {"SSH_AUTH_SOCK": "x"}), contextlib.redirect_stdout(io.StringIO()):
            cb.command_push(args)
        scp = next(command for command, _ in calls if command[0] == "scp")
        copied = [Path(part).name for part in scp[1:-1]]
        self.assertEqual(copied, [*self.names(), "manifest.json"])
        checked = next(kwargs["input"] for _, kwargs in calls if "input" in kwargs).decode()
        self.assertEqual([line.split("  ")[1] for line in checked.splitlines()], self.names())


if __name__ == "__main__":
    unittest.main()
