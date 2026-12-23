#!/usr/bin/env python3
"""Train, validate, and merge a bounded offline LoRA compatibility fixture.

With --adapter, merge an exported two-file adapter into the pinned parent
without further training.
"""

import argparse
import hashlib
import importlib.metadata
import json
import os
import platform
import resource
import shutil
import stat
import subprocess
import time
from pathlib import Path

# Set before importing libraries which consult the Hugging Face hub.
os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["TRANSFORMERS_OFFLINE"] = "1"
os.environ["HF_DATASETS_OFFLINE"] = "1"
os.environ["TOKENIZERS_PARALLELISM"] = "false"

import torch
from peft import LoraConfig, PeftModel, TaskType, get_peft_model
from safetensors.torch import load_file
from transformers import AutoConfig, AutoModelForCausalLM, AutoTokenizer, set_seed

import stage

SEED = 42
STEPS = 2
MAX_LENGTH = 128
RANK = 4
ALPHA = 8
EXAMPLES = [
    ("What is 7 plus 5?", "7 plus 5 is 12."),
    ("A box has 9 apples and loses 3. How many remain?", "9 minus 3 is 6."),
]


def sync(device):
    if device.type == "cuda":
        torch.cuda.synchronize(device)


def timed(device, fn, *args, **kwargs):
    sync(device)
    start = time.perf_counter()
    result = fn(*args, **kwargs)
    sync(device)
    return result, time.perf_counter() - start


def hashes(directory):
    result = {}
    for path in sorted(directory.rglob("*")):
        if path.is_symlink() or not path.is_file():
            if path.is_dir() and not path.is_symlink():
                continue
            raise ValueError(f"unexpected output entry: {path}")
        digest = hashlib.sha256()
        with path.open("rb") as handle:
            while chunk := handle.read(1024 * 1024):
                digest.update(chunk)
        result[str(path.relative_to(directory))] = {
            "bytes": path.stat().st_size,
            "sha256": digest.hexdigest(),
        }
    return result


