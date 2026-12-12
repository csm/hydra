# Phase 1 execution and project discovery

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

## Fetch a project catalog over Iroh

Build with `cargo build --locked --features network` and Rust 1.95 or later. The `serve-project` and `fetch-project` commands are included with this feature. Run the following from the local demo directory after creating `project.json`.

```sh
"$hydra" keygen endpoint.key >/dev/null
"$hydra" serve-project "$project_key" project.json endpoint.key --loopback
```

Keep the publisher running. In a second terminal, pass the publisher's `endpoint_id` and `loopback_addr` to the reader.

```sh
"$hydra" fetch-project "$project_key" "$publisher_id" replay.json \
  --loopback --loopback-peer "$publisher_address"
```

Give the reader the project key and publisher endpoint ID through a trusted channel. Keep `endpoint.key` to preserve the publisher's identity across restarts. Keep the reader's `replay.json` and its adjacent lock file in a trusted local directory. Catalog generations start at 1. The reader accepts repeated copies of the same generation and rejects a conflicting copy or an older generation.

For hosted discovery, replace the loopback options on both commands with `--relay-url "$relay_url" --lookup-url "$lookup_url"`. Use the same relay for both peers. The lookup URL should include the service's `/pkarr` path. Both services use HTTPS and follow the [operator policy](operator-policy.md). If the services use a private CA, pass `--ca "$ca_pem"` on both commands. Hosted discovery defaults to `relay-only`. With explicit `--path-policy any`, peers can also form direct paths. The lookup record contains only relay addresses under either policy. The publisher prints its endpoint ID once the relay is online. Lookup publication happens asynchronously, so a fetch can be retried if the lookup record is still being published.

The network commands exchange catalogs. Workers still use the local coordinator and filesystem for tasks and artifacts. The [handoff](handoff.md) records the remaining distributed checks.
