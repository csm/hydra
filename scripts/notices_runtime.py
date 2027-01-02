"""Notices for the code in the static Linux binaries that Cargo's graph does not list.

scripts/cross-build passes the result of collect_runtime to scripts/notices. The list of
components comes from link maps of all six binaries. docs/cross-build.md records the
evidence. A change of rustc, zig, or cargo-zigbuild can change what the linker uses, so
collect_runtime refuses a version that nobody reviewed.
"""

import hashlib
import html.parser
import json
import os
from pathlib import Path
import re
import subprocess


ROOT = Path(__file__).resolve().parent.parent
PINS = ROOT / "infra" / "notices-runtime"

REVIEWED = {
    "rustc_release": "1.97.1",
    "rustc_commit": "8bab26f4f68e0e26f0bb7960be334d5b520ea452",
    "zig_version": "0.11.0",
    "zigbuild_version": "0.24.1",
    "musl_version": "1.2.4",
}
TRIPLES = ("x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl")
# The llvm-project commit of the rustc release. compiler-builtins compiles C from it.
LLVM_COMMIT = "dcc3606807c989700e0ac1cac18c31741bcd40d9"
COMPILER_BUILTINS = "0.1.160"
RUST_LIBRARY = f"https://github.com/rust-lang/rust/tree/{REVIEWED['rustc_commit']}/library"

# Crates from crates.io that the prebuilt standard library links.
# COPYRIGHT-library.html has a section for each of these.
STD_CRATES_IN_HTML = (
    ("gimli", "0.32.3", "MIT OR Apache-2.0"),
    ("hashbrown", "0.17.1", "MIT OR Apache-2.0"),
    ("libc", "0.2.185", "MIT OR Apache-2.0"),
    ("rustc-demangle", "0.1.27", "MIT OR Apache-2.0"),
)
# The standard library links these too, but COPYRIGHT-library.html leaves them out.
# Their license files are pinned in infra/notices-runtime/.
STD_CRATES_PINNED = (
    ("addr2line", "0.25.1", "Apache-2.0 OR MIT"),
    ("adler2", "2.0.1", "0BSD OR MIT OR Apache-2.0"),
    ("memchr", "2.7.6", "Unlicense OR MIT"),
    ("miniz_oxide", "0.8.9", "MIT OR Zlib OR Apache-2.0"),
    ("object", "0.37.3", "Apache-2.0 OR MIT"),
)

BLOCK_TAGS = frozenset(
    "html head title body h1 h2 h3 h4 h5 h6 p div ul ol li details summary pre br table tr".split()
)


class RuntimeNoticesError(Exception):
    """The runtime notices cannot be collected."""


def normalize(text):
    return text.replace("\r\n", "\n").replace("\r", "\n")


class _TextExtractor(html.parser.HTMLParser):
    """Turn HTML into plain text. Keep the content of <pre> as it is."""

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.chunks = []
        self.breaks = 0
        self.space = False
        self.pre = False
        self.pre_start = False
        self.links = []

    def emit(self, text):
        if self.chunks:
            if self.breaks:
                tail = self.chunks[-1]
                have = len(tail) - len(tail.rstrip("\n"))
                self.chunks.append("\n" * max(0, self.breaks - have))
            elif self.space and not self.chunks[-1].endswith(("\n", " ")):
                self.chunks.append(" ")
        self.breaks = 0
        self.space = False
        self.chunks.append(text)

    def handle_starttag(self, tag, attrs):
        if tag in BLOCK_TAGS:
            self.breaks = max(self.breaks, 2 if tag in ("h1", "h2", "h3", "h4", "p", "div", "pre") else 1)
        if tag == "pre":
            self.pre = self.pre_start = True
        elif tag == "a":
            self.links.append((dict(attrs).get("href") or "", len(self.chunks)))

    def handle_endtag(self, tag):
        if tag == "pre":
            self.pre = False
        elif tag == "a" and self.links:
            href, start = self.links.pop()
            shown = "".join(self.chunks[start:]).strip()
            if href.startswith(("http://", "https://")) and shown != href:
                self.space = True
                self.emit(f"<{href}>")
        if tag in BLOCK_TAGS:
            self.breaks = max(self.breaks, 2 if tag in ("h1", "h2", "h3", "h4", "p", "div", "pre") else 1)

    def handle_data(self, data):
        if self.pre:
            if self.pre_start:
                data = data.removeprefix("\n")
                self.pre_start = False
            if data:
                self.emit(data)
            return
        words = data.split()
        if data[:1].isspace():
            self.space = True
        if words:
            self.emit(" ".join(words))
            self.space = data[-1:].isspace()