def validate_adapter(adapter, model_config, require_readme=True):
    expected_files = {"README.md", "adapter_config.json", "adapter_model.safetensors"}
    if not require_readme:
        expected_files.remove("README.md")
    if (
        adapter.is_symlink()
        or not adapter.is_dir()
        or {p.name for p in adapter.iterdir()} != expected_files
    ):
        raise ValueError("unexpected adapter directory contents")
    limits = {
        "README.md": 128 * 1024,
        "adapter_config.json": 64 * 1024,
        "adapter_model.safetensors": 64 * 1024 * 1024,
    }
    for name, limit in limits.items():
        if name not in expected_files:
            continue
        info = (adapter / name).lstat()
        if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= limit:
            raise ValueError(f"invalid adapter file: {name}")
    config = json.loads((adapter / "adapter_config.json").read_text())
    expected = {
        "peft_type": "LORA",
        "task_type": "CAUSAL_LM",
        "r": RANK,
        "lora_alpha": ALPHA,
        "lora_dropout": 0.0,
        "bias": "none",
    }
    for key, value in expected.items():
        if config.get(key) != value:
            raise ValueError(f"unexpected adapter config {key}: {config.get(key)!r}")
    fixed_options = {
        "alpha_pattern": {}, "auto_mapping": None, "corda_config": None,
        "eva_config": None, "exclude_modules": None, "fan_in_fan_out": False,
        "inference_mode": True, "init_lora_weights": True, "layer_replication": None,
        "layers_pattern": None, "layers_to_transform": None, "loftq_config": {},
        "lora_bias": False, "megatron_config": None, "megatron_core": "megatron.core",
        "modules_to_save": None, "qalora_group_size": 16, "rank_pattern": {},
        "revision": None, "trainable_token_indices": None, "use_dora": False,
        "use_qalora": False, "use_rslora": False,
    }
    if set(config) != set(expected) | set(fixed_options) | {"target_modules", "base_model_name_or_path"}:
        raise ValueError("unexpected adapter config fields")
    if not isinstance(config["base_model_name_or_path"], str):
        raise ValueError("invalid adapter base path")
    for key, value in fixed_options.items():
        if config[key] != value:
            raise ValueError(f"unexpected adapter config {key}: {config[key]!r}")
    if set(config.get("target_modules", [])) != {"q_proj", "v_proj"}:
        raise ValueError("unexpected adapter targets")
    for key in (
        "rank_pattern",
        "alpha_pattern",
        "modules_to_save",
        "layers_to_transform",
        "layers_pattern",
    ):
        if config.get(key):
            raise ValueError(f"unsupported adapter option {key}")
    for key in ("use_dora", "use_rslora", "fan_in_fan_out", "loftq_config"):
        if config.get(key):
            raise ValueError(f"unsupported adapter option {key}")
    tensors = load_file(str(adapter / "adapter_model.safetensors"), device="cpu")
    hidden = model_config.hidden_size
    head_dim = getattr(model_config, "head_dim", None) or hidden // model_config.num_attention_heads
    v_out = model_config.num_key_value_heads * head_dim
    shapes = {}
    for layer in range(model_config.num_hidden_layers):
        for name, output in (
            ("q_proj", model_config.num_attention_heads * head_dim),
            ("v_proj", v_out),
        ):
            prefix = f"base_model.model.model.layers.{layer}.self_attn.{name}.lora_"
            shapes[prefix + "A.weight"] = (RANK, hidden)
            shapes[prefix + "B.weight"] = (output, RANK)
    if set(tensors) != set(shapes):
        raise ValueError(
            f"adapter tensor keys mismatch: missing={set(shapes) - set(tensors)}, extra={set(tensors) - set(shapes)}"
        )
    for key, shape in shapes.items():
        tensor = tensors[key]
        if (
            tuple(tensor.shape) != shape
            or tensor.dtype != torch.float32
            or not torch.isfinite(tensor).all().item()
        ):
            raise ValueError(f"invalid adapter tensor {key}: {tuple(tensor.shape)} {tensor.dtype}")
    return tensors


def merge_parent(parent, adapter, tensors, tokenizer, out):
    """Reload the parent in fp32, check the merge, and save the merged model.

    Verifies every merged q_proj/v_proj weight against the parent tensor plus
    the saved low-rank update, then requires adapter and merged smoke logits
    to agree on the final top token within absolute and RMS limits. Copies
    the pinned tokenizer files into the merged directory. Returns the smoke
    evidence and the number of checked layers.
    """
    base = AutoModelForCausalLM.from_pretrained(
        str(parent),
        local_files_only=True,
        trust_remote_code=False,
        use_safetensors=True,
        torch_dtype=torch.float32,
        low_cpu_mem_usage=True,
    )
    num_layers = base.config.num_hidden_layers
    peft = PeftModel.from_pretrained(
        base, str(adapter), is_trainable=False, local_files_only=True
    )
    peft.eval()
    smoke_ids = tokenizer.apply_chat_template(
        [{"role": "user", "content": "What is 2 plus 2?"}],
        tokenize=True,
        add_generation_prompt=True,
        return_tensors="pt",
    )
    with torch.no_grad():
        before = peft(input_ids=smoke_ids).logits
    if not torch.isfinite(before).all().item():
        raise ValueError("non-finite adapter smoke logits")
    checks = {}
    for layer in range(base.config.num_hidden_layers):
        for name in ("q_proj", "v_proj"):
            module = getattr(base.model.layers[layer].self_attn, name)
            key = f"base_model.model.model.layers.{layer}.self_attn.{name}.lora_"
            checks[(layer, name)] = module.get_base_layer().weight.detach().clone() + (
                tensors[key + "B.weight"] @ tensors[key + "A.weight"]
            ) * (ALPHA / RANK)
    merged = peft.merge_and_unload(safe_merge=True)
    for (layer, name), expected in checks.items():
        actual = getattr(merged.model.layers[layer].self_attn, name).weight
        if not torch.isfinite(actual).all().item() or not torch.allclose(
            actual, expected, rtol=1e-5, atol=1e-6
        ):
            raise ValueError(f"merged weights mismatch at layer {layer} {name}")
    merged.eval()
    with torch.no_grad():
        after = merged(input_ids=smoke_ids).logits
    difference = (before - after).abs()
    max_difference = difference.max().item()
    rmse = difference.square().mean().sqrt().item()
    adapter_top = before[:, -1, :].argmax(dim=-1).tolist()
    merged_top = after[:, -1, :].argmax(dim=-1).tolist()
    if (
        not torch.isfinite(after).all().item()
        or max_difference > 1e-3
        or rmse > 1e-4
        or adapter_top != merged_top
    ):
        raise ValueError(
            f"adapter and merged smoke logits differ: max={max_difference}, rmse={rmse}, "
            f"top={adapter_top}/{merged_top}"
        )
    merged.config.use_cache = True
    merged_dir = out / "merged"
    merged.save_pretrained(str(merged_dir), safe_serialization=True)
    for name in sorted(stage.TOKENIZER_FILES):
        shutil.copyfile(parent / name, merged_dir / name)
    return {
        "max_absolute_difference": max_difference,
        "rmse": rmse,
        "adapter_final_top_token": adapter_top,
        "merged_final_top_token": merged_top,
        "max_absolute_tolerance": 1e-3,
        "rmse_tolerance": 1e-4,
    }, num_layers


