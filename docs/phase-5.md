# Phase 5 collaborative training plan

Measure convergence, bandwidth, and useful throughput for small-model collaborative training against a conventional baseline. The [Phase 5 roadmap](../DESIGN.md#development-roadmap) and [training strategy](../DESIGN.md#training-strategy) set the goal; build on [Phase 3 resilience](phase-3.md) and [Phase 4 model development](phase-4.md). Reuse signed catalogs, leases, the artifact cache, exact replay, and coordinator recovery. Phase 4 `TrainingV1` remains two one-shot CUDA LoRA jobs; do not change that recipe or existing catalog signing bytes. A measured negative result can complete Phase 5 if the comparisons and retained evidence are complete.

## First experiment

The project owner confirmed this experiment on January 1, 2027. Train all parameters of a randomly initialized model of about 10 million parameters, from scratch, using DiLoCo. Do not average the Phase 4 adapters. Those adapters used seeds 42 and 43, and `pilot.py` calls `set_seed` before `get_peft_model`; they do not share an adapter initialization. Full-parameter SmolLM2-1.7B is out of scope for this first run: its parent Safetensors file is 3,422,777,952 bytes, while the Phase 4 training output cap is 8,421,380 bytes and the coordinator default output limit is 128 MiB. Replication RPCs are limited to 16 MiB and transfer artifacts separately. Freeze the exact architecture, tokenizer, parameter count, and initialization seed after the compatibility smoke. Measure memory, checkpoint size, and runtime in that smoke.

Use TinyStories at Hugging Face revision `f54c09fd23315a6f9c86f9dc80f725de7d8f9c64`:

| File | Bytes |
| --- | ---: |
| `TinyStories-train.txt` | 1,924,281,556 |
| `TinyStories-valid.txt` | 19,447,282 |

SHA-256 pins for these files are required before training and are not yet recorded. Pin preprocessing, tokenizer, train shards, and held-out split too. TinyStories is licensed CDLA-Sharing-1.0; publishing a derived copy of the data triggers its share-alike terms. Publishing trained weights is a separate decision. GSM8K and GSM1k remain evaluation assets, not the Phase 5 training corpus.

Use inner AdamW and outer Nesterov, communicating after H inner steps. The [DiLoCo paper](https://arxiv.org/abs/2311.08105)'s H=500, outer learning rate 0.7, and momentum 0.9 are starting points, not evidence for this model or scale. After the compatibility smoke and before the measured pilot, freeze and sign an experiment protocol binding the model and corpus pins, H, optimizer settings, token budget, worker membership, baseline definition, and metrics. Also freeze batch and sequence sizes, precision, seeds, and evaluation schedule. Record both token and compute budgets when comparing arms.

The coordinator owns global weights, outer momentum, round number, and membership; each worker owns its local weights during a round. The first pilot resets inner AdamW state at each round so a retry is specified by its global checkpoint, shard, and recipe. Record the seed, runtime, and hardware too; this does not promise bitwise identical results across backends. This differs from the paper's persistent per-replica AdamW state. Keeping inner state is a later ablation.

Start with K=2 workers and an i.i.d. split. The first pilot waits for every enrolled worker in the round, then aggregates those updates uniformly. A missing worker leaves the round open until its lease expires and a retry can run. Do not aggregate a partial membership in the first pilot. Finish pending replay before advancing the generation. Workers persist the highest accepted generation.

Each round proceeds in this order:

1. The coordinator publishes a signed catalog generation binding the current global checkpoint hash, round number, membership, shard assignments, recipe, and H.
2. Each enrolled worker claims only its assigned shard, downloads and verifies the base checkpoint, and runs H inner AdamW steps. It submits a signed update referencing its resulting local checkpoint as a content-addressed artifact; the coordinator computes the pseudo-gradient from that checkpoint and the known base.
3. The coordinator verifies the signature, active lease, base hash, artifact size, tensor dtypes and shapes, and finite values. It aggregates valid updates uniformly, applies outer Nesterov, and commits and publishes the next checkpoint and catalog generation.
4. An exact replay of a committed update is acknowledged without applying it again. Reject an update with a stale base or retired lease; retries are at least once and do not imply identical numerical results.

A committed round includes global weights, outer momentum, round number, membership, accepted update hashes, and the signed catalog. The standby must hold these artifacts before the active reports success, so recovery cannot apply a round twice.

First prove the protocol with two loopback processes. Do not spend GPU budget until that loopback protocol works. The Oregon G/VT quota currently fits one `g6.2xlarge` at a time, and `scripts/ec2-test` refuses a second running g6. The measured pilot then uses two simultaneous L4 workers after a quota increase. Do not substitute a Mac CPU worker for one L4 in that measured pilot.

Run a conventional baseline on one host with the same initialization, corpus split, inner AdamW optimizer settings, and total token budget. Train sequentially without DiLoCo outer communication. Record any unavoidable compute or hardware differences. Measure held-out loss against tokens and wall time; payload bytes and relay counter deltas; useful tokens per second in accepted updates; and wasted tokens from stale, lost, or repeated rounds. Define timing boundaries and token accounting before running. Re-measure transfer rates on the actual paths; the Phase 1 approximately 25 MB/s figure is not a Phase 5 result.

## Protocol and artifacts

Add a versioned recipe discriminator after existing tags 1–6, with explicit bindings for the base checkpoint, round, shard, worker, optimizer settings, limits, and output schema. Preserve existing catalog versions and their canonical signing encodings. Authorize only the artifacts needed by the assigned worker and generation. Validate references and hashes before use; bound sizes and reject malformed, non-finite, or incompatible tensors before accepting an update.

Stream checkpoints and updates through the artifact cache and bulk transfer path, including replication to the standby. Do not embed them in the 16 MiB replication RPC. Raise or separately bound output limits for the new recipe; do not silently reuse the `TrainingV1` adapter limit. Persist and replicate all state needed to verify and recover a committed round before reporting success. Use public or synthetic inputs only. Workers run a locally approved runner and never project-supplied executables. Enforce the selected path policy after reconnect, as in Phase 3.

## Implementation order and exit checks

1. Prove one local DiLoCo round on a tiny synthetic model: check aggregation against a reference, reject non-finite values, and reload the resulting checkpoint and outer state.
2. Add versioned protocol types and round catalogs, scoped artifact authorization, streamed replication, and verify-recovery. Test that existing catalog signing bytes and `TrainingV1` behavior remain unchanged.
3. Exercise lease expiry and exact replay, stale-base rejection, malformed and oversized updates, and recovery of a committed round. Verify that retries or replay cannot apply an update twice and that the next generation starts from the recovered state.
4. Run the baseline and DiLoCo arms with the frozen protocol. Include a dropout or stale-update fault, account for its wasted work, and independently reconstruct the report from retained evidence. Report convergence, bandwidth, and useful throughput even if DiLoCo is worse. Phase 5 has a measurement-only exit: a complete comparison can finish the phase without a numeric loss-gap threshold.

Retain the signed protocol and catalogs, input pins and hashes, checkpoints and optimizer state, accepted results and fault records, logs, transfer and relay counters, host and software versions, and report inputs under `~/hydra-evidence/<run-name>/`, never `target/`. Seal and verify the evidence as described in [evidence retention](evidence.md); retain a verified second copy for pilot evidence. Record the path, contents, second copy, future use, and deletion condition in the handoff when the run finishes.

## Owner decisions

The project owner confirmed these choices on January 1, 2027:

- Train a randomly initialized model of about 10 million parameters from scratch.
- Use TinyStories at revision `f54c09fd23315a6f9c86f9dc80f725de7d8f9c64`.
- Prove the protocol on two loopback processes first, then run the measured pilot on two simultaneous L4 hosts after a quota increase.
- Reset inner AdamW state every round in the first pilot. Keep-state is a later ablation.
- Use a measurement-only exit: report convergence, bandwidth, and useful throughput even if DiLoCo is worse than the baseline.
- Spend no GPU budget until the loopback protocol works.

Still required before training:

- Exact architecture, tokenizer, parameter count, initialization seed, memory budget, and checkpoint budget, frozen after the compatibility smoke.
- SHA-256 pins for the TinyStories files, plus preprocessing, tokenizer, train shards, and held-out split.
- The L4 quota increase, host lifetime, and spend cap for the measured pilot.
