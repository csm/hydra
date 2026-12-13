# Phase 2 inference feasibility

This experiment compares local inference on Apple Silicon Metal, an x86-64 Celeron without AVX, and AWS Graviton arm64 using the public GSM8K test split. The Phase 2 distributed batch still needs to exercise artifact transfer, leases, validation, and deduplication together.

## Pinned inputs

| Input | Upstream revision | SHA-256 |
| --- | --- | --- |
| [llama.cpp b13171 source](https://github.com/ggml-org/llama.cpp/releases/tag/b13171) | `88405c1afe4557e6e90e078650d94d61a3a568aa` | `6d0d668d61d3fd223a78890ed6685cd412f3c118df8092ec5f45b9fea9c11759` |
| [SmolLM2-1.7B-Instruct Q4_K_M GGUF](https://huggingface.co/HuggingFaceTB/SmolLM2-1.7B-Instruct-GGUF/blob/2d4a76a30b4af41ecd395c35725ac11688d4cfe4/smollm2-1.7b-instruct-q4_k_m.gguf) | `2d4a76a30b4af41ecd395c35725ac11688d4cfe4` | `decd2598bc2c8ed08c19adc3c8fdd461ee19ed5708679d1c54ef54a5a30d4f33` |
| [GSM8K `test.jsonl`](https://github.com/openai/grade-school-math/blob/b0bb162abedc65e1fdd8e93ed090fd7598ee68bc/grade_school_math/data/test.jsonl) | `b0bb162abedc65e1fdd8e93ed090fd7598ee68bc` | `3730d312f6e3440559ace48831e51066acaca737f6eabec99bccb9e4b3c39d14` |

Download the [source archive by commit](https://codeload.github.com/ggml-org/llama.cpp/tar.gz/88405c1afe4557e6e90e078650d94d61a3a568aa), the model, and the raw dataset. Verify the files with `shasum -a 256` on macOS or `sha256sum` on Linux before use. Extract the source to `source/` with its top-level directory stripped. `b13171` is an upstream prerelease build tag. The build labels below let `llama-server --version` identify the source archive without Git metadata.

```sh
build_server() {
  cmake -S source -B build \
    -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF \
    -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=OFF \
    -DLLAMA_BUILD_TOOLS=ON -DLLAMA_BUILD_SERVER=ON -DLLAMA_OPENSSL=OFF \
    -DLLAMA_BUILD_NUMBER=13171 -DLLAMA_BUILD_COMMIT=88405c1 \
    "$@" && cmake --build build --target llama-server -j 2
}
```

Call `build_server` with the flags for the target, such as `build_server -DGGML_METAL=ON` on the Mac.

| Target | Extra CMake arguments |
| --- | --- |
| Apple Silicon | `-DGGML_METAL=ON` |
| Graviton2 | `-DGGML_NATIVE=OFF -DGGML_CPU_ARM_ARCH=armv8.2-a+dotprod -DGGML_METAL=OFF -DGGML_OPENMP=OFF` |
| Celeron N4020 | `-DGGML_NATIVE=OFF -DGGML_SSE42=ON -DGGML_AVX=OFF -DGGML_AVX2=OFF -DGGML_FMA=OFF -DGGML_F16C=OFF -DGGML_BMI2=OFF -DGGML_OPENMP=OFF` |

Hash the built executable and verify the hash again after copying it to the target host. With Python 3.10 or later, run the harness from the repository root. Use `--gpu-layers 0` on CPU and `--gpu-layers 99` on Metal. Use `--rows 0 113` for the smaller matched sample, or `--smoke` for only the first row. Both settings default to two repeats at each thread count.

```sh
python3 spikes/phase2-inference/benchmark.py \
  --server build/bin/llama-server --model model.gguf --dataset test.jsonl \
  --output result.json --gpu-layers 99
```

## Measurement method

The harness runs zero-based rows `0, 113, 271, 479, 683, 907, 1123, 1318` in that order, twice at one inference thread and twice at two. Each thread setting starts a fresh server on loopback with one slot, context length 512, batch and microbatch size 128, and Flash Attention and prompt caching disabled. Requests use the model's ChatML format, brief calculations, a synthetic formatting example, seed 42, temperature 0, top-k 1, and a cap of 192 output tokens. The server reports prompt and generation timings separately. The harness also records request wall times, time to `/health` readiness, and process peak RSS. Model hash verification reads the file before startup, so readiness times represent starts after that read and include server and backend initialization and warmup. RSS measures the process and does not capture all system or GPU memory use.

For scoring, an EOS or stop-word response supplies a vote only when its last nonempty line is the sole `FINAL:` line and contains a signed or unsigned number with optional decimal fraction and correctly grouped commas. Normalization preserves exact decimal values. Truncated output or a missing or malformed answer supplies no vote. Score valid numbers against the GSM8K reference separately from replica agreement.

Two Mac-only pilot prompts informed the final prompt. An answer-only instruction produced eight parseable but incorrect answers. A step-by-step instruction produced two parseable answers, several formatting failures, and a generation cap hit. The cross-host experiment uses one fixed prompt with a short synthetic example. The eight rows are a feasibility sample and were also seen during prompt development. Use untouched rows to evaluate accuracy before setting a production validation policy.

## December 12, 2026 run

| Host | Build environment | `llama-server` SHA-256 |
| --- | --- | --- |
| Mac, Apple M3 Max, 48 GiB, macOS 26.5.2 | AppleClang 17.0.0; Metal offloaded all 25 layers | `25d47eb02d6a523993363478b12e1b4e7df8c564952e86426dacde14ae823c86` |
| NUC, Celeron N4020, 4 GiB, Ubuntu 22.04.5, kernel 5.8.18-glk | GCC cross-compiler 11.4.0 in Ubuntu 22.04; SSE4.2 without AVX | `5a70d87a4fc8da325bcdbf31d3a5035e92f16b76af8920340aa8ab8c03d52c8e` |
| EC2 `t4g.small`, Graviton2, 2 GiB, Ubuntu Server Minimal 24.04.5, kernel 7.0.0-1021-aws, `us-west-2` | GCC 12.2.0 in an arm64 Debian 12 container; NEON and dot product instructions | `44c63a23db1b2da4aa672f43a74fdd9f3168c70275b58e3c9ed485272a148ca2` |

The matched comparison uses rows `0` and `113`. I reduced the NUC sample after the first one-thread request took about 145 seconds. The two first-pass requests came from the original run. The one-thread repeat started a fresh server, and both two-thread repeats used the same server. The harness terminated the original subprocess after its next request began, so the early stop exercised its kill fallback. The throughput comparison includes completed requests only.

EC2 used Standard CPU credits. The sampled balance fell from 1.49 credits at 18:00 PST to 0.06 credits at 18:10 PST while the benchmark was running. A 15-minute run limit interrupted the second two-thread pass, so I resumed rows `1123` and `1318` in a fresh process with the same settings. The reported throughput describes this burst-limited run. [AWS Standard CPU credit behavior](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/burstable-performance-instances-standard-mode.html)

All three hosts fit the model and completed the matched sample. Each throughput and latency figure below is the median of four requests per thread count. Startup and load ranges cover all processes used for the measured sample, including resumed passes.

| Host | Threads | Prompt tok/s | Generated tok/s | Request wall time | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mac | 1 | 2,419 | 197.9 | 0.079 s | 1,235 MiB |
| Mac | 2 | 2,425 | 197.0 | 0.079 s | 1,233 MiB |
| NUC | 1 | 1.00 | 0.865 | 120.1 s | 1,156 MiB |
| NUC | 2 | 1.25 | 1.010 | 96.6 s | 1,156 MiB |
| EC2 | 1 | 10.88 | 6.65 | 11.9 s | 1,577 MiB |
| EC2 | 2 | 4.22 | 2.06 | 31.6 s | 1,597 MiB |

| Host | Server ready | Model load through warmup |
| --- | ---: | ---: |
| Mac | 0.21–0.22 s | 0.13–0.14 s |
| NUC | 5.54–13.40 s | 5.32–13.17 s |
| EC2 | 4.78–17.16 s | 4.55–17.03 s |

The NUC took 82.6–144.9 seconds per matched request even though each response used only seven generated tokens. Neither Linux host recorded an OOM kill during the run. EC2 had no swap and at least one active measurement of about 386 MiB available system memory. The NUC recorded no additional swap-outs, and the Hydra relay and DNS units were active after the test. Longer prompts, concurrent requests, and sustained unattended throughput remain unverified.

All repeated generations had identical token sequences on the same host, including when comparing one and two threads. Across hosts, Mac and NUC agreed on both matched answers. EC2 agreed with them on one. All the matched answers were wrong. Across the eight-row Mac and EC2 samples, both platforms returned the same valid answer on 3/8 rows at each configuration. Mac had 7/8 valid and 1/8 correct, and EC2 had 8/8 valid and 0/8 correct. The rows and repeat runs give feasibility evidence for this prompt, with too few distinct cases to estimate model accuracy or set a production quorum.

The Python harness passed `python3 -m py_compile`, nine extractor fixtures, a startup failure and cleanup check, and a live Mac run of `--rows 113 --threads 2 --repeats 1`. The run records verified the pinned input hashes, enabled greedy settings, and zero reused prompt tokens on all three hosts. The EC2 workflow's `down` command removed the stack, root volume, and security group. AWS confirmed the instance was terminated. The NUC scratch directory was removed and the Hydra relay and DNS units were active.

## Initial distributed settings

- Use one prompt per shard while measuring retry cost. Cap templated inputs at 160 tokens and generation at 192 tokens for the initial test. Treat longer inputs as incompatible with this recipe and report them explicitly.
- Start with a 10-minute execution deadline on workers with the model cached. At the NUC's initial one-thread rates of roughly 0.95 prompt tokens/s and 0.85 generated tokens/s, a 160-token prompt and 192-token completion would take about 6.6 minutes of inference. Include model startup and room for contention. Pre-stage the model before claiming a task and set a 15-minute lease for the first test. Measure cold transfer and lease renewal separately before scheduling a larger batch.
- Start with two distinct workers per shard. On disagreement or an invalid response, send the shard to a third worker. Require two matching valid answers for consensus and preserve unresolved rows for reporting. Use the test split's reference answers at the coordinator to score correctness separately. Keep incorrect and unresolved rows visible in reporting so the final score represents the assigned sample.
