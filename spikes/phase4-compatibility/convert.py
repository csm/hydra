#!/usr/bin/env python3
"""Convert and smoke-test both models offline with the pinned Phase 2 source."""

import argparse
import hashlib
import importlib.metadata
import json
import os
from pathlib import Path
import platform
import socket
import subprocess
import sys
import tarfile
import time
import urllib.error
import urllib.request

import stage

PIN = "88405c1afe4557e6e90e078650d94d61a3a568aa"
ARCHIVE_SHA = "6d0d668d61d3fd223a78890ed6685cd412f3c118df8092ec5f45b9fea9c11759"
MESSAGES = [{"role": "user", "content": "What is 2 + 2? Answer briefly."}]


def sha(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def run(cmd, env, timeout=3600):
    result = subprocess.run(
        list(map(str, cmd)),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=timeout,
        check=False,
    )
    require(
        result.returncode == 0,
        f"{cmd[0]} failed ({result.returncode}): {result.stdout[-4000:].decode(errors='replace')}",
    )
    return result.stdout.decode(errors="replace")


def source_check(source, archive):
    require(sha(archive) == ARCHIVE_SHA, "source archive SHA-256 mismatch")
    expected_paths = set()
    with tarfile.open(archive, "r|gz") as tar:
        for member in tar:
            if not member.isfile():
                continue
            relative = Path(*Path(member.name).parts[1:])
            path = source / relative
            expected_paths.add(relative)
            require(path.is_file() and not path.is_symlink(), f"missing source file: {path}")
            with tar.extractfile(member) as stream:
                digest = hashlib.sha256()
                while chunk := stream.read(1024 * 1024):
                    digest.update(chunk)
            require(sha(path) == digest.hexdigest(), f"modified source file: {path}")
    require(not any(p.is_symlink() for p in source.rglob("*")), "source contains symlinks")
    actual_paths = {p.relative_to(source) for p in source.rglob("*") if p.is_file()}
    require(actual_paths == expected_paths, "source contains missing or extra files")
    return {"archive_sha256": ARCHIVE_SHA, "files_verified": len(expected_paths)}


def inventory(directory):
    require(directory.is_dir(), f"not a directory: {directory}")
    paths = sorted(p for p in directory.rglob("*") if p.is_file())
    require(
        paths and all(not p.is_symlink() for p in paths), f"empty or symlinked input: {directory}"
    )
    require(any(p.suffix == ".safetensors" for p in paths), f"no safetensors in {directory}")
    return {
        str(p.relative_to(directory)): {"sha256": sha(p), "bytes": p.stat().st_size} for p in paths
    }


def compare_quantized_tensors(source, parent, merged):
    sys.path.insert(0, str(source / "gguf-py"))
    try:
        from gguf import GGUFReader
    finally:
        sys.path.pop(0)
    import numpy as np

    readers = [GGUFReader(path) for path in (parent, merged)]
    first, second = ({t.name: t for t in reader.tensors} for reader in readers)
    require(first.keys() == second.keys(), "quantized tensor names differ")
    changed = []
    for name, a in first.items():
        b = second[name]
        require(
            a.tensor_type == b.tensor_type and np.array_equal(a.shape, b.shape),
            f"quantized tensor layout differs: {name}",
        )
        if not np.array_equal(a.data.view(np.uint8), b.data.view(np.uint8)):
            changed.append(name)
    require(bool(changed), "the quantized LoRA update disappeared")
    require(
        all(name.endswith((".attn_q.weight", ".attn_v.weight")) for name in changed),
        "quantization changed a tensor outside the LoRA targets",
    )
    return sorted(changed)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        raise ValueError("server redirect refused")


OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())


def read_json(response):
    body = response.read(1024 * 1024 + 1)
    require(len(body) <= 1024 * 1024, "server response too large")
    return json.loads(body)


def post(port, path, payload):
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=json.dumps(payload).encode(),
        headers={"Content-Type": "application/json"},
    )
    with OPENER.open(req, timeout=300) as response:
        return read_json(response)


