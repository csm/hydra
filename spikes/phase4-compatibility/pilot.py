#!/usr/bin/env python3
"""Offline, bounded Phase 4 pilot runner; the caller authenticates the task digest."""
import argparse
import hashlib
import importlib.metadata
import json
import os
import platform
import resource
import shutil
import signal
import socket
import stat
import time
from pathlib import Path

os.environ.update(HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1", HF_DATASETS_OFFLINE="1", TOKENIZERS_PARALLELISM="false")

import torch
from peft import LoraConfig, PeftModel, TaskType, get_peft_model
from transformers import AutoModelForCausalLM, AutoTokenizer, set_seed
import stage
import train

# Reuse the smoke's LoRA settings and fit all complete frozen training examples.
RECIPE_BYTES = Path(__file__).with_name("pilot-recipe.json").read_bytes()
RECIPE = json.loads(RECIPE_BYTES)

def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()

def digest(data):
    return hashlib.sha256(data).hexdigest()

def read_regular(path, limit):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_size <= 0 or info.st_size > limit:
            raise ValueError(f"invalid file size or type: {path}")
        with os.fdopen(fd, "rb", closefd=False) as f:
            data = f.read(limit + 1)
        if len(data) != info.st_size or len(data) > limit:
            raise ValueError(f"file changed during read: {path}")
        return data
    finally:
        os.close(fd)

def unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate JSON key")
        result[key] = value
    return result

def parse(data):
    return json.loads(data, object_pairs_hook=unique)

def load_task(path, expected):
    raw = read_regular(path, 16384)
    if digest(raw) != expected:
        raise ValueError("task SHA-256 mismatch")
    task = parse(raw)
    if set(task) != {"seed", "attempt", "shards"} or type(task["seed"]) is not int or task["seed"] not in (42, 43) or type(task["attempt"]) is not int or not 1 <= task["attempt"] < 2**64 or not isinstance(task["shards"], list) or len(task["shards"]) != 16:
        raise ValueError("invalid task")
    rows = []
    previous = -1
    for ref in task["shards"]:
        if set(ref) != {"path", "size", "sha256"} or type(ref["size"]) is not int or not isinstance(ref["path"], str) or not isinstance(ref["sha256"], str):
            raise ValueError("invalid shard reference")
        data = read_regular(Path(ref["path"]), 1048576)
        if len(data) != ref["size"] or digest(data) != ref["sha256"] or not data.endswith(b"\n"):
            raise ValueError("shard digest, size or termination mismatch")
        lines = data.splitlines()
        if len(lines) != 32:
            raise ValueError("expected 32 rows per shard")
        for line in lines:
            if len(line) > 65536:
                raise ValueError("oversized row")
            row = parse(line)
            if set(row) != {"source", "split", "row", "prompt", "target"} or row["source"] != "17f347dc51477c50d4efb83959dbb7c56297aba886e5544ee2aaed3024813465" or row["split"] != "gsm8k-train" or type(row["row"]) is not int or row["row"] <= previous or not isinstance(row["prompt"], str) or not isinstance(row["target"], str) or not row["target"].endswith("<|im_end|>"):
                raise ValueError("invalid training row")
            previous = row["row"]
            rows.append(row)
    return task, rows

def model(parent, device):
    base = AutoModelForCausalLM.from_pretrained(str(parent), local_files_only=True, trust_remote_code=False, use_safetensors=True, torch_dtype=torch.float32, low_cpu_mem_usage=True)
    if base.config.model_type != "llama":
        raise ValueError("unexpected parent architecture")
    return base.to(device)

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--parent", type=Path, required=True)
    p.add_argument("--preflight", action="store_true")
    p.add_argument("--validate-adapter", type=Path)
    p.add_argument("--task", type=Path)
    p.add_argument("--task-sha256")
    p.add_argument("--out", type=Path)
    p.add_argument("--device", choices=("cuda", "cpu"), default="cuda")
    args = p.parse_args()
    start = time.monotonic()
    def timeout(_signum, _frame):
        raise TimeoutError("pilot wall-time limit exceeded")
    signal.signal(signal.SIGALRM, timeout)
    signal.alarm(RECIPE["wall_seconds"])
    resource.setrlimit(resource.RLIMIT_FSIZE, (RECIPE["output_limit_bytes"], RECIPE["output_limit_bytes"]))
    stage.verify(args.parent, stage.pins())
    device = torch.device(args.device)
    if device.type == "cuda" and (platform.system() != "Linux" or not torch.cuda.is_available()):
        raise ValueError("Linux CUDA device required")
    versions = {x: importlib.metadata.version(x) for x in ("torch", "transformers", "peft", "accelerate", "safetensors")}
    expected = {"torch": "2.7.1+cu128" if platform.system() == "Linux" else "2.7.1", "transformers": "4.53.3", "peft": "0.16.0", "accelerate": "1.8.1", "safetensors": "0.5.3"}
    if versions != expected or platform.python_version() != "3.12.16":
        raise ValueError("runner package or Python version mismatch")
    if device.type == "cuda":
        if os.geteuid() == 0 or {name for _, name in socket.if_nameindex()} != {"lo"}:
            raise ValueError("CUDA runner requires nonroot and a loopback-only network namespace")
        if torch.cuda.get_device_capability(device) != (8, 9) or "L4" not in torch.cuda.get_device_name(device):
            raise ValueError("pilot requires a qualified NVIDIA L4")
        if torch.cuda.mem_get_info(device)[0] < RECIPE["gpu_reserved_limit_bytes"]:
            raise ValueError("insufficient free CUDA memory")
        if shutil.disk_usage(Path.cwd()).free < 128 * 1024 * 1024:
            raise ValueError("insufficient free scratch space")
    if args.validate_adapter:
        if args.preflight or args.task or args.task_sha256 or args.out:
            p.error("adapter validation cannot run a task or preflight")
        tokenizer = AutoTokenizer.from_pretrained(str(args.parent), local_files_only=True, trust_remote_code=False)
        base = model(args.parent, device)
        tensors = train.validate_adapter(args.validate_adapter, base.config, require_readme=False)
        loaded = PeftModel.from_pretrained(base, str(args.validate_adapter), is_trainable=False, local_files_only=True)
        loaded.eval()
        ids = tokenizer("<|im_start|>user\nWhat is 2 plus 2?<|im_end|>\n<|im_start|>assistant\n", add_special_tokens=False, return_tensors="pt")["input_ids"].to(device)
        with torch.no_grad():
            logits = loaded(input_ids=ids).logits
        if not torch.isfinite(logits).all().item():
            raise ValueError("non-finite adapter smoke logits")
        print(json.dumps({"adapter_files": train.hashes(args.validate_adapter), "adapter_tensor_count": len(tensors), "smoke_final_top_token": int(logits[:, -1, :].argmax().item()), "parent_manifest_sha256": digest(stage.MANIFEST.read_bytes()), "recipe_sha256": digest(RECIPE_BYTES)}, sort_keys=True))
        return
    if args.preflight:
        if args.task or args.task_sha256 or args.out:
            p.error("preflight cannot run a task")
        print(json.dumps({"parent_manifest_sha256": digest(stage.MANIFEST.read_bytes()), "recipe_sha256": digest(RECIPE_BYTES), "runner_sha256": digest(Path(__file__).read_bytes()), "packages": versions, "python": platform.python_version(), "device": str(device), "accelerator": torch.cuda.get_device_name(device) if device.type == "cuda" else None, "cuda_capability": list(torch.cuda.get_device_capability(device)) if device.type == "cuda" else None, "cuda_free_bytes": torch.cuda.mem_get_info(device)[0] if device.type == "cuda" else None, "cuda_total_bytes": torch.cuda.mem_get_info(device)[1] if device.type == "cuda" else None}, sort_keys=True))
        return
    if not args.task or not args.task_sha256 or not args.out:
        p.error("task, task-sha256 and out are required")
    task, rows = load_task(args.task, args.task_sha256)
    out = args.out
    out.parent.mkdir(parents=True, exist_ok=True)
    if shutil.disk_usage(out.parent).free < 128 * 1024 * 1024:
        raise ValueError("insufficient output disk space")
    out.mkdir(exist_ok=False)
    torch.set_num_threads(RECIPE["cpu_threads"])
    set_seed(task["seed"])
    if device.type == "cuda":
        free, total = torch.cuda.mem_get_info(device)
        if free < RECIPE["gpu_reserved_limit_bytes"]:
            raise ValueError("insufficient free CUDA memory")
        torch.cuda.set_per_process_memory_fraction(RECIPE["gpu_reserved_limit_bytes"] / total, torch.cuda.current_device())
        torch.cuda.reset_peak_memory_stats(device)
    tokenizer = AutoTokenizer.from_pretrained(str(args.parent), local_files_only=True, trust_remote_code=False)
    # Check the whole task before allocating the model or performing any updates.
    encoded = []
    tokens = 0
    for row in rows:
        ids = tokenizer(row["prompt"] + row["target"], add_special_tokens=False, return_tensors="pt")["input_ids"]
        if ids.shape[1] < 2 or ids.shape[1] > RECIPE["sequence_limit"]:
            raise ValueError("full sequence outside recipe limit")
        if not tokenizer(row["target"], add_special_tokens=False)["input_ids"]:
            raise ValueError("empty target")
        tokens += ids.shape[1]
        if tokens > RECIPE["token_limit"]:
            raise ValueError("token budget exceeded")
        encoded.append((row["row"], ids))
    base = model(args.parent, device)
    base.config.use_cache = False
    tuned = get_peft_model(base, LoraConfig(r=4, lora_alpha=8, lora_dropout=0.0, target_modules=["q_proj", "v_proj"], bias="none", task_type=TaskType.CAUSAL_LM))
    optimizer = torch.optim.AdamW((x for x in tuned.parameters() if x.requires_grad), lr=2e-4, weight_decay=0.0)
    encoded.sort(key=lambda item: (hashlib.sha256(task["seed"].to_bytes(8, "big") + item[0].to_bytes(8, "big")).digest(), item[0]))
    tuned.train()
    for _, ids in encoded:
        ids = ids.to(device)
        optimizer.zero_grad(set_to_none=True)
        loss = tuned(input_ids=ids, attention_mask=torch.ones_like(ids), labels=ids).loss
        if not torch.isfinite(loss).item():
            raise ValueError("non-finite loss")
        loss.backward()
        optimizer.step()
    adapter = out / "adapter"
    tuned.save_pretrained(str(adapter), safe_serialization=True)
    config_path = adapter / "adapter_config.json"
    adapter_config = parse(read_regular(config_path, 16 * 1024))
    adapter_config["base_model_name_or_path"] = stage.pins()["model"]
    config_path.write_bytes(canonical(adapter_config) + b"\n")
    tensors = train.validate_adapter(adapter, tuned.config)
    if not any(torch.count_nonzero(tensors[k]).item() for k in tensors if k.endswith("lora_B.weight")):
        raise ValueError("empty adapter update")
    del optimizer, tuned, base
    if device.type == "cuda":
        torch.cuda.empty_cache()
    reloaded = PeftModel.from_pretrained(model(args.parent, device), str(adapter), is_trainable=False, local_files_only=True)
    reloaded.eval()
    smoke = tokenizer("<|im_start|>user\nWhat is 2 plus 2?<|im_end|>\n<|im_start|>assistant\n", add_special_tokens=False, return_tensors="pt")["input_ids"].to(device)
    with torch.no_grad():
        logits = reloaded(input_ids=smoke).logits
    if not torch.isfinite(logits).all().item():
        raise ValueError("non-finite adapter smoke logits")
    files = train.hashes(adapter)
    result = {"version": 1, "task_sha256": args.task_sha256, "recipe": RECIPE, "recipe_sha256": digest(RECIPE_BYTES), "parent_manifest_sha256": digest(stage.MANIFEST.read_bytes()), "seed": task["seed"], "attempt": task["attempt"], "steps": len(rows), "tokens": tokens, "truncated_rows": 0, "wall_seconds": time.monotonic() - start, "peak_rss_bytes": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss * (1 if platform.system() == "Darwin" else 1024), "peak_cuda_reserved_bytes": torch.cuda.max_memory_reserved(device) if device.type == "cuda" else 0, "device": str(device), "accelerator": torch.cuda.get_device_name(device) if device.type == "cuda" else None, "cuda_capability": list(torch.cuda.get_device_capability(device)) if device.type == "cuda" else None, "runner_sha256": digest(Path(__file__).read_bytes()), "platform": platform.platform(), "python": platform.python_version(), "cuda_runtime": torch.version.cuda, "packages": versions, "adapter_files": files, "adapter_tensor_count": len(tensors), "smoke_final_top_token": int(logits[:, -1, :].argmax().item())}
    data = canonical(result) + b"\n"
    if len(data) > 16384 or sum(x["bytes"] for x in files.values()) > RECIPE["output_limit_bytes"]:
        raise ValueError("output budget exceeded")
    (out / "result.json").write_bytes(data)
    signal.alarm(0)

if __name__ == "__main__":
    main()
