# Phase 1 local execution

The local coordinator owns one signed project catalog. Each worker uses its own artifact cache. The coordinator and workers share a trusted local filesystem.

The `Blake3` recipe produces the lowercase BLAKE3 digest of a verified input, followed by one newline. Each worker signs its result. The coordinator verifies the worker key, lease, expected output, and stored bytes before it accepts the result.

An expired lease makes the task available to another worker. The coordinator rejects stale submissions and accepts an identical replay without creating a second result.

## Run a local project

Use a shell and Python 3. Run these commands from the repository root. The example creates private keys and synthetic input in a new temporary directory.

```sh
cargo build --locked
hydra="$PWD/target/debug/hydra"
demo=$(mktemp -d)
cd "$demo"

project_key=$("$hydra" keygen project.key)
worker_key=$("$hydra" keygen worker.key)
printf 'synthetic Hydra input\n' > input.txt
"$hydra" cache-add coordinator/artifacts input.txt > input.json

cat > catalog.json <<EOF
{
  "generation": 1,
  "workers": ["$worker_key"],
  "tasks": [{"id": 1, "input": $(cat input.json), "recipe": "Blake3"}]
}
EOF

"$hydra" sign-project project.key catalog.json > project.json
"$hydra" init coordinator "$project_key" project.json
"$hydra" work coordinator "$project_key" worker.key worker-cache --once > result.json
"$hydra" status coordinator "$project_key"
```

Export the verified result to a new file.

```sh
python3 -c 'import json, sys; json.dump(json.load(sys.stdin)["result"]["output"], sys.stdout)' \
  < result.json > output.json
"$hydra" cache-get coordinator/artifacts output.json digest.txt
cat digest.txt
```

Keep the private key files local. Give each worker the project public key from a trusted source.

## Worker operation

Without `--once`, the worker polls until stopped. If no task is available, `--once` exits successfully with empty output.

The coordinator sets a 60-second lease by default. At initialization, `--lease-seconds` sets a different duration. Workers can claim a task after its lease expires.

The coordinator uses advisory file locks and the host clock. Use a local filesystem for the coordinator directory. The directory and its files require protection from changes by untrusted users.

Separate-machine discovery and artifact transfer require network adapters. The [handoff](handoff.md) records the open transport checks.
