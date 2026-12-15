#!/usr/bin/env python3
"""Fetch and verify the immutable, non-executable Hugging Face parent inputs."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import sys
import tempfile
from urllib.request import urlopen

MANIFEST = Path(__file__).with_name("parent.json")
TOKENIZER_FILES = frozenset(
    {
        "merges.txt",
        "special_tokens_map.json",
        "tokenizer.json",
        "tokenizer_config.json",
        "vocab.json",
    }
)
FILES = TOKENIZER_FILES | {
    "README.md",
    "config.json",
    "generation_config.json",
    "model.safetensors",
}


def pins():
    with MANIFEST.open(encoding="utf-8") as handle:
        data = json.load(handle)
    if (
        set(data) != {"model", "revision", "license", "files"}
        or data["model"] != "HuggingFaceTB/SmolLM2-1.7B-Instruct"
        or not re.fullmatch(r"[0-9a-f]{40}", data["revision"])
        or data["license"] != "Apache-2.0"
        or set(data["files"]) != FILES
    ):
        raise ValueError("invalid parent manifest")
    for name, entry in data["files"].items():
        if (
            Path(name).name != name
            or set(entry) != {"bytes", "sha256"}
            or type(entry["bytes"]) is not int
            or entry["bytes"] <= 0
            or not isinstance(entry["sha256"], str)
            or not re.fullmatch(r"[0-9a-f]{64}", entry["sha256"])
        ):
            raise ValueError(f"invalid pin for {name}")
    return data


def verify(directory, data):
    if directory.is_symlink() or not directory.is_dir():
        raise ValueError("parent must be a non-symlink directory")
    entries = {p.name for p in directory.iterdir()}
    if entries != FILES:
        raise ValueError(
            f"parent file set differs: missing={sorted(FILES - entries)}, unexpected={sorted(entries - FILES)}"
        )
    for name, expected in data["files"].items():
        path = directory / name
        if not stat.S_ISREG(path.lstat().st_mode):
            raise ValueError(f"not a regular file: {name}")
        digest = hashlib.sha256()
        size = 0
        with path.open("rb") as handle:
            while chunk := handle.read(1024 * 1024):
                size += len(chunk)
                if size > expected["bytes"]:
                    raise ValueError(f"file too large: {name}")
                digest.update(chunk)
        if size != expected["bytes"] or digest.hexdigest() != expected["sha256"]:
            raise ValueError(f"size or SHA-256 mismatch: {name}")


def fetch(directory, data):
    if directory.exists() or directory.is_symlink():
        raise ValueError("destination already exists")
    directory.parent.mkdir(parents=True, exist_ok=True)
    temp = Path(tempfile.mkdtemp(prefix=".hydra-parent-", dir=directory.parent))
    try:
        for name, expected in data["files"].items():
            url = f"https://huggingface.co/{data['model']}/resolve/{data['revision']}/{name}"
            print(f"Fetching {name} ({expected['bytes']} bytes)", flush=True)
            digest = hashlib.sha256()
            size = 0
            with urlopen(url, timeout=120) as response, (temp / name).open("xb") as output:
                while chunk := response.read(1024 * 1024):
                    size += len(chunk)
                    if size > expected["bytes"]:
                        raise ValueError(f"download too large: {name}")
                    digest.update(chunk)
                    output.write(chunk)
            if size != expected["bytes"] or digest.hexdigest() != expected["sha256"]:
                raise ValueError(f"download size or SHA-256 mismatch: {name}")
        verify(temp, data)
        if directory.exists() or directory.is_symlink():
            raise ValueError("destination appeared during fetch")
        os.rename(temp, directory)
    finally:
        if temp.exists():
            shutil.rmtree(temp)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("fetch", "verify"))
    parser.add_argument("parent", type=Path)
    args = parser.parse_args()
    try:
        data = pins()
        if args.command == "fetch":
            fetch(args.parent, data)
        else:
            verify(args.parent, data)
        print(f"Verified parent: {args.parent}")
    except (OSError, ValueError, KeyError, TypeError) as exc:
        print(f"stage: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
