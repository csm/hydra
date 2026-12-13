# Operator logging and retention policy

**Status: approved by the project owner, December 12, 2026.**

This policy applies to everyone who operates Hydra network services, such as Iroh relays, address lookup (DNS and pkarr) servers, and project coordinators. It is based on the exposure measured in Phase 0. [Operator measurements](handoff-history.md#iroh-separate-network-privacy-and-relay-only-recovery--december-12-2026)

## What operators can see

Hydra does not hide network addresses. Relay-only transport keeps addresses away from peers. It does not keep them away from service operators.

| Role | Can observe | Cannot observe |
|---|---|---|
| Address lookup | The client's public source socket. The endpoint ID in each `PUT` and `GET` path, which reveals which endpoints a client looks up. Signed packet sizes and timing. | IP addresses in the signed record when publication is filtered to relay URLs. Phase 0 records held one relay URL and no IP fields. Record contents are signed and cannot be forged. |
| Relay | Each connection's public source socket, linked to its authenticated endpoint ID. Connection timing, and byte and packet volumes between endpoints. | Application payloads, which are end-to-end encrypted. |
| Peer, `any` policy | The other peer's direct addresses. | — |
| Peer, `relay-only` policy | The relay URL. | The other peer's IP addresses. Transfer tickets carry no IP hints. |
| Coordinator | Worker public keys, task IDs, leases, submission timing, and result artifacts. A remote coordinator also sees peer or relay connection data for its own connections. | Local worker resource settings that the worker does not report. |

## Rules for operators

1. **Use self-hosted services for participant traffic.** Point participant configurations at relays and lookup servers that run under this policy. Use the public n0 services only for synthetic control runs. Their production log retention is unverified.
2. **Turn off Mainline on lookup servers.** Otherwise the server republishes records to a public DHT that the operator does not control.
3. **Keep trace logging off by default.** At trace level, `iroh_relay` links source sockets to endpoint IDs for every connection. Even at the default `info` level, its warnings for refused or failed connections carry the source socket, and some carry an endpoint ID prefix. Rule 4 covers those logs. Turn on trace logging only for a declared diagnostic window. Before the window, tell the affected participants its start time, end time, and purpose.
4. **Limit retention of identifying logs.** Logs that contain an IP address, a source socket, or an endpoint ID linked to an address can be kept for 7 days at most. Delete them after that. Diagnostic-window logs follow the same limit, counted from the end of the window.
5. **Keep aggregates without identifiers.** Counters for connections, bytes, packets, and errors that do not contain addresses or endpoint IDs can be kept indefinitely.
6. **Restrict access.** Serve relay and lookup over HTTPS. During the permissioned phase, allow only enrolled participants' addresses where practical. Only named operators can read logs and evidence.
7. **Keep identifiers out of shared evidence.** Remove addresses, endpoint IDs, tickets, and tokens before you put evidence in a handoff, issue, or report. Store raw evidence privately and delete it within 30 days after the run's results are recorded.
8. **Coordinator records are project records.** Keep worker keys, task IDs, and accepted results for contribution accounting and provenance. Do not record worker IP addresses in coordinator state.
9. **Deletion requests.** When a participant leaves, delete their identifying logs within the retention limit. Their signed results and worker key stay in the project lineage.

## Disclosure to participants

Before enrollment, give each participant:

- The operators and hosts of the relay, lookup, and coordinator services that the network uses.
- The table above: what each role can observe.
- The retention limits in this policy.
- Their transport policy choice, `any` or `relay-only`. Hydra enforces the selected policy after each reconnect and never silently downgrades it.

## n0 public services

n0's public documentation does not let Hydra verify the 7-day limit, so the n0 public relays and `dns.iroh.link` stay limited to synthetic control runs. The pages were checked on December 12, 2026, and none of them carries a date.

- The [iroh FAQ](https://docs.iroh.computer/about/faq) says "we don't record this data on our relays" and that public relays "are free to use for development and testing." It gives no retention period and says nothing about DNS server logs.
- The [public relays page](https://docs.iroh.computer/iroh-services/relays/public) says the relays "can see connection metadata: source and destination IP addresses, connection times". It also says "We monitor public relays for abuse" and "Public relays are suitable for development and hobby use only." It does not describe logs or retention.
- The [legal page](https://iroh.computer/legal) gives a retention period only for subscription metrics. It does not cover relay or lookup logs, and it does not say whether `dns.iroh.link` republishes records to Mainline.

`hydra` rejects relay and lookup URLs under `iroh.link` unless `--allow-public-services` is given for a synthetic control run. To use n0 services for participant traffic, get a written statement from n0 that covers three points: log retention for relays and lookup, the Mainline setting on `dns.iroh.link`, and data processing terms. Then update this policy. [Self-hosted services](services.md)

## Open items

- Decide whether federated operators in Phase 6 must adopt this policy or publish their own.
