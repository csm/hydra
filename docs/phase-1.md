# Phase 1 execution and project discovery

The local coordinator owns one signed project catalog. Each worker uses its own artifact cache. The coordinator and workers share a trusted local filesystem.

The `Blake3` recipe produces the lowercase BLAKE3 digest of a verified input, followed by one newline. The `Copy` recipe produces the verified input bytes unchanged and can exercise deterministic large transfers. Each worker signs its result. The coordinator verifies the worker key, lease, expected output, and stored bytes before it accepts the result.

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

For hosted discovery, replace the loopback options on both commands with `--relay-url "$relay_url" --lookup-url "$lookup_url"`. Use the same relay for both peers. The lookup URL should include the service's `/pkarr` path. Both services use HTTPS and follow the [operator policy](operator-policy.md). Hydra rejects n0 public relay or lookup URLs unless you pass `--allow-public-services` for a synthetic control run. If the services use a private CA, pass `--ca "$ca_pem"` on both commands. Hosted discovery defaults to `relay-only`. With explicit `--path-policy any`, peers can also form direct paths. The lookup record contains only relay addresses under either policy. The publisher prints its endpoint ID once the relay is online. Lookup publication happens asynchronously, so a fetch can be retried if the lookup record is still being published.

## Run a coordinator and worker over Iroh

In the local example, use `cargo build --locked --features network` for the build step and stop after `init`. Generate an endpoint key for the coordinator as shown above. Start the coordinator from the demo directory.

```sh
"$hydra" serve-coordinator coordinator "$project_key" endpoint.key --loopback
```

In a second terminal, use the endpoint ID and socket printed by the coordinator. Use the worker key enrolled in `catalog.json` and a worker-local cache and replay file.

```sh
"$hydra" work-remote "$project_key" "$publisher_id" worker-replay.json \
  worker.key remote-cache --once --loopback --loopback-peer "$publisher_address"
```

For separate machines, use the hosted HTTPS options above on both commands. Generate the worker key on the worker host and enroll its public key before signing and initializing the project. Share the project key and coordinator endpoint ID through a trusted channel. Use `status` and `cache-get` on the coordinator host to inspect accepted work and export verified output.

Iroh authenticates the worker with its enrolled Ed25519 key. A repeated claim by the same worker returns its current live lease. After the lease expires, any enrolled worker can claim the task under a new attempt. The coordinator checks the worker identity, lease, signature, recipe output, and uploaded bytes before accepting a result.

The worker downloads input over a separate bulk transfer stream (ALPN `hydra/bulk/1`) on the coordinator endpoint. The coordinator checks the worker key, project, generation, task, and live lease once, when the stream opens. A stream that started with a live lease can finish after the lease expires, because artifacts are immutable and the worker verifies them. The worker stages bytes in `<cache>/partial/<digest>` and syncs them about every 8 MiB and when a transfer stops. After an interruption, a later run of the same worker cache resumes at the retained offset, even for a new attempt, and prints `resuming input <digest> at offset N`. Within one attempt, the worker retries a transient transfer error up to 3 times, each time from the retained offset, with a backoff of about 500 ms. It does not retry when the server refuses the request, because the lease is gone or unauthorized. A second worker process on the same cache fails with a clear message. The worker verifies the complete size and BLAKE3 digest before publishing to its local cache. If verification fails, the worker deletes the retained bytes, and the next run starts at offset 0. Completed artifacts are reusable. `--max-input-bytes` sets the worker's per-artifact limit, which defaults to 128 MiB.

Workers stream results for both recipes over `hydra/upload/1`. The worker sends signed result metadata first. The coordinator checks the signer, declared size, expected output, and lease before receiving bytes. For a new result, it verifies the exact length and BLAKE3 digest, rechecks the lease, and durably records acceptance before sending the final acknowledgment. An exact replay also verifies the uploaded bytes and returns the acknowledgment for the previously accepted result.

The worker retries a connection or framing failure once from byte 0. An upload interrupted before the end of the payload is discarded. Once the coordinator receives the full payload and end of stream, it can finish acceptance even if the worker loses the connection before receiving the acknowledgment.

`serve-coordinator --max-output-bytes` sets the per-upload limit, which defaults to 128 MiB. Each coordinator serves at most four concurrent uploads. For larger `Copy` tasks, increase the coordinator's output limit and the worker's input limit. Upgrade coordinators before workers. Upgraded coordinators accept legacy inline `Blake3` submissions. [Handoff](handoff.md)
