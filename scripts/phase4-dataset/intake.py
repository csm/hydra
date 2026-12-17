#!/usr/bin/env python3
"""Offline, pinned Phase 4 intake. See README.md for setup and limits."""

import argparse
import collections
import hashlib
import json
import os
import re
import resource
import signal
import stat
import struct
import subprocess
import sys
import tempfile
import time
import unicodedata
from pathlib import Path

GSM8K_LICENSE = {
    "identifier": "MIT",
    "url": "https://github.com/openai/grade-school-math/blob/"
    "b0bb162abedc65e1fdd8e93ed090fd7598ee68bc/LICENSE",
}
SOURCES = {
    "gsm8k-train": {
        "bytes": 4166206,
        "rows": 7473,
        "sha256": "17f347dc51477c50d4efb83959dbb7c56297aba886e5544ee2aaed3024813465",
        "revision": "b0bb162abedc65e1fdd8e93ed090fd7598ee68bc",
        "license": GSM8K_LICENSE,
    },
    "gsm8k-test": {
        "bytes": 749738,
        "rows": 1319,
        "sha256": "3730d312f6e3440559ace48831e51066acaca737f6eabec99bccb9e4b3c39d14",
        "revision": "b0bb162abedc65e1fdd8e93ed090fd7598ee68bc",
        "license": GSM8K_LICENSE,
    },
    "gsm1k-test": {
        "bytes": 389520,
        "rows": 1205,
        "sha256": "bf7b848f2badbdcb138d6fbc1f246a1902337ce4c00cc079e4f35baf8ed10764",
        "revision": "bc09569d09a614b9b530edc7f076fb214ac10493",
        "license": {
            "status": "unconfirmed for this revision",
            "declared_intent": "MIT",
            "url": "https://papers.nips.cc/paper_files/paper/2024/file/"
            "53384f2090c6a5cac952c598fd67992f-Paper-Datasets_and_Benchmarks_Track.pdf#page=4",
        },
    },
}
SEED = "00" * 31 + "2a"
WHITE = re.compile(
    "[\u0009-\u000d\u0020\u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+"
)
# Bounds exceed the pinned files and observed strings while bounding malformed data.
LIMITS = {
    "address_space_bytes": 4294967296,
    "source_bytes": 5000000,
    "jsonl_record_bytes": 65536,
    "string_utf8_bytes": 32768,
    "arrow_batches": 16,
    "arrow_batch_rows": 1205,
    "arrow_rows": 1205,
    "resident_memory_bytes": 1073741824,
    "wall_seconds": 60,
}


WHEEL_HASHES = {
    "pyarrow-23.0.1-cp314-cp314-macosx_12_0_arm64.whl": "5df1161da23636a70838099d4aaa65142777185cc0cdba4037a18cee7d8db9ca",
    "pyarrow-23.0.1-cp314-cp314-manylinux_2_28_aarch64.whl": "0b95a3994f015be13c63148fef8832e8a23938128c185ee951c98908a696e0eb",
    "pyarrow-23.0.1-cp314-cp314-manylinux_2_28_x86_64.whl": "4982d71350b1a6e5cfe1af742c53dfb759b11ce14141870d05d9e540d13bc5d1",
    "blake3-1.0.8-cp314-cp314-macosx_11_0_arm64.whl": "c445eff665d21c3b3b44f864f849a2225b1164c08654beb23224a02f087b7ff1",
    "blake3-1.0.8-cp314-cp314-manylinux_2_17_aarch64.manylinux2014_aarch64.whl": "a47939f04b89c5c6ff1e51e883e5efab1ea1bf01a02f4d208d216dddd63d0dd8",
    "blake3-1.0.8-cp314-cp314-manylinux_2_17_x86_64.manylinux2014_x86_64.whl": "2d78f06f3fb838b34c330e2987090376145cbe5944d8608a0c4779c779618f7b",
}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def normalized(s):
    return WHITE.sub(" ", unicodedata.normalize("NFC", s)).strip(" ")


def string(s):
    require(
        type(s) is str and 0 < len(s.encode("utf-8")) <= LIMITS["string_utf8_bytes"],
        "invalid string",
    )
    return s


def verified(path, pin):
    # O_NONBLOCK ensures opening a FIFO cannot stall intake before fstat.
    fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK)
    try:
        require(stat.S_ISREG(os.fstat(fd).st_mode), "source is not a regular file")
        with os.fdopen(fd, "rb") as f:
            fd = -1
            raw = f.read(LIMITS["source_bytes"] + 1)
    finally:
        if fd != -1:
            os.close(fd)
    require(
        len(raw) == pin["bytes"] and hashlib.sha256(raw).hexdigest() == pin["sha256"],
        "source size or SHA-256 mismatch",
    )
    return raw


