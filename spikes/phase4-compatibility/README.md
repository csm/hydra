# Phase 4 compatibility spike

Run two synthetic LoRA steps against the trainable SmolLM2-1.7B-Instruct parent. Validate and reload the saved adapter, verify the merge, convert the untouched parent and merged model with identical settings, and smoke-test both GGUFs. The training uses two arithmetic chats and no GSM8K rows. [Phase 4 plan](../../docs/phase-4.md#implementation-order-and-exit-checks)

## Prepare the host

Use Linux x86-64 with a CUDA 12.8-compatible NVIDIA driver for training. For a local compatibility check on Apple Silicon, use CPU training and either Metal or CPU inference. The two locked Python environments share CPython 3.12.16. Training uses PyTorch 2.7.1, Transformers 4.53.3, PEFT 0.16.0, Accelerate 1.8.1, and Safetensors 0.5.3. Conversion uses the dependency versions from the pinned llama.cpp converter. The lock records the resolved packages, source indexes, and wheel hashes for both environments. [Environment lock](uv.lock) · [PyTorch wheel variants](https://pytorch.org/get-started/previous-versions/#v271) · [CUDA 12.8 release notes](https://docs.nvidia.com/cuda/archive/12.8.0/cuda-toolkit-release-notes/)

Reserve at least 30 GiB of scratch space for the environments, model files, and build. On Linux, use a GPU with at least 16 GiB free for this initial fp32 smoke and record `nvidia-smi` before the run. Free space and memory are preparation targets. Use the recorded peak usage to set the limits for the later pilot.

From the repository root, use `uv` (tested with 0.13.10), CMake, a C++ toolchain, `curl`, and GNU `timeout` (`gtimeout` also works on macOS). Use a fresh scratch directory writable only by the operator. Prepare packages and public inputs while online.

```sh
set -eu
spike="$PWD/spikes/phase4-compatibility"
run=$(mktemp -d)
UV_PROJECT_ENVIRONMENT="$run/training" uv sync --project "$spike" --python 3.12.16 --locked --extra training
UV_PROJECT_ENVIRONMENT="$run/conversion" uv sync --project "$spike" --python 3.12.16 --locked --extra conversion
"$run/training/bin/python" "$spike/stage.py" fetch "$run/parent"
chmod a-w "$run/parent" "$run/parent"/*

llama_commit=88405c1afe4557e6e90e078650d94d61a3a568aa
curl -fL --retry 2 -o "$run/llama.tar.gz" \
  "https://codeload.github.com/ggml-org/llama.cpp/tar.gz/$llama_commit"
printf '%s  %s\n' 6d0d668d61d3fd223a78890ed6685cd412f3c118df8092ec5f45b9fea9c11759 \
  "$run/llama.tar.gz" | shasum -a 256 -c -
mkdir "$run/source"
tar -xf "$run/llama.tar.gz" --strip-components=1 -C "$run/source"

metal=OFF
if [ "$(uname -s)" = Darwin ]; then metal=ON; fi
cmake -S "$run/source" -B "$run/build" \
  -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF \
  -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=OFF \
  -DLLAMA_BUILD_TOOLS=ON -DLLAMA_BUILD_SERVER=ON -DLLAMA_OPENSSL=OFF \
  -DLLAMA_BUILD_NUMBER=13171 -DLLAMA_BUILD_COMMIT=88405c1 \
  -DGGML_OPENMP=OFF -DGGML_METAL="$metal"
cmake --build "$run/build" --target llama-server llama-quantize -j 4
```

The [parent manifest](parent.json) pins the Apache-2.0 model card, Safetensors weights, configuration, and tokenizer, including the embedded chat template. The llama.cpp archive uses the same MIT-licensed source as Phase 2. [SmolLM2 upstream revision](https://huggingface.co/HuggingFaceTB/SmolLM2-1.7B-Instruct/tree/31b70e2e869a7173562077fd711b654946d38674) · [llama.cpp b13171](https://github.com/ggml-org/llama.cpp/releases/tag/b13171)

## Run offline

Allow loopback for the inference smoke. Start with `device=cuda` and `gpu_layers=0` on Linux for CUDA training and CPU inference. On the Apple Silicon host use `device=cpu` and `gpu_layers=99` for CPU training and Metal inference. Both models use identical inference settings within a run.

```sh
unset PYTHONHOME PYTHONPATH
device=cuda
gpu_layers=0
inference_device=none
if [ "$(uname -s)" = Darwin ]; then device=cpu; gpu_layers=99; inference_device=MTL0; fi
timeout -k 30s 15m "$run/training/bin/python" "$spike/train.py" \
  --parent "$run/parent" --out "$run/trained" --device "$device"
timeout -k 30s 30m "$run/conversion/bin/python" "$spike/convert.py" \
  --parent "$run/parent" --merged "$run/trained/merged" \
  --llama-cpp "$run/source" --build "$run/build" --source-archive "$run/llama.tar.gz" \
  --out "$run/converted" --threads 2 --gpu-layers "$gpu_layers" --device "$inference_device"
```

`training.json` records steps, tokens, resource use, runtime versions and SHA-256 digests. `evidence.json` records the matched F16 and Q4_K_M conversions and verifies both local chat renders and token streams against Transformers. It also checks that quantization preserved a change in the LoRA target weights. Keep both JSON files, the run logs, `CMakeCache.txt`, and a copy of the source and environment pins for reproduction. The smoke checks establish load and execution compatibility. The held-out comparison in Phase 4 will measure model performance.

## Pilot runner

The frozen 512-step recipe uses the qualified
smoke's fp32 LoRA rank 4, alpha 8, q/v targets, AdamW at 0.0002 with no weight
decay, and batch size one. It trains one pass over all 512 training rows.
SHA-256 of the eight-byte big-endian seed followed by the
eight-byte row number orders the rows, with row number breaking ties. It
tokenizes `prompt + target` with no implicit special tokens, rejects sequences
longer than 576 tokens, and computes next-token loss on the full sequence.
The 512 retained dataset rows measured 143–544 tokens (median 233.5, p95 374,
p99 473), totaling 126,089, using the pinned tokenizer.json with SHA-256
`9ca9acddb6525a194ec8ac7a87f24fbba7232a9a15ffa1af0c1224fcd888e47c`.
Seeds are 42 and 43. Attempt IDs are positive 64-bit integers. Budgets are
512 steps, 131,072 tokens, 600 seconds, 10 GiB CUDA reserved memory and
64 MiB output. The 4,200-second lease covers transfers and recovery as well
as training. The operator memory limit must allow at least 14 GiB RSS. The
live pilot used a 16 GiB cgroup memory cap. On December 21, 2026, two EC2 L4
hosts ran the full workload
for both seeds in 132–144 s each, with 8.96–9.07 GiB peak CUDA reserved memory
and 10.95 GiB peak RSS. The runner SHA-256 was
`9ebe6a6bc4e747276c4cafa6a337cbfff23552c6594253f90641cb4623dc5248`.
CUDA runs require a
nonroot Linux process with only the `lo` interface visible, including preflight.
The operator's installed runner wrapper must enter the network namespace and
enforce local memory, disk, process, and wall limits. The runner also applies
an allocator cap, file size limit, and alarm.

Before claiming work, run the locked environment with `pilot.py --parent DIR
--preflight --device cuda`. It verifies the parent pins and runtime versions and
returns device, free/total GPU memory and parent and recipe SHA-256 values.
Run with `--parent DIR --task TASK.json --task-sha256 HEX --out NEW_DIR --device
cuda`. The authenticated caller constructs the task JSON with exactly `seed`,
`attempt`, and `shards`: 16 ordered objects containing `path`, `size`, and
`sha256` for the prepared training outputs, each with 32 rows. The caller binds
the exact task bytes and shard references to the signed assignment and provides
read-only immutable inputs. The runner checks the task and shard SHA-256 values
before parsing, rejects non-training rows and verifies the pinned parent before
loading. The trusted worker constructs task paths in its local scratch
directory and includes training rows only. Use a fresh private output directory.

`result.json` binds the task, recipe, parent manifest, seed, attempt, adapter
files, counts, runtime versions and measured resources. Hydra submits the
Safetensors weights and PEFT configuration. To independently validate and smoke-load an adapter,
use `pilot.py --parent DIR --validate-adapter ADAPTER_DIR --device cuda` in an
isolated approved environment. `ADAPTER_DIR` must hold only
`adapter_config.json` and `adapter_model.safetensors`, as `hydra training
export` writes them. The raw training output also has a `README.md` and is
refused.
