# Phase 0 experiment procedure

Phase 0 evaluates Iroh for control messages and artifact transfers. Each probe measures one part of the proposed Hydra architecture.

Use the [Iroh control-plane probe README](../spikes/iroh-control/README.md) and [Iroh transfer probe README](../spikes/iroh/README.md) for build, configuration, commands, and expected output.

The [Veilid probe](../spikes/veilid/README.md) is archived. The project dropped Veilid as the control plane on December 11, 2026. Earlier results in the handoff used it.

Use public or synthetic data only. Record results in [handoff.md](handoff.md).

For a host on a separate uplink, use the [EC2 test host workflow](ec2-test-host.md).

## Prepare the runs

1. Record the date, operator, repository revision, and probe and dependency versions.
2. Record whether the checkout has uncommitted changes. Preserve the diff or another identifier for the exact source used.
3. Record each machine's operating system, architecture, and network type.
4. Record the network topology, NAT or firewall constraints, and relay services in use.
5. Record each participant's privacy policy and expected address exposure for each candidate.
6. Use five attempts per operation as a starting point. Record any change and its reason.
7. Use a 64 MiB synthetic artifact as a starting point. Record its size and source hash.
8. Set a finite deadline for every command. Record each deadline and any timeout.
9. Use one monotonic clock to measure each round-trip time. For cross-host one-way times, synchronize clocks or record their offsets.
10. Store logs and artifacts in a private location. Remove secrets, addresses, and other sensitive identifiers before sharing evidence.

Use the same payload and deadlines across comparable runs. Record failed attempts and timeouts as well as successes. Use path events or network measurements to identify direct or relayed paths.

## Measure operator exposure