def unique_object(pairs):
    d = {}
    for k, v in pairs:
        require(k not in d, "duplicate JSON key")
        d[k] = v
    return d


def invalid_constant(_value):
    raise ValueError("invalid JSON constant")


def jsonl(raw, count):
    require(raw.endswith(b"\n"), "JSONL must end in newline")
    lines = raw[:-1].split(b"\n")
    require(len(lines) == count, "JSONL row count")
    result = []
    for line in lines:
        require(0 < len(line) <= LIMITS["jsonl_record_bytes"], "JSONL record size")
        obj = json.loads(
            line.decode("utf-8"),
            object_pairs_hook=unique_object,
            parse_constant=invalid_constant,
        )
        require(
            type(obj) is dict and set(obj) == {"question", "answer"}, "JSONL schema"
        )
        result.append((string(obj["question"]), string(obj["answer"])))
    return result


def arrow(raw):
    import pyarrow as pa

    require(pa.__version__ == "23.0.1", "PyArrow version")
    source = pa.BufferReader(raw)
    reader = pa.ipc.open_stream(source)
    require(
        reader.schema.names == ["question", "answer"]
        and reader.schema.types == [pa.string(), pa.int64()],
        "Arrow schema",
    )
    result = []
    for index, batch in enumerate(reader):
        require(
            index < LIMITS["arrow_batches"]
            and batch.num_rows <= LIMITS["arrow_batch_rows"],
            "Arrow batch limit",
        )
        require(len(result) + batch.num_rows <= LIMITS["arrow_rows"], "Arrow row limit")
        batch.validate(full=True)
        questions, answers = batch.column(0), batch.column(1)
        require(questions.null_count == 0 and answers.null_count == 0, "Arrow null")
        # Validate string offsets before converting any Arrow string into Python.
        offsets = questions.buffers()[1]
        for i in range(batch.num_rows):
            start, end = struct.unpack_from("<ii", offsets, (questions.offset + i) * 4)
            require(0 < end - start <= LIMITS["string_utf8_bytes"], "Arrow string size")
        for question, answer in zip(questions, answers):
            question, answer = question.as_py(), answer.as_py()
            require(
                type(answer) is int and 0 <= answer <= 9223372036854775807,
                "Arrow answer",
            )
            result.append((string(question), str(answer)))
    require(
        source.tell() == len(raw) and len(result) == 1205,
        "Arrow trailing bytes or row count",
    )
    return result


