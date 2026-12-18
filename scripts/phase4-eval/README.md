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

Run tests with `python3 -m unittest discover -s scripts/phase4-eval -p 'test_*.py'`.
