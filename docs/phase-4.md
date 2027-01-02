# Phase 4 model development plan

Produce a versioned SmolLM2-1.7B-Instruct candidate by running two independent LoRA fine-tunes on GSM8K, then compare the selected candidate with its unchanged parent on a fixed GSM1k test sample. The first pilot uses public inputs, two independent training hosts, and three enrolled evaluation workers across at least two hardware profiles. A signed candidate manifest and a report that an independent operator can regenerate from retained evidence are the Phase 4 deliverables. Store, seal, verify, and copy retained evidence outside the repository using the [evidence retention guide](evidence.md). The pilot can complete if the candidate scores worse than the parent.

Reuse Hydra's signed catalogs and results, verified artifact cache, lease and outbox replay, and coordinator recovery. Phase 2 implements GSM8K scoring against one fixed model; Phase 3 adds elastic replicas and replicated coordinator state. Dataset preparation, capability-aware training, and model-bound evaluation are new work. [Phase 2 guide](phase-2.md) · [Phase 3 design](phase-3.md)

## Dataset preparation

Use OpenAI's original GSM8K JSONL files from revision `b0bb162abedc65e1fdd8e93ed090fd7598ee68bc`. Record the upstream license and preserve the original file bytes. The test file matches Phase 2's pin. [Upstream license](https://github.com/openai/grade-school-math/blob/b0bb162abedc65e1fdd8e93ed090fd7598ee68bc/LICENSE) · [Phase 2 pins](phase-2.md#pinned-execution)

| File | Bytes | Rows | SHA-256 |
| --- | ---: | ---: | --- |
| [train.jsonl](https://github.com/openai/grade-school-math/blob/b0bb162abedc65e1fdd8e93ed090fd7598ee68bc/grade_school_math/data/train.jsonl) | 4,166,206 | 7,473 | `17f347dc51477c50d4efb83959dbb7c56297aba886e5544ee2aaed3024813465` |
| [test.jsonl](https://github.com/openai/grade-school-math/blob/b0bb162abedc65e1fdd8e93ed090fd7598ee68bc/grade_school_math/data/test.jsonl) | 749,738 | 1,319 | `3730d312f6e3440559ace48831e51066acaca737f6eabec99bccb9e4b3c39d14` |

Use GSM8K train for training and development. Retain GSM8K test for the historical audit. Use Scale AI's full GSM1k release at revision `bc09569d09a614b9b530edc7f076fb214ac10493` for held-out evaluation. Its original `data/test/data-00000-of-00001.arrow` is 389,520 bytes, contains 1,205 rows, and has SHA-256 `bf7b848f2badbdcb138d6fbc1f246a1902337ce4c00cc079e4f35baf8ed10764`. The Arrow IPC stream contains `question` as UTF-8 string and `answer` as signed 64-bit integer. The generated dataset card describes `answer` as a string. Verify the pinned original bytes and actual schema on intake. [GSM1k release](https://huggingface.co/datasets/ScaleAI/gsm1k/tree/bc09569d09a614b9b530edc7f076fb214ac10493) · [Source file](https://huggingface.co/datasets/ScaleAI/gsm1k/blob/bc09569d09a614b9b530edc7f076fb214ac10493/data/test/data-00000-of-00001.arrow)

Scale AI publishes the full dataset on Hugging Face, and its paper identifies MIT as the intended license for the full release. The Phase 4 pilot uses the pinned release on enrolled workers under the project owner's control. [NeurIPS paper, Section 3](https://papers.nips.cc/paper_files/paper/2024/file/53384f2090c6a5cac952c598fd67992f-Paper-Datasets_and_Benchmarks_Track.pdf#page=4) · [Pinned repository files](https://huggingface.co/datasets/ScaleAI/gsm1k/tree/bc09569d09a614b9b530edc7f076fb214ac10493)

Use the source file hash, split identifier (`gsm8k-train`, `gsm8k-test`, or `gsm1k-test`), and zero-based row as the source identity. Number Arrow rows in stream order across record batches. For duplicate detection across all three files, normalize questions using Unicode 16.0.0 NFC, fold runs of characters with the `White_Space` property to one ASCII space, and trim leading and trailing ASCII spaces. Exclude every member of a cross-source duplicate group. Exclude held-out questions with recorded use in Hydra's earlier work, including any exact normalized duplicates. For each remaining within-source group, retain the lowest source row. Publish exclusion lists and counts. The audit covers exact normalized matches and documented Hydra exposure. Upstream model exposure and paraphrased overlap remain unknown. [Unicode 16.0.0 properties](https://www.unicode.org/Public/16.0.0/ucd/PropList.txt) · [Earlier batches](handoff-history.md)

Rank eligible rows independently for GSM8K train and GSM1k test by lexicographic order of the raw BLAKE3 digest, breaking ties by source row. Hash the concatenation of ASCII `hydra-phase4-selection-v1`, a zero byte, a 32-byte seed, the 32 raw SHA-256 source-hash bytes, one unsigned byte of split-name length, the ASCII split name, and the zero-based row as an unsigned 64-bit big-endian integer. Use seed `000000000000000000000000000000000000000000000000000000000000002a` and bind it to the signed manifest. Use the first 512 ranked GSM8K train rows for training and the next 64 for development. Use the first 96 ranked GSM1k rows for the final comparison and the first 12 of those for the single-host reference. Freeze the exclusions and resulting row lists before training. The coordinator retains evaluation labels for scoring, and evaluation worker inputs contain questions only.

Implement one built-in preprocessing recipe. It validates bounded UTF-8 JSONL records, preserves the source identity, and emits canonical shards in source-row order. Intake of the original GSM1k Arrow stream runs offline at the coordinator with a pinned parser and dependencies, no downloaded code, and explicit file, batch, row, string, memory and execution limits. Verify the source bytes and digest before parsing; require the pinned schema, 1,205 rows, non-null UTF-8 questions and non-null nonnegative int64 answers, and reject malformed or oversized input deterministically. Encode each integer label canonically as ASCII decimal (`0` or a nonzero digit followed by digits), with no sign, whitespace, or leading zeros. Record parser version, dependencies and binary or package hashes, limits, schema, and deterministic rejection rules in the signed manifest. The recipe fixes the tokenizer, prompt and target encoding, record and shard size limits, and stable rejection reasons. The coordinator computes the selection and checks that worker shards cover it exactly once. It independently rebuilds each shard from the verified source and compares its size and digest before admitting it into the signed dataset manifest. An independent host must reproduce the manifest and shard bytes. The manifest binds immutable source pins, parser pins, split and row lists, exclusions, recipe, and ordered artifact references. Keep held-out labels outside the training bundle.

### Build and reproduce the dataset

Fetch and retain the three pinned files above. Keep the original GSM8K license with distributed source records. Set up the hash-locked [offline intake environment](../scripts/phase4-dataset/README.md) and build Hydra with `--features network` for remote workers. Run the coordinator commands from the repository root with a private working directory and `umask 077`. Use the same source options for each dataset command. Generate a project key and collect the public keys of the enrolled workers using `hydra keygen` on their hosts.

```sh
hydra dataset stage "$coordinator" "$project_key_file" --worker "$worker_key" \
  --python "$intake_python" --gsm8k-train "$train" --gsm8k-test "$test" \
  --gsm1k-test "$arrow" > "$catalog"
hydra init "$coordinator" "$project_key" "$catalog"
```

Run the workers with `hydra work` or [serve over Iroh and run `hydra work-remote`](phase-1.md#run-a-coordinator-and-worker-over-iroh). Repeat `--worker` at staging to enroll multiple workers. Run `hydra status` and finish all 18 tasks before sealing. The coordinator checks each output against a fresh run of the recipe on the verified task input. Then `seal` runs intake again and verifies all committed shard bytes against the original pinned files. Use a separate private cache for evaluation artifacts.

```sh
hydra dataset seal "$coordinator" "$project_key_file" "$manifest" \
  --private-cache "$evaluation_cache" --python "$intake_python" \
  --gsm8k-train "$train" --gsm8k-test "$test" --gsm1k-test "$arrow"
hydra dataset reproduce "$project_key" "$manifest" "$reproduced_cache" \
  --python "$intake_python" --gsm8k-train "$train" --gsm8k-test "$test" \
  --gsm1k-test "$arrow" > reproduced.json
cmp "$manifest" reproduced.json
```

Run `reproduce` on the independent host with a fresh private cache, its own verified copies of the sources, and the matching checkout. It verifies the signature against the supplied project key before rebuilding all artifacts. Compare SHA-256 for corresponding cache files across the two hosts. The training and development artifacts are in the coordinator cache. The private evaluation cache holds three question-only shards and one label file, plus the three raw question-only inputs. The dataset preparation catalog distributes GSM8K training and development work. The evaluation stage uses the separately verified GSM1k shards.

### Dataset recipe and manifest v1

- **Shards.** The builder sorts selected rows by source row within each split and makes 32-row shards in training, development, and evaluation order. Training and development task IDs start at zero in that order. JSONL records end with LF and bind a lowercase source SHA-256, source split, and zero-based source row. The recipe rejects wrong field types or unexpected fields, out-of-order or duplicate identities, missing training answers, any evaluation answer, and tokenizer control tokens in source text. It limits a record to 64 KiB, a shard to 1 MiB in either direction, and a shard to 1,024 rows.
- **Text encoding.** `DatasetPreprocessV1` renders the Phase 2 ChatML prompt and preserves GSM8K reasoning before the `####` delimiter. It removes digit grouping and leading zeros from the final integer and emits `FINAL: <integer>` followed by `<|im_end|>`. The tokenizer is the pinned parent `tokenizer.json`. A downstream runner tokenizes the rendered UTF-8 text with that tokenizer and adds no implicit BOS or EOS tokens.
- **Signature.** The envelope carries the manifest and the signer's public key, version, body length and BLAKE3 digest, and Ed25519 signature. The body is compact UTF-8 JSON in manifest struct-field order with evidence object keys sorted recursively. Sign the ASCII domain `hydra/dataset`, a zero byte, the version as a big-endian u16, the 32 raw digest bytes, and the body length as a big-endian u64. The user-facing envelope is pretty-printed JSON ending with LF. Every shard input and output and the separate evaluation label file have size and BLAKE3 references in the body.

## Independent fine-tuning

Start with one locally installed Linux/CUDA runner using pinned PyTorch, Transformers, and PEFT. Qualify the exact runner and a representative forward, backward, save, and load cycle on two independent hosts. Each operator approves the runner and sets local memory, disk, execution time, and process limits. Check those limits and device compatibility before claiming. Run offline with verified read-only inputs and a bounded output directory. Load approved formats only, with remote model code and project-supplied executables disabled. Record the package, binary and accelerator versions, exact parent weights and tokenizer files, and their hashes and licenses. [SmolLM2-Instruct upstream model](https://huggingface.co/HuggingFaceTB/SmolLM2-1.7B-Instruct) · [PEFT LoRA documentation](https://huggingface.co/docs/peft/en/package_reference/lora)

The operator verifies the trainable Safetensors parent, then smoke-tests LoRA training, adapter validation, and merge into those same weights. Convert and quantize the untouched parent and merged candidate to Q4_K_M using the same pinned toolchain and options. Load both in the approved llama.cpp build and check the tokenizer, chat template and completion path on the intended evaluation profiles. Record all artifact hashes and conversion settings. The matched conversion of the untouched parent supplies the comparison baseline. Phase 2's published GGUF is a compatibility reference. A failed training, merge, or inference smoke test blocks publication of the pilot catalogs.

Freeze one measured recipe. Pin the LoRA targets and rank, optimizer and schedule, shuffle algorithm, sequence and batch sizes, and step, token, and resource budgets. Lease one whole run per seed, 42 and 43, to distinct eligible hosts. Each seed has at most two attempts. Restart interrupted training from the beginning after lease expiry, reject stale attempts, and acknowledge an exact signed replay without changing the committed result. Use the first valid committed result per seed. Score both candidates on the 64 development rows with the matched inference pipeline and select the higher exact-match score, breaking ties by lower seed. Preserve the attempt history and development scores. Run the test comparison only after selection is locked.

Use the existing signed output reference to bind a bounded result descriptor with the adapter reference, recipe and input digests, seed, attempt, runtime, effective step/token counts, and measured resources. Extend artifact upload and recovery to verify the referenced adapter before committing the descriptor. Check the adapter's Safetensors keys, shapes, dtypes, and byte limits against the recipe and reject non-finite weights. Check in isolation that the adapter loads against the pinned parent and passes smoke inference. The worker signature and artifact digests establish attribution and integrity. The development and test reports establish measured performance.

### Stage and run the training catalog

Qualify the [pilot runner](../spikes/phase4-compatibility/README.md#pilot-runner) on both L4 hosts first. Both hosts passed on December 21, 2026. Prepare the pinned parent and lockfile environment locally on each host, then enroll a different worker key for each seed. Set up an operator-owned launcher at an absolute path that enters the worker's resource and loopback-only network sandbox, then uses `exec` to run the locked Python with the received arguments. Mount the verified parent read-only in that sandbox. The training process runs as an unprivileged user. The Iroh worker stays outside the sandbox to transfer packages. The checked-in host setup, launcher, AppArmor profile, and service scripts live in [scripts/phase4-l4](../scripts/phase4-l4/README.md).

```sh
umask 077
hydra training stage "$coordinator" "$project_key_file" "$manifest" "$dataset_cache" \
  --generation "$generation" --seed-42-worker "$worker_42" --seed-43-worker "$worker_43" > "$catalog"
hydra init "$coordinator" "$project_key" "$catalog"
```

The dataset cache is the artifact cache from dataset preparation or reproduction. Staging packages only its 16 training shards. The catalog signs the designated worker and seed, and the task input binds the sealed dataset file, exact runner bundle, recipe, parent manifest, device requirement, and ordered shard references. Use the ordinary `hydra work` or `hydra work-remote` command with `--training-python "$launcher" --training-parent "$parent_dir"`. Hydra runs CUDA preflight before requesting a training lease. A live retry reuses its attempt ID, and a replacement after expiry consumes one of the two attempts for that seed. `hydra status` shows the recorded attempt IDs. Each attempt has a 600-second runner limit within a 4,200-second lease that also covers transfers and recovery. The operator sandbox must allow at least 14 GiB RSS. The live pilot used a 16 GiB cgroup memory cap.

The signed result references one package containing the descriptor, PEFT configuration, and Safetensors weights. The active coordinator and standby verify the component digests, configuration, tensor layout and weights. Export a committed adapter with `hydra training export "$coordinator" "$project_key" 42 "$adapter_directory"`. Retain the JSON evidence printed on stdout and use the approved runner's isolated `--validate-adapter` command to verify the exported adapter against the parent before conversion and development scoring. Compare two exported adapters with `hydra training compare "$adapter_a" "$adapter_b"`, which prints deterministic difference metrics in canonical JSON without a pass/fail verdict.

### Score development rows and select the candidate

Merge each exported adapter into the pinned parent using the locked training environment on CPU. The merge reloads the parent in fp32, checks all 48 target weights and the smoke logits, and writes `merged/` and a `training.json` with the adapter component SHA-256 digests and the merged inventory. The command reads the exported adapter directory, whose only entries are `adapter_config.json` and `adapter_model.safetensors`.

```sh
unset PYTHONHOME PYTHONPATH
"$training_python" spikes/phase4-compatibility/train.py \
  --parent "$parent_dir" --adapter "$seed_42_adapter" --out "$seed_42_merge" --device cpu
"$training_python" spikes/phase4-compatibility/train.py \
  --parent "$parent_dir" --adapter "$seed_43_adapter" --out "$seed_43_merge" --device cpu
```

Run `convert.py` with `--merged` pointing at each new `merged/` directory. It defaults `--training-evidence` to the sibling `training.json` and verifies `merged_files` against the directory before converting.

Convert and quantize both merged candidates to Q4_K_M. Sign the [evaluation protocol](#stage-serve-and-reconstruct-the-evaluation) first. Set `$dataset_cache` to the dataset coordinator's artifact cache or a reproduced cache. Seal writes only the evaluation shards to the private cache. Export the 64 development prompts from `$dataset_cache`. The export has the same shape as the evaluation export and no targets. Run the [offline preflight](../scripts/phase4-eval/README.md) with `--split development`. It puts the seed 42 model in the report's `parent` slot and the seed 43 model in its `candidate` slot, and it writes `"split": "development"`.

```sh
hydra dataset export-development "$project_key" "$manifest" "$dataset_cache" > "$dev_export"
python3 scripts/phase4-eval/preflight.py --split development --export "$dev_export" \
  --server "$llama_server" --seed-42 "$seed_42_gguf" --seed-43 "$seed_43_gguf" \
  --output "$dev_preflight" --context-tokens 512 --prompt-tokens 320 --generation-tokens 192
```

Stage four catalogs: `seed-42-0`, `seed-42-1`, `seed-43-0`, and `seed-43-1`. Each holds 32 rows and uses generations `$dev_first` through `$dev_first + 3`. Staging checks the protocol, preflight, and profiles. It verifies both committed adapters against the training coordinator, then checks the merge and conversion records against each adapter, the pinned parent, and the staged GGUFs. Pass both sets of records in seed order. The v2 development run binds the resulting lineage in all four signed catalogs. Initialize and serve the catalogs in order. Finish pending result replay before you advance the generation.

```sh
hydra inference evaluation develop stage "$project_key_file" "$manifest" "$dataset_cache" "$dev_stage" \
  --protocol "$protocol" --seed-42 "$seed_42_gguf" --seed-43 "$seed_43_gguf" \
  --training-coordinator "$training_coordinator" \
  --merge-records "$seed_42_merge/training.json" "$seed_43_merge/training.json" \
  --conversion-records "$seed_42_conversion/evidence.json" "$seed_43_conversion/evidence.json" \
  --preflight "$dev_preflight" --profiles "$profiles" --workers "$workers_csv" --generation "$dev_first"
hydra inference evaluation develop init "$dev_stage" "$project_key" "$seed_42_0" seed-42-0
hydra inference evaluation develop select "$dev_stage" "$project_key" "$manifest" "$dataset_cache" \
  --coordinators "$seed_42_0" "$seed_42_1" "$seed_43_0" "$seed_43_1" > "$selection"
```

Selection verifies the dataset, protocol, run binding, catalogs, coordinator snapshots and signed votes as the test report does. It scores each seed with all 64 rows as the denominator. It reports correct, consensus, unresolved and terminally failed rows and keeps every row outcome. It picks the seed with the most correct rows and breaks ties by the lower seed. Missing evidence is an error, and the command prints no selection. The record is canonical JSON, and a second operator can regenerate it byte for byte from the retained evidence. Keep the record and the coordinator directories with the attempt history. The record contains answer labels, so keep it private.

The test stage and report require the record and re-derive it from this evidence, as the evaluation section shows. Keep the four development coordinators and `$dev_stage` with the test evidence. The candidate must be the selected model. Test generations must follow the last development generation.

Retain the training coordinator and the original records to reproduce the lineage from the committed adapters. `verify-lineage` also supports a completed v1 stage and produces a retrospective record keyed by its signed run reference. The v1 catalogs predate the lineage binding.

```sh
hydra inference evaluation develop verify-lineage "$dev_stage" "$project_key" "$manifest" "$dataset_cache" \
  --coordinators "$seed_42_0" "$seed_42_1" "$seed_43_0" "$seed_43_1" \
  --training-coordinator "$training_coordinator" \
  --merge-records "$seed_42_merge/training.json" "$seed_43_merge/training.json" \
  --conversion-records "$seed_42_conversion/evidence.json" "$seed_43_conversion/evidence.json" > "$lineage"
```

## Distributed evaluation and report

Sign the evaluation protocol before training. Include selection, prompt/rendering, token limits, generation and scoring rules, and coverage and reporting criteria. After development selection, sign the run manifest binding that protocol to the exact parent and candidate GGUF digests, conversion records, runner pins, and worker profiles. Use matching settings and balanced hardware assignments for both models. The Phase 2 recipe hard-codes the GGUF and a 160-token prompt limit. Add a versioned model-bound recipe with preflight on both models. Preserve any prompt incompatibilities in the report and keep the selected row set fixed.

Publish three disjoint 32-row catalogs per model, each with its own generation. Serve one generation at a time under the project key and finish pending result replay before advancing, since workers persist the highest generation they have accepted. Check encoded catalog sizes against the 1 MiB RPC limit before publication. Bind every catalog digest, generation, model, and row set to the run manifest. The report builder verifies the catalogs, signed results, and associated artifacts before scoring. It rejects duplicate assignments, unexpected rows, mixed bindings, and incomplete catalog sets.

Reuse the Phase 3 elastic two-worker vote and third-worker tiebreak. An untruncated completion with stop reason `eos` or `word` and a valid final `FINAL:` decimal can vote. Two matching normalized decimal values from distinct enrolled workers establish consensus. Score the normalized consensus value against the canonical integer label by exact equality. Run the pinned recipe for both models on the same 12 reference rows on one approved host. Use those same rows to compare valid votes and failures by hardware profile. Report any assignment differences caused by retries or tiebreaks. [Scoring and replica rules](phase-2.md#validate-a-batch)

Account for each assigned row as correct or incorrect consensus, unresolved after voting, or terminally failed before voting, including prompts rejected at preflight. Surface missing evidence as an incomplete run. Report exact-match accuracy with all 96 assigned rows as the denominator, alongside consensus coverage and resolved-only accuracy. Include paired per-row outcomes and a paired 95% bootstrap interval for the accuracy difference, resampling 96 row pairs 10,000 times with a fixed seed. Also report agreement, tiebreaks, failures, execution time, transfer bytes and retries by profile. Require at least 90 paired consensus rows and an interval above zero before reporting a measured improvement on this sample. Archive the report and evidence regardless of the outcome.

### Stage, serve, and reconstruct the evaluation

Use the [offline preflight](../scripts/phase4-eval/README.md) on the two final GGUFs and retain its report. The execution recipe takes the measured token IDs directly into completion with a 512-token context, a 320-token prompt limit, and a 192-token completion budget. Prepare a JSON array of enrolled profiles with `worker`, `backend`, `runner_sha256`, `runner_size`, `threads`, and `gpu_layers` fields. Use `metal`, `arm64_cpu`, or `x86_64_cpu` for the backend and include at least two profiles. Use worker keys for machines under the project owner's control. Include `--grant` only when there is a record to retain with the run.

Sign the evaluation protocol before training. The protocol is fixed at version 1 and binds to the sealed dataset. It records the selection rule, rendering, token limits, generation settings, scoring rules, and reporting criteria. The command prints the same bytes for the same inputs. Verify the document before you stage a run.

```sh
hydra inference evaluation protocol sign "$project_key_file" "$manifest" "$private_cache" > "$protocol"
hydra inference evaluation protocol verify "$project_key" "$protocol" "$manifest" "$private_cache"
```

Stage requires `--protocol`. It checks the signature, the dataset binding, and every preflight setting against the protocol. It stores the protocol in the stage cache and binds its reference in `run.json`. The report takes its bootstrap settings and criteria from the signed protocol.

Stage also requires `--selection` with the record from `develop select` and the retained development evidence. The evidence is `--development-stage`, `--development-coordinators` with the four development coordinators in catalog order, and `--development-cache`. The development cache holds the development shards. Use the dataset coordinator's artifact cache or a reproduced cache. It can differ from `$private_cache`, which holds the evaluation shards and labels. Stage runs `develop select` over that evidence and requires its bytes to equal the record exactly. Stage then checks that the record matches the protocol and dataset and follows the protocol rule. The candidate GGUF must have the selected model's SHA-256 and the first test generation must exceed the last development generation. With a v2 development run, the untouched parent GGUF must match its lineage. Stage stores the selection in the stage cache and binds its reference in the v3 test run. The report re-derives the selection from the same development evidence and repeats these checks.

```sh
hydra inference evaluation stage "$project_key_file" "$manifest" "$private_cache" "$stage" \
  --parent "$parent_gguf" --candidate "$candidate_gguf" --preflight "$preflight" \
  --protocol "$protocol" --selection "$selection" --profiles "$profiles" --workers "$workers_csv" \
  --generation "$first" --development-stage "$dev_stage" --development-cache "$dataset_cache" \
  --development-coordinators "$seed_42_0" "$seed_42_1" "$seed_43_0" "$seed_43_1"
hydra inference evaluation init "$stage" "$project_key" "$parent_0" parent-0
```

Stage requires all 96 prompts to pass on both models and rejects any difference in paired token counts. The six signed catalogs use the same worker order. Each signs the run reference, model digests, and task inputs for its generation. Initialize and serve `parent-0` through `parent-2`, then `candidate-0` through `candidate-2`, in generation order. [`run-catalogs`](../scripts/phase4-eval/README.md#serve-a-staged-run) does this for development and test runs and writes the transfer manifest. The worker signs its observed model, runner, backend, execution settings, and elapsed time with each outcome. Keep the stage inventory and coordinator directories for reconstruction.

After the run, use an approved profile to collect a local observation for each model on the same 12 sealed reference rows. Pick one backend, runner, and set of thread and offload settings from the signed profiles. The reference command uses the same executor as the workers. Its output is private, operator-collected evidence. The report verifies its run, model, task, profile, and preflight bindings and compares valid votes and failures by profile on those rows.

```sh
umask 077
hydra inference evaluation reference "$stage" "$project_key" "$manifest" "$private_cache" \
  --coordinators "$parent_0" "$parent_1" "$parent_2" "$candidate_0" "$candidate_1" "$candidate_2" \
  --development-stage "$dev_stage" --development-cache "$dataset_cache" \
  --development-coordinators "$seed_42_0" "$seed_42_1" "$seed_43_0" "$seed_43_1" \
  --llama-server "$llama_server" --llama-server-sha256 "$runner_sha256" \
  --backend "$backend" --threads "$threads" --gpu-layers "$gpu_layers" > "$reference_evidence"
```

For transfer accounting, capture the same relay process's Prometheus metrics immediately before and after each catalog. Retain the samples and a version 1 JSON manifest with the `run` reference from the inventory and a `catalogs` array. Each entry has a `catalog` reference and two samples named `before` and `after`. Each sample has `file`, a path relative to the manifest, and `artifact`, its BLAKE3 `digest` and byte `size`. Use `relayserver_bytes_sent_total` and `relayserver_bytes_recv_total`. The deltas cover the sampled relay traffic. Local access and model provisioning outside those windows require separate measurements.

```sh
hydra inference evaluation report "$stage" "$project_key" "$manifest" "$private_cache" \
  --coordinators "$parent_0" "$parent_1" "$parent_2" "$candidate_0" "$candidate_1" "$candidate_2" \
  --development-stage "$dev_stage" --development-cache "$dataset_cache" \
  --development-coordinators "$seed_42_0" "$seed_42_1" "$seed_43_0" "$seed_43_1" \
  --transfer-evidence "$transfer_manifest" --reference-evidence "$reference_evidence" > "$report"
```

The v4 report verifies the sealed dataset, protocol, selection, preflight, catalogs, coordinator snapshots, and signed votes. It records the protocol and selection references, paired scores, bootstrap bounds, profile timings and failures, and initial assignment differences. The attempt counter identifies leases allocated without an accepted result and counts tiebreaks and accepted execution failures separately. Same-attempt replays and reconnects require their own telemetry. Transfer and reference evidence are optional inputs. The report marks gaps in the retained measurements. Keep the report private because it includes answer labels.

### Sign the candidate manifest

Build the manifest after you review the report. `candidate build` takes the same evidence as `report`, plus the training coordinator and the report file. The development run must be a v2 run with signed lineage.

```sh
hydra inference evaluation candidate build "$stage" "$project_key" "$manifest" "$private_cache" \
  --coordinators "$parent_0" "$parent_1" "$parent_2" "$candidate_0" "$candidate_1" "$candidate_2" \
  --development-stage "$dev_stage" --development-cache "$dataset_cache" \
  --development-coordinators "$seed_42_0" "$seed_42_1" "$seed_43_0" "$seed_43_1" \
  --transfer-evidence "$transfer_manifest" --reference-evidence "$reference_evidence" \
  --training-coordinator "$training_coordinator" --report "$report" > "$candidate_body"
```

The command rebuilds the report and requires the supplied file to have the same bytes. It checks both committed training results against the training coordinator and the signed lineage. It derives every field from this evidence and prints canonical JSON. The same evidence gives the same bytes.

The manifest binds the dataset, parent, tokenizer, training recipe, runner bundle, attempts, adapters, merge and conversion records, GGUF digests, selection, protocol, test run, report, and licenses. The attempt counts come from the training coordinator snapshot. The merge and conversion records are bound by the digests in the signed lineage. The manifest contains no prompts, answer labels, or row outcomes, so you can publish it and keep the report private.

The `gaps` list records each shortfall of the evidence, such as an unmet improvement criterion or an unavailable metric. A gap does not block signing. A candidate that scores worse than its parent can be signed. Name each gap in `--acknowledge`. A missing or extra name is an error.

```sh
hydra inference evaluation candidate sign "$project_key_file" "$candidate_body" \
  --acknowledge improvement_criterion_unmet unavailable_metric:retry_history > "$signed_candidate"
hydra inference evaluation candidate verify "$project_key" "$signed_candidate"
```

The gap names above are examples. Use the names in your manifest. `verify` checks the project key, version, signature, and canonical bytes. To also rebuild the manifest and require equality, give `verify` the evidence as options: `--stage`, `--manifest`, `--private-cache`, and every option of `build`. Transfer and reference evidence are optional, but must match those of `build`.

## Implementation order and exit checks

1. **Prove compatibility.** Pin the trainable parent and tokenizer. Run a small synthetic LoRA job and verify adapter validation, merge, conversion, and inference for both GGUFs. Record measured resource bounds before committing to the two-host training run.
2. **Add dataset preparation.** Version the manifest and built-in recipe. Test byte-identical independent builds, cross-source exclusions, canonical integer labels, and rejection of corrupt, wrong-schema or oversized JSONL and Arrow data. Run a distributed preprocessing batch with one interrupted task and a verified retry.
3. **Add training and candidate evaluation.** Version task bindings and capability checks without changing existing catalog signatures. Extend artifact authorization, transfer, standby replication, and `verify-recovery` for referenced inputs and outputs. Test lease expiry, attempt caps, exact replay, malformed adapters, and recovery of a committed adapter. Verify report reconstruction from signed evidence and rejection of duplicate or mixed catalog data.
4. **Run and reproduce the pilot.** Complete the two independent training jobs and both distributed evaluations. A second operator verifies the signatures and artifact lineage, reproduces dataset preparation byte-for-byte, reruns one seed within the recorded budget, validates and loads its adapter, and regenerates the canonical report byte-for-byte from the original signed evidence with the pinned report builder. Record numerical and execution differences from the training rerun. The project owner signs the versioned candidate manifest after review, binding the parent, tokenizer, dataset, recipe, attempt evidence, adapter, conversion outputs, licenses, and report. Publication of model artifacts is a separate decision.