def run(args):
    require(
        sys.implementation.name == "cpython"
        and sys.version_info[:3] == (3, 14, 3)
        and unicodedata.unidata_version == "16.0.0",
        "CPython 3.14.3 with Unicode 16.0.0 required",
    )
    import blake3

    require(blake3.__version__ == "1.0.8", "BLAKE3 version")
    paths = {
        "gsm8k-train": args.gsm8k_train,
        "gsm8k-test": args.gsm8k_test,
        "gsm1k-test": args.gsm1k_test,
    }
    require(
        all(Path(args.output).resolve() != Path(p).resolve() for p in paths.values()),
        "output overlaps source",
    )
    # Verify all bytes before invoking either parser.
    raw = {name: verified(paths[name], pin) for name, pin in SOURCES.items()}
    rows = {
        name: (
            arrow(raw[name]) if name == "gsm1k-test" else jsonl(raw[name], pin["rows"])
        )
        for name, pin in SOURCES.items()
    }
    groups = collections.defaultdict(list)
    for split, records in rows.items():
        for i, (question, _) in enumerate(records):
            key = normalized(question)
            require(bool(key), "empty normalized question")
            groups[key].append((split, i))
    cross, within = [], []
    excluded = set()
    for group in groups.values():
        group.sort()
        if len({x[0] for x in group}) > 1:
            cross.append(group)
            excluded.update(group)
        elif len(group) > 1:
            within.extend(group[1:])
            excluded.update(group[1:])
    # Every GSM8K test prompt was screened in Phase 2; exclude exact matches
    # in any held-out source, regardless of whether a completion was produced.
    exposed_keys = {normalized(q) for q, _ in rows["gsm8k-test"]}
    exposure = [
        (split, i)
        for split in ("gsm8k-test", "gsm1k-test")
        for i, (q, _) in enumerate(rows[split])
        if normalized(q) in exposed_keys
    ]
    excluded.update(exposure)

    def rank(split):
        name = split.encode("ascii")

        def key(i):
            data = (
                b"hydra-phase4-selection-v1\0"
                + bytes.fromhex(SEED)
                + bytes.fromhex(SOURCES[split]["sha256"])
                + bytes([len(name)])
                + name
                + i.to_bytes(8, "big")
            )
            return (blake3.blake3(data).digest(), i)

        return sorted(
            (i for i in range(len(rows[split])) if (split, i) not in excluded), key=key
        )

    train, evaluation = rank("gsm8k-train"), rank("gsm1k-test")
    require(len(train) >= 576 and len(evaluation) >= 96, "insufficient eligible rows")

    def selected(split, indices):
        return [
            {
                "source": SOURCES[split]["sha256"],
                "split": split,
                "row": i,
                "question": rows[split][i][0],
                "answer": rows[split][i][1],
            }
            for i in indices
        ]

    evidence = {
        "sources": SOURCES,
        "seed": SEED,
        "reference": evaluation[:12],
        "cross_source_exclusions": sorted(cross),
        "within_source_exclusions": sorted(within),
        "phase2_exposure_exclusions": sorted(exposure),
        "eligible_counts": {"gsm8k-train": len(train), "gsm1k-test": len(evaluation)},
        "normalization": "Unicode 16.0.0 NFC then White_Space fold and trim",
        "selection": "hydra-phase4-selection-v1",
        "phase2_audit": "All 1319 GSM8K test prompts screened; 1207 at or below 160 tokens had completions; historical individually documented rows are included. Exact normalized matches excluded.",
        "parser": {
            "implementation": "CPython",
            "version": "3.14.3",
            "unicode": "16.0.0",
            "pyarrow": "23.0.1",
            "blake3": "1.0.8",
            "requirements_sha256": hashlib.sha256(
                Path(__file__).with_name("requirements.txt").read_bytes()
            ).hexdigest(),
            "wheel_hashes": WHEEL_HASHES,
            "schema": ["question: utf8", "answer: int64"],
            "limits": LIMITS,
            "rejection": "Reject on source pin, schema, null, encoding, size, row count, resource, or trailing-byte failure; JSON keys must be unique and exact.",
        },
    }
    result = {
        "version": 1,
        "evidence": evidence,
        "training": selected("gsm8k-train", train[:512]),
        "development": selected("gsm8k-train", train[512:576]),
        "evaluation": selected("gsm1k-test", evaluation[:96]),
    }
    encoded = (
        json.dumps(result, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
        + "\n"
    ).encode("ascii")
    # Publish only after complete success; never leave a partial plan.
    path = Path(args.output)
    with tempfile.NamedTemporaryFile(
        dir=path.parent, prefix=".phase4-", delete=False
    ) as f:
        try:
            f.write(encoded)
            temp = f.name
        except BaseException:
            os.unlink(f.name)
            raise
    try:
        os.replace(temp, path)
    finally:
        if os.path.exists(temp):
            os.unlink(temp)


def supervise(args):
    # Fork cannot be bypassed via an inherited environment variable. Linux uses
    # a hard virtual-memory ceiling; Darwin rejects setrlimit(RLIMIT_AS) with
    # EINVAL, so the supervisor checks RSS there instead.
    pid = os.fork()
    if pid == 0:
        try:
            if sys.platform.startswith("linux"):
                limit = LIMITS["address_space_bytes"]
                resource.setrlimit(resource.RLIMIT_AS, (limit, limit))
            elif sys.platform != "darwin":
                raise ValueError("unsupported operating system")
            run(args)
        except Exception as error:
            print("intake rejected: " + str(error), file=sys.stderr, flush=True)
            os._exit(1)
        os._exit(0)

    deadline = time.monotonic() + LIMITS["wall_seconds"]
    try:
        while True:
            waited, status = os.waitpid(pid, os.WNOHANG)
            if waited:
                return os.waitstatus_to_exitcode(status)
            if time.monotonic() >= deadline:
                raise ValueError("intake exceeded wall time limit")
            if sys.platform == "darwin":
                try:
                    usage = subprocess.run(
                        ["/bin/ps", "-o", "rss=", "-p", str(pid)],
                        capture_output=True,
                        text=True,
                        timeout=1,
                    )
                except subprocess.TimeoutExpired:
                    raise ValueError("memory monitor timed out") from None
                if usage.returncode == 0 and usage.stdout.strip():
                    require(
                        int(usage.stdout.strip()) * 1024
                        <= LIMITS["resident_memory_bytes"],
                        "intake exceeded resident memory limit",
                    )
            time.sleep(0.05)
    except BaseException:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        os.waitpid(pid, 0)
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gsm8k-train", required=True)
    parser.add_argument("--gsm8k-test", required=True)
    parser.add_argument("--gsm1k-test", required=True)
    parser.add_argument("output")
    args = parser.parse_args()
    sys.exit(supervise(args))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, UnicodeError) as error:
        sys.exit("intake rejected: " + str(error))
