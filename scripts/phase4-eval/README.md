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

## Serve a staged run

`run-catalogs` serves a staged development or test run with three workers, one catalog at a time. It needs Python 3.9 and a Hydra build with the `network` feature. Start the relay and lookup services first. Put the model in each worker cache with `hydra cache-add`, so that no model crosses the relay.

```sh
scripts/phase4-eval/run-catalogs --config run.json
scripts/phase4-eval/run-catalogs --config run.json --only seed-42-0 seed-42-1
```

The config has no optional fields, except `stop` for a worker. The tool rejects unknown fields. Use absolute paths. Replace each `<...>` value.

```json
{
  "hydra": "<dir>/hydra",
  "kind": "development",
  "stage": "<evidence>/dev-stage",
  "project_key": "<project public key>",
  "coordinators": "<evidence>/coordinators",
  "coordinator_key": "<keys>/coordinator.key",
  "transport": {
    "relay_url": "https://<relay>/",
    "lookup_url": "https://<lookup>/pkarr",
    "ca": "<dir>/ca.pem",
    "path_policy": "relay-only"
  },
  "metrics_url": "http://127.0.0.1:<port>/metrics",
  "output": "<evidence>/run-output",
  "catalog_timeout_seconds": 3600,
  "workers": [
    {
      "name": "metal",
      "public_key": "<worker public key>",
      "start": ["<dir>/hydra", "work-remote", "<project public key>", "{publisher}", "<cache>/replay.json",
                "<keys>/worker.key", "<cache>", "--relay-url", "https://<relay>/",
                "--lookup-url", "https://<lookup>/pkarr", "--ca", "<dir>/ca.pem", "--path-policy", "relay-only",
                "--llama-server", "<dir>/llama-server", "--llama-server-sha256", "<sha256>",
                "--backend", "metal", "--threads", "2"],
      "state": ["sh", "-c", "test ! -e \"$1\" || cat \"$1\"", "state",
                "<cache>/worker-state/<project public key>-{generation}-<worker public key>.json"],
      "has_model": ["test", "-f", "<cache>/{digest}"]
    }
  ]
}
```

List exactly three workers. Their keys must be the keys in the signed catalogs. `kind` is `development` (four catalogs) or `test` (six catalogs).

The tool runs each argument list without a shell. It replaces `{publisher}`, `{generation}`, `{digest}` and `{catalog}` inside each element. `{publisher}` is available only in `start` and `stop`.

- `start` must stay in the foreground until the worker stops.
- `stop` is necessary for a remote worker, because the end of an `ssh` client does not stop the remote process.
- `state` must print the worker state file. If the file does not exist, it must print nothing and exit 0.
- `has_model` must exit 0 only if the cached model exists.
- `ssh` joins its arguments into one remote shell command. Quote them for that shell, or call a script on the worker host.

Give each worker the same transport policy as the coordinator. The tool does not check the worker arguments.

A catalog is complete when all 32 tasks have a decision, each worker state has no pending result, and `hydra verify-recovery` passes. The tool then writes `complete.json`. It does not start a catalog before all earlier catalogs are complete. After a failure, run the same command again. The tool resumes the same coordinator directory and keeps the first `before` sample. After the last catalog, it writes `transfer.json` for `evaluation report --transfer-evidence`.

The relay exports no process start time. The tool detects a relay restart only when a counter decreases. It then writes `invalid-window.json` and leaves that catalog out of `transfer.json`. A restart can go undetected if the driver was stopped and the new process passed the old counts. Use one relay process for the whole run. The samples include all relay traffic between them, also during a pause before a resume.

The tool never deletes or overwrites output. Put `output` and `coordinators` in the evidence directory, not in a temporary directory. Keep the output of a `test` run private. Keep the coordinator directories private too.
