# Phase 2 inference recipe and validation

The pilot uses a fixed v1 inference recipe. Hydra can stage the model, prepare a batch from the pinned test split, publish signed work, execute replicas, and score verified observations. The Phase 1 catalog, lease, and result formats still apply to Phase 1 tasks.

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

Local `work` requires the model in the worker cache. `work-remote` can also download it from the coordinator. `stage-model` streams the local file, checks its size and both hashes, and publishes it atomically under its BLAKE3 digest. `verify-model` checks both hashes and the length again. The cache belongs to the worker account. Allow room for the staged copy, as well as any source file and concurrent import temporary files.

The default plan takes twelve zero-based rows across the test split outside the eight feasibility rows. During token preflight, rows 165 and 935 exceeded the cap. The pilot uses the first eligible following row in each case, 166 and 937. Use `--rows 55,166` for a shorter run. Each shard consumes one `ShardInput` JSON object containing its `row` and `question`. Its BLAKE3 `artifact` refers to the compact UTF-8 object in field order `row`, `question`, with no trailing newline. Serialize the `ShardInput` with `serde_json::to_vec` to reproduce those bytes. Keep the GSM8K reference answers on the coordinator and use the pinned dataset to retrieve them for scoring.

An inference `ShardOutput` records the input artifact reference, backend profile and binary SHA-256, stop reason, truncation flag, prompt and generated token counts, and completion text. The signed catalog binds the project, generation, row, input artifact, recipe version, worker order, and task order. The recipe version identifies the exact v1 configuration, which Hydra checks before accepting the catalog or executing work. The worker identity and row identify the replica through the signed ordering. The worker signs the row, generation, lease attempt, and output artifact under its enrolled Iroh key. The coordinator verifies the peer identity, the signature, the live lease, and the artifact before updating replica state.

## Run a live batch

Build with network support on each host. Generate the project signing key and coordinator endpoint key on the coordinator. Generate each worker key on its own host and give the coordinator the three public keys in the desired order. Each worker uses its own cache directory, keeps its private key, and needs a locally approved `llama-server` executable. To serve uncached workers, stage the GGUF in the coordinator's artifact cache.

```sh
cargo build --locked --release --features network
hydra=target/release/hydra
project_key=$("$hydra" keygen project.key)
"$hydra" keygen endpoint.key
"$hydra" inference publish test.jsonl plan.json coordinator project.key \
  --workers "$worker0,$worker1,$worker2" > signed-catalog.json
"$hydra" inference stage-model coordinator/artifacts model.gguf > recipe.json
"$hydra" serve-coordinator coordinator "$project_key" endpoint.key \
  --relay-url "$relay_url" --lookup-url "$lookup_url" --path-policy relay-only
```

`publish` checks the plan against the pinned dataset, stages the input artifacts, and initializes the coordinator with a 15-minute lease. It defaults to generation 1. Use a fresh coordinator directory and a higher `--generation` for a subsequent batch under the same project key. Keep this pilot to small batches. The full test split with a recipe descriptor on every task exceeds the catalog RPC size limit.

On each worker, use the `endpoint_id` from the coordinator's startup output and the approved hash for that host. Use `metal`, `arm64-cpu`, or `x86-64-cpu` for `--backend`. GPU layers default to 99 for Metal and zero for CPU. `--threads` applies to generation and prompt evaluation and defaults to one.

```sh
"$hydra" work-remote "$project_key" "$endpoint_id" replay.json worker.key worker-cache \
  --relay-url "$relay_url" --lookup-url "$lookup_url" --path-policy relay-only \
  --llama-server "$llama_server" --llama-server-sha256 "$approved_sha256" \
  --backend "$backend" --threads 2
```

The remote worker verifies its locally approved executable and fetches any missing GGUF over `hydra/bulk/1` before claiming a lease. The coordinator serves the pinned model to enrolled worker endpoints for the current signed inference catalog. Model downloads are bounded by the exact model pin. `--max-input-bytes` and the inference shard limit govern task inputs separately.

