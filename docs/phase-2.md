# Phase 2 inference recipe and validation

The pilot uses a standalone v1 inference recipe. The Phase 1 catalog, lease, and result signature formats still apply to Phase 1 tasks. The current Hydra CLI stages and verifies the model, prepares shard plans, and scores coordinator evidence offline. Live inference will need a worker executor and coordinator support for replica assignments.

## Pinned execution

| Component | Pin |
| --- | --- |
| Backend | llama.cpp `b13171`, source commit `88405c1afe4557e6e90e078650d94d61a3a568aa` |
| Model | SmolLM2-1.7B-Instruct Q4_K_M GGUF, revision `2d4a76a30b4af41ecd395c35725ac11688d4cfe4` |
| Model content | 1,055,609,536 bytes, SHA-256 `decd2598bc2c8ed08c19adc3c8fdd461ee19ed5708679d1c54ef54a5a30d4f33`, BLAKE3 `0ec708d861c8ea8d229a60ca7c642e4730860fc157320e0c31fd31146a911733` |
| Dataset | GSM8K `test.jsonl`, revision `b0bb162abedc65e1fdd8e93ed090fd7598ee68bc`, SHA-256 `3730d312f6e3440559ace48831e51066acaca737f6eabec99bccb9e4b3c39d14` |

The [feasibility spike](../spikes/phase2-inference/README.md#pinned-inputs) links the upstream files and lists build flags for Metal, arm64 CPU, and SSE4.2 without AVX. Enroll each worker with a locally installed `llama-server` and an operator-approved SHA-256 for that executable. Verify the executable against that pin before launching it. Record the binary hash, backend profile, thread count, and GPU offload with the run. Use the fixed recipe for model and generation settings.

Bind the subprocess to loopback and use `--api-key-file` with a private per-process credential file. Set fixed server options explicitly and strip `LLAMA_ARG_*` environment overrides. Use one slot, a 512-token context, and batch and microbatch sizes of 128. Disable Flash Attention, context shift, prompt and RAM caching, and idle-slot caching. The [protocol renderer](../crates/protocol/src/inference.rs) fixes the ChatML prompt. Count tokens with `/tokenize` using `add_special: true` and `parse_special: true`, the same settings as the pinned server's `/completion`. Report a prompt over 160 tokens as incompatible. Send a nonstreaming completion with seed 42, temperature 0, top-k 1, a maximum of 192 generated tokens, and stop word `<|im_end|>`.

## Stage the model and prepare a batch

Download the pinned GGUF and the raw pinned `test.jsonl` using the links above. From the repository root, build Hydra and run these commands with paths to your local files and a worker-owned cache directory.

```sh
cargo build --locked --release
hydra=target/release/hydra
"$hydra" inference stage-model worker-cache model.gguf > recipe.json
"$hydra" inference verify-model worker-cache recipe.json
"$hydra" inference plan test.jsonl recipe.json > plan.json
```

Stage the same model before a worker claims inference work. Staging streams the local file, checks its size and both hashes, and publishes it atomically under its BLAKE3 digest. `verify-model` checks both hashes and the length again. The cache belongs to the worker account. Allow room for the downloaded file, staged copy, and any concurrent import temporary files. The pilot uses local pre-staging for the roughly 1 GB model. The default 128 MiB bulk-input limit applies to the small shard artifacts. Measure cold network transfer separately before admitting uncached workers.

The default plan takes twelve zero-based rows across the test split outside the eight feasibility rows. During token preflight, rows 165 and 935 exceeded the cap. The pilot uses the first eligible following row in each case, 166 and 937. Use `--rows 55,166` for a shorter run. Each shard consumes one `ShardInput` JSON object containing its `row` and `question`. Its BLAKE3 `artifact` refers to the compact UTF-8 object in field order `row`, `question`, with no trailing newline. Serialize the `ShardInput` with `serde_json::to_vec` to reproduce those bytes. Keep the GSM8K reference answers on the coordinator and use the pinned dataset to retrieve them for scoring.

An inference `ShardOutput` records the input artifact reference, backend profile and binary SHA-256, stop reason, truncation flag, prompt and generated token counts, and completion text. Future signed task catalogs should bind the recipe and shard artifact. Authenticated submission must bind project, generation, logical shard, replica, lease attempt, worker identity, and output artifact before the coordinator can produce trusted observations.

## Pilot schedule

- Use the Metal Mac, Celeron NUC, and arm64 EC2 worker with one active subprocess per host. Rotate the three initial worker pairs, four shards per pair. Each worker has eight initial assignments. Run the third worker only on a disagreement or invalid initial result. This gives 24 initial executions and at most 12 tiebreaks, excluding lease retries.
- Start the 10-minute deadline before local subprocess startup and include generation and cleanup. Terminate and reap the child by the deadline, with time reserved for a forced kill. Use a 15-minute lease for a worker with a verified cached model. The slowest measured rates imply about 6.6 minutes for a 160-token prompt and a 192-token completion, before startup. Reserve up to two hours of NUC execution budget at the deadline cap if it also receives all four eligible tiebreaks.
- Capture queue and completion times, deadline hits, model cache verification and startup time, prompt and generated tokens, memory, transfer volume, and interrupted attempts. Record the EC2 CPU credit mode and balance if using a burstable instance. Keep a same-recipe single-worker baseline and exercise a worker interruption and an exact result replay. Count useful first completions separately from retry work.

## Validate a batch

Use `hydra inference validate test.jsonl plan.json observations.json > report.json`. The observations file is an array ordered by coordinator acceptance of each finalized replica outcome. Each observation has `row`, the enrolled `worker` public key as hex, and an `outcome` object. An outcome has `status: "completed"` plus the `output` object, `status: "execution_failed"`, or `status: "prompt_too_long"` plus the observed `prompt_tokens`. Use an empty array to view the initial report. Lease and transport failures can be retried before an outcome is finalized. An exact replay of a finalized observation is idempotent. A conflicting record from the same worker on the same shard is an evidence error. This command expects a trusted coordinator export with identity, lease, and artifact checks already performed.

A vote requires an untruncated response ending in `eos` or `word` and a sole `FINAL:` line as the last nonempty line. The line must contain a signed or unsigned decimal with optional properly grouped thousands separators. The validator compares exact decimal strings after removing grouping, leading zeros, insignificant fractional zeros, and the sign from zero. A missing number, token limit, truncated response, out-of-bounds output, or failed execution supplies no vote. An output naming the wrong shard artifact is an evidence error.

Two distinct workers with equal valid values produce consensus, even when their reasoning differs. Use a distinct third worker if the initial pair disagrees or either vote is invalid. A 2-of-3 valid match resolves the shard. Three finalized outcomes without two matching valid values leave it unresolved. The coordinator should commit at most one consensus result per project generation and logical shard and retain replica observations for audit.

The report exposes initial matches over rows with two initial outcomes and lists the status and votes for every planned row. It scores each valid vote and each consensus against the GSM8K reference independently. `accuracy.correct_consensus / accuracy.assigned_rows` is the overall exact-match rate for the assigned sample. Dividing by the number of consensus rows instead gives accuracy among resolved rows. Keep the assigned denominator and unresolved count visible. This pilot measures execution and policy behavior with a small sample. Production accuracy and quorum selection require a larger evaluation.
