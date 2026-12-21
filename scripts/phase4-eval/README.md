# Phase 4 model-bound preflight

Run locally and offline. Use `hydra dataset export-evaluation` with the trusted project key to verify the signed dataset and private question artifacts. Keep the question export in a private directory and retain its exact bytes. The report records the export SHA-256 and the BLAKE3 reference to the signed dataset file.

```sh
umask 077
hydra dataset export-evaluation "$project_key" "$manifest" "$private_cache" > "$export"
python3 scripts/phase4-eval/preflight.py --export "$export" --server "$llama_server" \
  --parent "$parent_gguf" --candidate "$candidate_gguf" --output "$report" \
  --context-tokens 512 --prompt-tokens 320 --generation-tokens 192 --threads 2 --gpu-layers 0
```

Sign the common limits and completion settings before training. The tool starts each locally approved llama-server on loopback in offline mode, verifies that `--version` identifies b13171 (88405c1), and tokenizes the fixed Phase 2 ChatML render with special-token parsing and no implicit BOS/EOS. It rehashes the runner and both GGUFs after use. The report records artifact SHA-256 values and lengths, row identities, token counts, and rejection reasons. A request or server failure aborts preflight. The signed evaluation catalogs bind the resulting report through the run artifact. Approve the runner and its shared libraries separately for each execution profile.

## Development rows

Export the 64 development prompts with `hydra dataset export-development`. The export lists GSM8K train rows with no targets. Use `--split development` and name the two candidates with `--seed-42` and `--seed-43`. Do not pass `--parent` or `--candidate`.

```sh
hydra dataset export-development "$project_key" "$manifest" "$dataset_cache" > "$dev_export"
python3 scripts/phase4-eval/preflight.py --split development --export "$dev_export" --server "$llama_server" \
  --seed-42 "$seed_42_gguf" --seed-43 "$seed_43_gguf" --output "$dev_preflight" \
  --context-tokens 512 --prompt-tokens 320 --generation-tokens 192 --threads 2 --gpu-layers 0
```

The report keeps its fixed slot names and gains one field. It writes `"split": "development"`. The seed 42 model goes in the `parent` slot of `artifacts` and of each row. The seed 43 model goes in the `candidate` slot. The evaluation report has no `split` field. Hydra parses both formats strictly and accepts each only in its own stage.

Run tests with `python3 -m unittest discover -s scripts/phase4-eval -p 'test_*.py'`.