def html_to_text(source):
    parser = _TextExtractor()
    parser.feed(normalize(source))
    parser.close()
    return "".join(parser.chunks).rstrip("\n") + "\n"


def crate_section(source, name, version):
    """Return the text of one out-of-tree crate in COPYRIGHT-library.html."""
    found = [part for part in re.split(r"(?=<h3>)", source)
             if re.match(rf"<h3>[^<]*\s{re.escape(name)}-{re.escape(version)}\s*</h3>", part)]
    if len(found) != 1:
        raise RuntimeNoticesError(
            f"COPYRIGHT-library.html has no single section for {name} {version}. Review the standard library crates."
        )
    return html_to_text(found[0])


def comment_headers(directory, suffixes):
    """Return the comments under directory that state a copyright or a permission.

    Each distinct comment appears once, after the list of files that hold it.
    """
    blocks = {}
    for path in sorted(Path(directory).rglob("*")):
        if path.suffix not in suffixes or not path.is_file():
            continue
        source = normalize(path.read_text(encoding="utf-8", errors="replace"))
        found = re.findall(r"/\*.*?\*/", source, re.S)
        rest = re.sub(r"/\*.*?\*/", "\n", source, flags=re.S)
        found += re.findall(r"(?:^[ \t]*//.*(?:\n|$))+", rest, re.M)
        for block in found:
            if re.search(r"copyright|permission", block, re.I):
                names = blocks.setdefault(block.rstrip(), [])
                name = path.relative_to(directory).as_posix()
                if name not in names:
                    names.append(name)
    entries = sorted(blocks.items(), key=lambda item: item[1])
    return "".join(f"Files: {', '.join(names)}\n{block}\n\n" for block, names in entries)


def _read(path, what):
    try:
        return normalize(Path(path).read_bytes().decode("utf-8"))
    except (OSError, UnicodeError) as error:
        reason = getattr(error, "strerror", None) or "it is not UTF-8 text"
        raise RuntimeNoticesError(f"Cannot read {what}: {reason}.") from None


def _command(command):
    try:
        return subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True, timeout=60).stdout
    except (OSError, subprocess.SubprocessError) as error:
        raise RuntimeNoticesError(f"{command[0]} failed: {getattr(error, 'stderr', None) or error}") from None


def detect_toolchain():
    """Describe the installed toolchain that cargo zigbuild uses."""
    zig = os.environ.get("CARGO_ZIGBUILD_ZIG_PATH", "zig")
    rustc = dict(line.split(": ", 1) for line in _command(["rustc", "-vV"]).splitlines() if ": " in line)
    # zig 0.11 prints JSON here. Match the one field so that a later format also works.
    zig_lib = re.search(r'\blib_dir"?\s*[:=]\s*"([^"]+)"', _command([zig, "env"]))
    if not zig_lib:
        raise RuntimeNoticesError("zig env does not report lib_dir.")
    zigbuild = _command(["cargo-zigbuild", "--version"]).split()
    return {
        "rustc_release": rustc.get("release", ""),
        "rustc_commit": rustc.get("commit-hash", ""),
        "zig_version": _command([zig, "version"]).strip(),
        "zigbuild_version": zigbuild[-1] if zigbuild else "",
        "sysroot": _command(["rustc", "--print", "sysroot"]).strip(),
        "zig_lib": zig_lib.group(1),
    }


def check_toolchain(toolchain):
    labels = {"rustc_release": "rustc", "rustc_commit": "rustc commit", "zig_version": "zig",
              "zigbuild_version": "cargo-zigbuild"}
    for key, label in labels.items():
        if toolchain[key] != REVIEWED[key]:
            raise RuntimeNoticesError(
                f"{label} is {toolchain[key] or 'unknown'}, but the notices were reviewed for {REVIEWED[key]}. "
                "Review the link map and update scripts/notices_runtime.py. See docs/cross-build.md."
            )


def load_pins(directory):
    """Return {relative path: text} for the pinned files after a SHA-256 check."""
    try:
        recorded = json.loads(_read(Path(directory) / "pins.json", "infra/notices-runtime/pins.json"))["files"]
    except (ValueError, KeyError, TypeError):
        raise RuntimeNoticesError("infra/notices-runtime/pins.json is not valid.") from None
    texts = {}
    for name, entry in recorded.items():
        label = f"infra/notices-runtime/{name}"
        text = _read(Path(directory) / name, label)
        if hashlib.sha256((Path(directory) / name).read_bytes()).hexdigest() != entry["sha256"]:
            raise RuntimeNoticesError(f"{label} does not match the SHA-256 in pins.json.")
        texts[name] = text
    return texts


