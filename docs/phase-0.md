# Phase 0 experiment procedure

Phase 0 evaluates Veilid for control messages and Iroh for artifact transfers. Each probe measures one part of the proposed Hydra architecture.

Use the [Veilid probe README](../spikes/veilid/README.md) and [Iroh probe README](../spikes/iroh/README.md) for build, configuration, commands, and expected output. Use public or synthetic data only. Record results in [handoff.md](handoff.md).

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

## Single-host smoke run

1. Run the Veilid probe on one host using its README.
2. Record discovery, message, and watch outcomes, timestamps, and errors.
3. Run the Iroh probe on one host using its README.
4. Record the transfer size, duration, expected hash, received hash, and errors.
5. Make sure that both probes produce the evidence needed for separate-machine runs.

A smoke run establishes local operation. Use separate-network runs to assess NAT traversal, relay behavior, and exposure across networks.

## Separate-machine runs

Use at least two separate machines. If available, use three or four machines and a non-CUDA system. If practical, include different networks. Record any missing coverage.

1. Run the Veilid probe across the machines using its README.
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

## Evidence and decision

For each run, retain sanitized logs, timestamps, commands, exit status, hashes, and the network description. Record the number of attempts, successes, failures, and timeouts. Summarize latency, throughput, and recovery time with the sample count and range. Record dependency licenses, API limitations, payload limits, and relay requirements with sources or direct observations. Distinguish observed facts from assumptions.

Record a separate **go**, **no-go**, or **inconclusive** decision for each candidate. State numerical thresholds before the runs and record their rationale. A Veilid go requires repeated separate-machine discovery, message exchange, and watch evidence. It also requires a usable recovery path and a forced read after interruption. An Iroh go requires repeated separate-machine transfers with matching hashes and a usable recovery path. Record recovery time and any manual steps for each candidate. Dependency licenses and operational requirements must be acceptable for the project.

Privacy is a separate gate for each candidate and its intended use. Record evidence of direct or relay paths and address exposure against each participant's policy. Unknown exposure or relay behavior blocks a privacy claim. Use only paths that satisfy the participant's policy. Preserve that policy after a reconnect.

If a required criterion fails, record **no-go**. If coverage or evidence is insufficient, record **inconclusive**. Document the failed or unknown criterion and the next experiment in [handoff.md](handoff.md).