def smoke(server, model, out, label, args, env, tokenizer):
    # The OS selects an available loopback port; llama-server binds it immediately.
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    cmd = [
        server,
        "-m",
        model,
        "--host",
        "127.0.0.1",
        "--port",
        str(port),
        "-t",
        str(args.threads),
        "-c",
        "512",
        "--parallel",
        "1",
        "--offline",
        "-ngl",
        str(args.gpu_layers),
        "--fit",
        "off",
        "--jinja",
        "--no-webui",
        "--log-verbosity",
        "4",
    ]
    if args.device:
        cmd += ["--device", args.device]
    with (out / f"{label}-server.log").open("wb") as log:
        proc = subprocess.Popen(list(map(str, cmd)), env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            deadline = time.monotonic() + 300
            while True:
                require(proc.poll() is None, f"{label} server exited before ready")
                try:
                    with OPENER.open(f"http://127.0.0.1:{port}/health", timeout=2) as response:
                        health = read_json(response)
                    if health.get("status") == "ok":
                        break
                except (OSError, ValueError):
                    pass
                require(time.monotonic() < deadline, f"{label} server startup timed out")
                time.sleep(0.25)
            rendered = post(port, "/apply-template", {"messages": MESSAGES})["prompt"]
            expected = tokenizer.apply_chat_template(
                MESSAGES, tokenize=False, add_generation_prompt=True
            )
            require(bool(expected) and rendered == expected, f"{label} chat template mismatch")
            tokens = post(
                port,
                "/tokenize",
                {"content": rendered, "add_special": False, "parse_special": True},
            )["tokens"]
            expected_tokens = tokenizer.encode(expected, add_special_tokens=False)
            require(tokens and tokens == expected_tokens, f"{label} tokenizer mismatch")
            request = {
                "messages": MESSAGES,
                "temperature": 0,
                "max_tokens": 32,
                "stream": False,
                "seed": 42,
            }
            result = post(port, "/v1/chat/completions", request)
            usage = result["usage"]
            require(
                0 < usage["prompt_tokens"] <= 480
                and 0 < usage["completion_tokens"] <= 32
                and usage["total_tokens"] == usage["prompt_tokens"] + usage["completion_tokens"],
                "completion usage exceeds budget",
            )
            choice = result["choices"][0]
            require(
                isinstance(choice["message"]["content"], str)
                and choice["message"]["content"].strip(),
                f"{label} empty completion",
            )
            require(
                choice.get("finish_reason") in ("stop", "length"),
                f"{label} invalid completion finish reason",
            )
            return {
                "command": list(map(str, cmd)),
                "messages": MESSAGES,
                "rendered_prompt": rendered,
                "token_ids": tokens,
                "request": request,
                "response": result,
            }
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--parent", type=Path, required=True)
    p.add_argument("--merged", type=Path, required=True)
    p.add_argument("--llama-cpp", type=Path, required=True)
    p.add_argument(
        "--build", type=Path, required=True, help="locally built llama.cpp build directory"
    )
    p.add_argument(
        "--source-archive", type=Path, required=True, help="pinned Phase 2 source archive"
    )
    p.add_argument("--out", type=Path, required=True, help="new output directory")
    p.add_argument(
        "--training-evidence",
        type=Path,
        help="training.json (default: sibling of merged directory)",
    )
    p.add_argument("--threads", type=int, default=2)
    p.add_argument("--gpu-layers", type=int, default=0)
    p.add_argument("--device", help="llama.cpp device name, e.g. none or CUDA0")
    args = p.parse_args()
    require(
        not os.environ.get("PYTHONPATH") and not os.environ.get("PYTHONHOME"),
        "unset PYTHONPATH and PYTHONHOME before starting Python",
    )
    require(
        1 <= args.threads <= 256 and 0 <= args.gpu_layers <= 999,
        "invalid thread or GPU layer count",
    )
    args.parent, args.merged, args.llama_cpp, args.build, args.out = [
        x.resolve() for x in (args.parent, args.merged, args.llama_cpp, args.build, args.out)
    ]
    require(args.parent != args.merged, "parent and merged directories must differ")
    require(
        not any(
            args.out == x or x in args.out.parents
            for x in (args.parent, args.merged, args.llama_cpp, args.build)
        ),
        "output must be outside inputs and toolchain",
    )
    env = {
        k: os.environ[k]
        for k in (
            "PATH",
            "HOME",
            "TMPDIR",
            "TEMP",
            "TMP",
            "CUDA_VISIBLE_DEVICES",
            "CUDA_DEVICE_ORDER",
            "HIP_VISIBLE_DEVICES",
            "ROCR_VISIBLE_DEVICES",
            "METAL_DEVICE_WRAPPER_TYPE",
            "LD_LIBRARY_PATH",
            "DYLD_LIBRARY_PATH",
        )
        if k in os.environ
    }
    env.update(
        {
            "HF_HUB_OFFLINE": "1",
            "TRANSFORMERS_OFFLINE": "1",
            "HF_DATASETS_OFFLINE": "1",
            "PYTHONDONTWRITEBYTECODE": "1",
            "TOKENIZERS_PARALLELISM": "false",
        }
    )
    os.environ.clear()
    os.environ.update(env)
    sys.dont_write_bytecode = True
    source = source_check(args.llama_cpp, args.source_archive)
    converter = args.llama_cpp / "convert_hf_to_gguf.py"
    quant = args.build / "bin" / "llama-quantize"
    server = args.build / "bin" / "llama-server"
    require(
        all(x.is_file() for x in (converter, quant, server)), "missing converter or build tools"
    )
    stage.verify(args.parent, stage.pins())
    inputs = {"parent": inventory(args.parent), "merged": inventory(args.merged)}
    training_path = args.training_evidence or args.merged.parent / "training.json"
    training = json.loads(training_path.read_text())
    require(
        training["merged_files"] == inputs["merged"], "merged files do not match training evidence"
    )
    require(
        training["parent_manifest_sha256"] == sha(stage.MANIFEST),
        "training parent manifest mismatch",
    )
    for name in stage.TOKENIZER_FILES:
        require(
            inputs["merged"].get(name) == inputs["parent"][name],
            f"merged tokenizer changed: {name}",
        )
    from transformers import AutoTokenizer

    tokenizers = [
        AutoTokenizer.from_pretrained(str(x), local_files_only=True, trust_remote_code=False)
        for x in (args.parent, args.merged)
    ]
    require(all(t.chat_template for t in tokenizers), "missing tokenizer chat template")
    require(
        tokenizers[0].apply_chat_template(MESSAGES, tokenize=False, add_generation_prompt=True)
        == tokenizers[1].apply_chat_template(MESSAGES, tokenize=False, add_generation_prompt=True),
        "input chat templates disagree",
    )
    require(
        tokenizers[0].apply_chat_template(MESSAGES, tokenize=True, add_generation_prompt=True)
        == tokenizers[1].apply_chat_template(MESSAGES, tokenize=True, add_generation_prompt=True),
        "input tokenizers disagree",
    )
    args.out.mkdir(parents=False, exist_ok=False)
    evidence = {
        "schema": 1,
        "source": source,
        "commit": PIN,
        "host": platform.platform(),
        "python": sys.version,
        "packages": {},
        "inputs": inputs,
        "training_evidence_sha256": sha(training_path),
        "tools": {},
        "models": {},
    }
    for name in (
        "torch",
        "transformers",
        "numpy",
        "sentencepiece",
        "protobuf",
        "safetensors",
        "huggingface-hub",
        "tokenizers",
    ):
        try:
            evidence["packages"][name] = importlib.metadata.version(name)
        except importlib.metadata.PackageNotFoundError:
            evidence["packages"][name] = None
    for name, path in [("converter", converter), ("quantize", quant), ("server", server)]:
        evidence["tools"][name] = {"path": str(path), "sha256": sha(path)}
    evidence["tools"]["server"]["version"] = run([server, "--version"], env, 30)
    require(
        PIN[:7] in evidence["tools"]["server"]["version"],
        "server version does not identify Phase 2 commit",
    )
    for label, model, tokenizer in zip(
        ("parent", "merged"), (args.parent, args.merged), tokenizers
    ):
        intermediate = args.out / f"{label}-f16.gguf"
        final = args.out / f"{label}-q4_k_m.gguf"
        convert_cmd = [
            sys.executable,
            converter,
            model,
            "--outfile",
            intermediate,
            "--outtype",
            "f16",
        ]
        quant_cmd = [quant, intermediate, final, "Q4_K_M", str(args.threads)]
        started = time.monotonic()
        (args.out / f"{label}-convert.log").write_text(run(convert_cmd, env))
        convert_seconds = time.monotonic() - started
        require(
            intermediate.is_file() and intermediate.stat().st_size > 0,
            "converter did not produce GGUF",
        )
        started = time.monotonic()
        (args.out / f"{label}-quantize.log").write_text(run(quant_cmd, env))
        quantize_seconds = time.monotonic() - started
        require(final.is_file() and final.stat().st_size > 0, "quantizer did not produce GGUF")
        started = time.monotonic()
        smoke_evidence = smoke(server, final, args.out, label, args, env, tokenizer)
        smoke_seconds = time.monotonic() - started
        evidence["models"][label] = {
            "convert_seconds": convert_seconds,
            "quantize_seconds": quantize_seconds,
            "smoke_seconds": smoke_seconds,
            "f16_bytes": intermediate.stat().st_size,
            "q4_k_m_bytes": final.stat().st_size,
            "convert_command": list(map(str, convert_cmd)),
            "quantize_command": list(map(str, quant_cmd)),
            "f16_sha256": sha(intermediate),
            "q4_k_m_sha256": sha(final),
            "smoke": smoke_evidence,
        }
    require(
        evidence["models"]["parent"]["q4_k_m_sha256"]
        != evidence["models"]["merged"]["q4_k_m_sha256"],
        "parent and merged GGUFs are identical",
    )
    evidence["changed_quantized_tensors"] = compare_quantized_tensors(
        args.llama_cpp, args.out / "parent-q4_k_m.gguf", args.out / "merged-q4_k_m.gguf"
    )
    a, b = (evidence["models"][name]["smoke"] for name in ("parent", "merged"))
    require(
        a["rendered_prompt"] == b["rendered_prompt"] and a["token_ids"] == b["token_ids"],
        "GGUF tokenizer or chat template differs between models",
    )
    require(
        inputs == {"parent": inventory(args.parent), "merged": inventory(args.merged)},
        "inputs changed during conversion",
    )
    (args.out / "evidence.json").write_text(json.dumps(evidence, indent=2, sort_keys=True) + "\n")
    print(f"Matched conversion and smoke evidence: {args.out / 'evidence.json'}")


if __name__ == "__main__":
    try:
        main()
    except (
        ValueError,
        OSError,
        subprocess.SubprocessError,
        KeyError,
        IndexError,
        ImportError,
    ) as exc:
        print(f"conversion failed: {exc}", file=sys.stderr)
        sys.exit(1)