1. Run the control probe with a self-hosted lookup and relay. Use the test configuration in the [control probe README](../spikes/iroh-control/README.md#self-hosted-local-lookup) on loopback. Use restricted HTTPS listeners for a remote trial.
2. Observe the lookup listener or its TLS-terminating proxy. Record whether the operator receives the client source socket, the endpoint ID in `PUT` and `GET` paths, and the address types in the signed packet. Query `_iroh.<z32-endpoint-id>.<origin>` for `TXT` on the self-hosted DNS listener to inspect a published record. Check the request source separately from the address fields in the packet.
3. Run the relay with `RUST_LOG=iroh_relay=trace` on a dedicated test instance. Compare the peer socket and authenticated endpoint in the connection trace. Record packet and byte counter deltas from the metrics listener. Record timing and sizes separately from application fields.
4. Run `any` and `relay-only` as distinct trials. In relay-only mode interrupt the path, restore it, and record fresh verified fetches or artifacts, selected path classes on both sides, and relay connections after restoration. Keep identifiers, tickets and raw traces in private evidence directories.

## Single-host smoke run

1. Run the Iroh control-plane probe on one host using its README.
2. Record discovery, message, and watch outcomes, timestamps, and errors.
3. Run the Iroh probe on one host using its README.
4. Record the transfer size, duration, expected hash, received hash, and errors.
5. Make sure that both probes produce the evidence needed for separate-machine runs.

A smoke run establishes local operation. Use separate-network runs to assess NAT traversal, relay behavior, and exposure across networks.

## Separate-machine runs

Use at least two separate machines. If available, use three or four machines and a non-CUDA system. If practical, include different networks. Record any missing coverage.

1. Run the Iroh control-plane probe across the machines using its README.
2. Record discovery success and elapsed time for each attempt.
3. Exchange control messages in each direction supported by the probe.
4. Record message success, round-trip time, payload size, deadlines, and errors.
5. Establish a record watch using the README. Record the watched record, expected update sequence, and notification deadline.
6. Update the record from another machine. Record each actual notification and its sequence or value.
7. Record missed, late, duplicate, or unexpected notifications.
8. Run the Iroh probe across the machines using its README.
9. Transfer the artifact in each supported direction. Record bytes, duration, throughput, hashes, and errors.
10. Repeat each operation for the stated attempt count.
11. Record each observed path as direct, relayed, or unknown, with supporting evidence.
12. Record address exposure to peers or services, with supporting evidence.

Keep raw timestamps and calculate durations from them. Record unavailable measurements as unknown. Record relay configuration and observations separately from conclusions about the path.

## Interruption and recovery

Preserve remote management during network disruption, or use a local operator. Record the disruption method and its scope.

1. Establish a successful connection, watch, or transfer using the relevant README.
2. Disconnect one machine from the probe network during the operation.
3. Record the interruption time, observed errors, and unfinished work.
4. During the watch interruption, update the watched record from another machine. Record the expected sequence and value.
5. Restore the network connection. Record the time until discovery, messaging, or transfer succeeds again.
6. Record whether recovery is automatic or requires a manual step.
7. Record watch notifications after recovery against the expected sequence and deadline.
8. Force a read of the watched record after recovery. Record its value and compare it with the expected update and notifications.
9. Record whether the transfer resumes, restarts, or fails. Make sure that the final artifact hash matches the source hash.
10. If the transfer finishes before interruption, increase the artifact size and repeat. Record the new size.
11. Repeat for each probe and record each attempt.

The forced read shows whether the current value converged after the interruption. Use watch callbacks as delivery evidence. Use the retained and requested byte counts as evidence of a partial resume.

### Run the Iroh EC2 recovery trials

Use a dedicated [EC2 test host](ec2-test-host.md). Install Python 3 and `b3sum` on the Mac. Build and stage the locked Iroh probe for each host. Make sure that the EC2 host has `ip`, `iptables`, Python 3, and passwordless `sudo`.

On the dedicated EC2 host, enable IPv4 forwarding for the receiver namespace.

```sh
./scripts/ec2-test --region us-west-2 --name RECOVERY ssh sudo -n sysctl -w net.ipv4.ip_forward=1
```

Run the harness from the repository root. Replace `RECOVERY` with the name of the existing stack. Supply new evidence directories and absolute paths to both probes.

```sh
./scripts/iroh-recovery --region us-west-2 --name RECOVERY \
  --local-probe "$PWD/spikes/iroh/target/debug/hydra-iroh-spike" \
  --remote-probe /home/ubuntu/hydra-iroh-spike \
  --remote-dir /home/ubuntu/iroh-recovery \
  --output /private/tmp/hydra-iroh-recovery
```

The harness runs five serial trials with a synthetic 128 MiB file. Each trial uses a fresh receiver store. The receiver link goes down after its interface receives at least 8 MiB and before the receiver publishes output. The EC2 host times the outage with its monotonic clock. A separate SSH connection observes the interface during the outage.

Each trial requires an outage of 20.0–20.5 seconds and a verified output within 125 seconds after link restoration. If the first receiver exits with an error, the harness can retry once in the same store before the same deadline. The default gate requires four successful trials. A cleanup failure stops the series.

For relay-only trials, stage probes that support `--path-policy relay-only` and add that option to the harness command. Add `--relay-url https://relay.example` to pin both probes to a self-hosted relay. If the relay certificate uses a private CA, stage its PEM certificate on both hosts and add `--local-relay-ca /absolute/mac/ca.pem --remote-relay-ca /absolute/linux/ca.pem`. The harness passes the same policy to both hosts and to a receiver retry. Relay-only trials also require relay path evidence from both hosts and fail if either reports a direct path or lost path events.

Use `summary.json` and `events.jsonl` for trial outcomes. Keep the evidence directories private because the sender log contains a ticket. Collect any required receiver logs from the EC2 evidence directory before you delete the stack. Remove peer addresses and tickets from shared evidence.

## Evidence and decision

For each run, retain sanitized logs, timestamps, commands, exit status, hashes, and the network description. Record the number of attempts, successes, failures, and timeouts. Summarize latency, throughput, and recovery time with the sample count and range. Record dependency licenses, API limitations, payload limits, and relay requirements with sources or direct observations. Distinguish observed facts from assumptions.

Record a separate **go**, **no-go**, or **inconclusive** decision for each candidate. State numerical thresholds before the runs and record their rationale. A control-plane go requires repeated separate-machine discovery, message exchange, and watch evidence. It also requires a usable recovery path and a forced read after interruption. An artifact-transfer go requires repeated separate-machine transfers with matching hashes and a usable recovery path. Record recovery time and any manual steps for each candidate. Dependency licenses and operational requirements must be acceptable for the project.

Privacy is a separate gate for each candidate and its intended use. Record evidence of direct or relay paths and address exposure against each participant's policy. Unknown exposure or relay behavior blocks a privacy claim. Use only paths that satisfy the participant's policy. Preserve that policy after a reconnect.

If a required criterion fails, record **no-go**. If coverage or evidence is insufficient, record **inconclusive**. Document the failed or unknown criterion and the next experiment in [handoff.md](handoff.md).