def merge_exported(parent, adapter, out, pins, manifest_digest):
    """Merge an exported two-file adapter into the pinned parent.

    No training runs. The source adapter directory is only read; its
    component SHA-256 digests are recorded before the merge and re-checked
    afterwards, and the merged inventory is bound into training.json so
    convert.py can verify it against the merged directory.
    """
    start = time.perf_counter()
    torch.set_num_threads(4)
    config = AutoConfig.from_pretrained(
        str(parent), local_files_only=True, trust_remote_code=False
    )
    if config.model_type != "llama":
        raise ValueError("expected SmolLM2 Llama architecture")
    tensors = validate_adapter(adapter, config, require_readme=False)
    if not any(
        torch.count_nonzero(tensors[k]).item() for k in tensors if k.endswith("lora_B.weight")
    ):
        raise ValueError("adapter has no learned update")
    exported_config = json.loads((adapter / "adapter_config.json").read_text())
    if exported_config.get("base_model_name_or_path") != pins["model"]:
        raise ValueError("exported adapter base model mismatch")
    adapter_files = hashes(adapter)
    tokenizer = AutoTokenizer.from_pretrained(
        str(parent), local_files_only=True, trust_remote_code=False
    )
    out.mkdir(parents=True, exist_ok=False)
    out = out.resolve(strict=True)
    (smoke, checked_layers), merge_seconds = timed(
        torch.device("cpu"), merge_parent, parent, adapter, tensors, tokenizer, out
    )
    if hashes(adapter) != adapter_files:
        raise ValueError("source adapter changed during merge")
    evidence = {
        "mode": "merge-exported-adapter",
        "parent": str(parent),
        "adapter_source": str(adapter),
        "adapter_source_unchanged": True,
        "parent_manifest_sha256": manifest_digest,
        "adapter_files": adapter_files,
        "merged_files": hashes(out / "merged"),
        "adapter_tensor_count": len(tensors),
        "lora": {"rank": RANK, "alpha": ALPHA, "targets": ["q_proj", "v_proj"]},
        "merge_smoke_logits": smoke,
        "merge_checked_layers": checked_layers,
        "merge_checked_targets_per_layer": ["q_proj", "v_proj"],
        "timings_seconds": {
            "reload_verify_merge_save": merge_seconds,
            "total": time.perf_counter() - start,
        },
        "device": "cpu",
        "platform": platform.platform(),
        "python": platform.python_version(),
        "cuda_runtime": torch.version.cuda,
        "packages": {
            p: importlib.metadata.version(p)
            for p in ("torch", "transformers", "peft", "accelerate", "safetensors")
        },
        "peak_rss_bytes": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        * (1 if platform.system() == "Darwin" else 1024),
        "cpu_threads": 4,
    }
    (out / "training.json").write_text(json.dumps(evidence, indent=2, allow_nan=False) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--parent", type=Path, required=True, help="verified local parent directory"
    )
    parser.add_argument("--out", type=Path, required=True, help="new output directory")
    parser.add_argument(
        "--adapter",
        type=Path,
        help="exported two-file adapter directory to merge on CPU without training; "
        "--device is ignored",
    )
    parser.add_argument(
        "--device", choices=("cuda", "cpu"), default="cuda", help="cpu is a slow smoke option"
    )
    args = parser.parse_args()
    if args.parent.is_symlink():
        raise ValueError("parent must not be a symlink")
    parent = args.parent.resolve(strict=True)
    out = args.out.resolve(strict=False)
    if not parent.is_dir() or parent == out or parent in out.parents:
        raise ValueError("parent must be a directory and output must be outside it")
    adapter = None
    if args.adapter is not None:
        if args.adapter.is_symlink():
            raise ValueError("adapter must not be a symlink")
        adapter = args.adapter.resolve(strict=True)
        if not adapter.is_dir():
            raise ValueError("adapter must be a directory")
        if adapter == parent or parent in adapter.parents or adapter in parent.parents:
            raise ValueError("adapter must be outside the parent directory")
        if adapter == out or adapter in out.parents or out in adapter.parents:
            raise ValueError("output must be outside the adapter directory")
    pins = stage.pins()
    stage.verify(parent, pins)
    manifest_digest = hashlib.sha256(stage.MANIFEST.read_bytes()).hexdigest()
    if adapter is not None:
        merge_exported(parent, adapter, out, pins, manifest_digest)
        return
    args.out.mkdir(parents=True, exist_ok=False)
    out = args.out.resolve(strict=True)
    device = torch.device(args.device)
    if device.type == "cuda" and (platform.system() != "Linux" or not torch.cuda.is_available()):
        raise RuntimeError("default training requires Linux and an available CUDA device")
    torch.set_num_threads(4)
    set_seed(SEED)
    if device.type == "cuda":
        torch.cuda.reset_peak_memory_stats(device)
    start = time.perf_counter()
    tokenizer = AutoTokenizer.from_pretrained(
        str(parent), local_files_only=True, trust_remote_code=False
    )
    model, load_seconds = timed(
        device,
        lambda: AutoModelForCausalLM.from_pretrained(
            str(parent),
            local_files_only=True,
            trust_remote_code=False,
            use_safetensors=True,
            torch_dtype=torch.float32,
            low_cpu_mem_usage=True,
        ),
    )
    if model.config.model_type != "llama":
        raise ValueError("expected SmolLM2 Llama architecture")
    model.to(device)
    model.config.use_cache = False
    model = get_peft_model(
        model,
        LoraConfig(
            r=RANK,
            lora_alpha=ALPHA,
            lora_dropout=0.0,
            target_modules=["q_proj", "v_proj"],
            bias="none",
            task_type=TaskType.CAUSAL_LM,
        ),
    )
    optimizer = torch.optim.AdamW(
        (p for p in model.parameters() if p.requires_grad), lr=2e-4, weight_decay=0.0
    )
    model.train()
    losses, lengths = [], []

    def train(model, optimizer):
        for question, answer in EXAMPLES:
            ids = tokenizer.apply_chat_template(
                [{"role": "user", "content": question}, {"role": "assistant", "content": answer}],
                tokenize=True,
                add_generation_prompt=False,
                return_tensors="pt",
            )
            if ids.shape[1] < 2 or ids.shape[1] > MAX_LENGTH:
                raise ValueError(f"chat sequence outside bound: {ids.shape[1]}")
            lengths.append(ids.shape[1])
            ids = ids.to(device)
            optimizer.zero_grad(set_to_none=True)
            loss = model(input_ids=ids, attention_mask=torch.ones_like(ids), labels=ids).loss
            if not torch.isfinite(loss).item():
                raise ValueError("non-finite loss")
            loss.backward()
            optimizer.step()
            losses.append(float(loss.detach().cpu()))

    _, train_seconds = timed(device, train, model, optimizer)
    adapter = out / "adapter"
    _, save_seconds = timed(device, model.save_pretrained, str(adapter), safe_serialization=True)
    tensors = validate_adapter(adapter, model.config)
    if not any(
        torch.count_nonzero(tensors[k]).item() for k in tensors if k.endswith("lora_B.weight")
    ):
        raise ValueError("adapter has no learned update")
    del optimizer, model
    if device.type == "cuda":
        torch.cuda.empty_cache()

    # Reload independently on CPU in fp32 and verify every merged target against
    # its original parent tensor plus the saved low-rank update.
    (smoke, checked_layers), merge_seconds = timed(
        torch.device("cpu"), merge_parent, parent, adapter, tensors, tokenizer, out
    )
    driver = None
    if device.type == "cuda":
        try:
            driver = subprocess.check_output(
                ["nvidia-smi", "--query-gpu=driver_version", "--format=csv,noheader"],
                text=True,
                timeout=10,
            ).strip()
        except (OSError, subprocess.SubprocessError):
            pass
    evidence = {
        "seed": SEED,
        "steps": STEPS,
        "sequence_limit": MAX_LENGTH,
        "sequence_lengths": lengths,
        "tokens": sum(lengths),
        "losses": losses,
        "optimizer": {"name": "AdamW", "learning_rate": 2e-4, "weight_decay": 0.0},
        "lora": {"rank": RANK, "alpha": ALPHA, "targets": ["q_proj", "v_proj"]},
        "timings_seconds": {
            "load": load_seconds,
            "train": train_seconds,
            "save_adapter": save_seconds,
            "reload_verify_merge_save": merge_seconds,
            "total": time.perf_counter() - start,
        },
        "device": str(device),
        "accelerator": torch.cuda.get_device_name(device) if device.type == "cuda" else None,
        "peak_accelerator_allocated_bytes": torch.cuda.max_memory_allocated(device)
        if device.type == "cuda"
        else 0,
        "peak_accelerator_reserved_bytes": torch.cuda.max_memory_reserved(device)
        if device.type == "cuda"
        else 0,
        "platform": platform.platform(),
        "python": platform.python_version(),
        "cuda_runtime": torch.version.cuda,
        "packages": {
            p: importlib.metadata.version(p)
            for p in ("torch", "transformers", "peft", "accelerate", "safetensors")
        },
        "adapter_tensor_count": len(tensors),
        "merge_smoke_logits": smoke,
        "merge_checked_layers": checked_layers,
        "merge_checked_targets_per_layer": ["q_proj", "v_proj"],
        "loss_scope": "full chat sequence, next-token shifted",
        "examples": EXAMPLES,
        "cpu_threads": 4,
        "actual_steps": len(losses),
        "peak_rss_bytes": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        * (1 if platform.system() == "Darwin" else 1024),
        "cuda_capability": list(torch.cuda.get_device_capability(device))
        if device.type == "cuda"
        else None,
        "cuda_driver": driver,
        "parent_manifest_sha256": manifest_digest,
        "adapter_files": hashes(adapter),
        "merged_files": hashes(out / "merged"),
        "parent": str(parent),
    }
    (out / "training.json").write_text(json.dumps(evidence, indent=2, allow_nan=False) + "\n")


if __name__ == "__main__":
    main()