def _pinned(pins, prefix):
    texts = [{"path": f"notices-runtime/{name}", "text": text}
             for name, text in sorted(pins.items()) if name.startswith(prefix + "/")]
    if not texts:
        raise RuntimeNoticesError(f"infra/notices-runtime/pins.json lists no files for {prefix}.")
    return texts


def _component(name, version, license_expression, source, texts):
    return {"name": name, "version": version, "license": license_expression, "source": source, "texts": texts}


def collect_runtime(triple, *, toolchain=None, pins_dir=PINS):
    """Return the runtime components that are linked into a binary for triple."""
    if triple not in TRIPLES:
        raise RuntimeNoticesError(f"The runtime components of {triple} were not reviewed.")
    toolchain = toolchain or detect_toolchain()
    check_toolchain(toolchain)
    pins = load_pins(pins_dir)
    docs = Path(toolchain["sysroot"]) / "share" / "doc" / "rust"
    zig_lib = Path(toolchain["zig_lib"])
    musl = zig_lib / "libc" / "musl"

    copyright_html = _read(docs / "COPYRIGHT-library.html", "share/doc/rust/COPYRIGHT-library.html")
    rust_texts = [{"path": "rust/COPYRIGHT-library.txt", "text": html_to_text(copyright_html)}]
    for name in ("Apache-2.0", "MIT", "Unicode-3.0"):
        rust_texts.append({"path": f"rust/licenses/{name}.txt",
                           "text": _read(docs / "licenses" / f"{name}.txt", f"share/doc/rust/licenses/{name}.txt")})
    components = [_component("rust-std", REVIEWED["rustc_release"], "(MIT OR Apache-2.0) AND Unicode-3.0",
                             RUST_LIBRARY, rust_texts)]
    for name, version, expression in STD_CRATES_IN_HTML:
        components.append(_component(
            f"rust-std/{name}", version, expression, f"https://crates.io/crates/{name}/{version}",
            [{"path": f"rust/COPYRIGHT-library/{name}-{version}.txt",
              "text": crate_section(copyright_html, name, version)}]))
    for name, version, expression in STD_CRATES_PINNED:
        components.append(_component(
            f"rust-std/{name}", version, expression, f"https://crates.io/crates/{name}/{version}",
            _pinned(pins, f"{name}-{version}")))
    components.append(_component(
        "compiler-builtins", COMPILER_BUILTINS, "MIT AND Apache-2.0 WITH LLVM-exception AND (MIT OR Apache-2.0)",
        f"{RUST_LIBRARY}/compiler-builtins", _pinned(pins, f"compiler-builtins-{COMPILER_BUILTINS}")))
    if triple.startswith("aarch64"):
        # The aarch64 compiler-builtins holds C and assembly from LLVM compiler-rt.
        components.append(_component(
            "compiler-rt", LLVM_COMMIT[:12], "Apache-2.0 WITH LLVM-exception",
            f"https://github.com/rust-lang/llvm-project/tree/{LLVM_COMMIT}/compiler-rt",
            _pinned(pins, "compiler-rt")))

    version = re.search(r'"([^"]+)"', _read(musl / "src" / "internal" / "version.h", "the zig musl version.h"))
    if not version or version.group(1) != REVIEWED["musl_version"]:
        raise RuntimeNoticesError(f"The musl version in zig is not {REVIEWED['musl_version']}. Review the notices.")
    headers = comment_headers(musl / "src", (".c", ".h", ".s", ".S"))
    if not headers:
        raise RuntimeNoticesError("The zig musl sources have no copyright comments.")
    components.append(_component(
        "musl", REVIEWED["musl_version"], "MIT",
        f"musl libc and crt objects that zig {REVIEWED['zig_version']} builds from lib/zig/libc/musl. "
        "Upstream https://musl.libc.org/",
        [{"path": "zig/libc/musl/COPYRIGHT", "text": _read(musl / "COPYRIGHT", "the zig musl COPYRIGHT")},
         {"path": "zig/libc/musl/source-copyright-comments.txt", "text": headers}]))
    components.append(_component(
        "libunwind", f"zig-{REVIEWED['zig_version']}", "Apache-2.0 WITH LLVM-exception",
        f"LLVM libunwind that zig {REVIEWED['zig_version']} builds from lib/zig/libunwind",
        [{"path": "zig/libunwind/LICENSE.TXT",
          "text": _read(zig_lib / "libunwind" / "LICENSE.TXT", "the zig libunwind LICENSE.TXT")}]))
    return components