The worker keeps partial bytes under `worker-cache/partial/`. It retries transient transfer failures from the retained offset. Restart with the same cache to resume after the worker exits. Before publishing the completed model, Hydra verifies the exact size, BLAKE3 and SHA-256. An invalid existing cache entry stops preflight. A verified warm cache requires zero model payload bytes. The worker checks for file changes before each claim and rehashes the approved executable before launch. One Hydra worker can use an inference cache at a time.

`work-remote` writes a `model_transfer` line with the starting offset, received payload bytes, and time spent transferring and syncing. The worker reports its executor model verification time separately. Upgrade the coordinator before starting uncached workers. `work-remote` polls for eligible work unless `--once` is set. For a single-machine Iroh test, set `--loopback` on the coordinator and each worker, and pass the printed `loopback_addr` as `--loopback-peer` on each worker. For work without Iroh, use `hydra work coordinator "$project_key" worker.key worker-cache` with the same inference options.

`hydra status coordinator "$project_key"` shows the worker, live lease, and signed result for each replica and any final shard decision. The designated worker can recover its live lease after interruption. After expiry, that worker can claim the same replica with a new attempt. Run the worker again with the same cache and key to resume. Exact result replays leave the decision and evidence unchanged.

```sh
"$hydra" inference observations coordinator "$project_key" > observations.json
"$hydra" inference validate test.jsonl plan.json observations.json > report.json
```

## Pilot schedule

- Use the Metal Mac, Celeron NUC, and arm64 EC2 worker with one active subprocess per host. Rotate the three initial worker pairs, four shards per pair. Each worker has eight initial assignments. Run the third worker only on a disagreement or invalid initial result. This gives 24 initial executions and at most 12 tiebreaks, excluding lease retries.
- Start the 10-minute deadline before local subprocess startup and include generation and cleanup. Terminate and reap the child by the deadline, with time reserved for a forced kill. Use a 15-minute lease for a worker with a verified cached model. The slowest measured rates imply about 6.6 minutes for a 160-token prompt and a 192-token completion, before startup. Reserve up to two hours of NUC execution budget at the deadline cap if it also receives all four eligible tiebreaks.
- Capture queue and completion times, deadline hits, model cache verification and startup time, prompt and generated tokens, memory, transfer volume, and interrupted attempts. Record the EC2 CPU credit mode and balance if using a burstable instance. Keep a same-recipe single-worker baseline and exercise a worker interruption and an exact result replay. To stop a worker during inference, signal its process group so `llama-server` receives the signal too. Count useful first completions separately from retry work.

## Validate a batch

The observations file lists finalized outcomes by shard, with the initial replicas followed by the tiebreak if it ran. Each observation has `row`, the enrolled `worker` public key as hex, and an `outcome` object. An outcome has `status: "completed"` plus the `output` object, `status: "execution_failed"`, or `status: "prompt_too_long"` plus the observed `prompt_tokens`. Use an empty array to view the initial report. Workers can retry lease and transfer failures before finalizing an outcome. A conflicting record from the same worker on the same shard is an evidence error. The scorer expects a trusted coordinator export.

A vote requires an untruncated response ending in `eos` or `word` and a sole `FINAL:` line as the last nonempty line. The line must contain a signed or unsigned decimal with optional properly grouped thousands separators. The validator compares exact decimal strings after removing grouping, leading zeros, insignificant fractional zeros, and the sign from zero. A missing number, token limit, truncated response, out-of-bounds output, or failed execution supplies no vote. An output naming the wrong shard artifact is an evidence error.

Two distinct workers with equal valid values produce consensus, even when their reasoning differs. The coordinator offers a tiebreak to the third worker if the initial pair disagrees or either vote is invalid. A 2-of-3 valid match resolves the shard. Three finalized outcomes without two matching valid values leave it unresolved. The coordinator commits at most one terminal decision per project generation and row. It retains signed replica results and their verified artifacts for audit.

The report exposes initial matches over rows with two initial outcomes and lists the status and votes for every planned row. It scores each valid vote and each consensus against the GSM8K reference independently. `accuracy.correct_consensus / accuracy.assigned_rows` is the overall exact-match rate for the assigned sample. Dividing by the number of consensus rows instead gives accuracy among resolved rows. Keep the assigned denominator and unresolved count visible. This pilot measures execution and policy behavior with a small sample. Production accuracy and quorum selection require a larger evaluation.
