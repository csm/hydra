# Phase 3 resilience

Phase 3 starts with one designated coordinator and one promotable standby on separate hosts. Both hold the signed catalog, scheduler state, and the artifacts needed to resume a batch. An operator promotes the standby. Workers reconnect to its own Iroh endpoint, resume the same catalog generation, and reuse verified artifacts. The batch must reach terminal decisions after coordinator loss and tolerate an unavailable worker when enough distinct enrolled workers remain.

## Commit and promotion

Use synchronous replication for the first pilot. The standby serializes replication and promotion under the same local lock and records the current epoch and committed revision. The active coordinator retains its scheduler and cache and submits conditional snapshots to the standby before reporting success. This builds on the existing atomic snapshot format. The failure budget covers one host. A standby outage pauses claims and result commits until its authority and head are reachable again. A timeout alone cannot authorize changing the standby.

The project owner signs a versioned authority record binding the project key, catalog generation, epoch, and distinct active and standby endpoint identities. The initial record supplies both discovery candidates. A promotion record selects the standby as active and advances the epoch. The standby verifies the signed record and persists it with the promotion before serving it. Workers verify the project signature and responding endpoint identity, persist the highest accepted epoch for the generation, and reject conflicting records at the same epoch. Candidate addresses come through Iroh lookup. Every control and bulk reconnect enforces the configured path policy and relay allowlist.

1. Bootstrap from a quiesced coordinator. Verify its snapshot and referenced artifacts, copy them to independent standby storage, and verify there again. Persist the initial authority and committed head before enabling replicated work. Use a versioned state directory that standalone write commands refuse to open.
2. Serialize mutations per project. The active checks current authority and derives a candidate from the last committed revision. For a submission, verify and durably stage the output on the active. The standby verifies and syncs any missing artifacts before a revision can reference them. The active durably stages the candidate snapshot and sends the expected epoch, predecessor revision, and candidate digest with the update.
3. The standby checks the sender's Iroh identity, epoch, predecessor, snapshot digest, and required artifacts. It atomically publishes the new revision and syncs the file and directory before replying. The active may report success after confirmation. It must reconcile with the standby head before proceeding after an ambiguous reply. Retransmitting the current revision with the same digest is idempotent after confirming durability again. A mismatching predecessor or digest triggers reconciliation from the verified head.
4. On promotion, persist the epoch change and removal of outstanding leases in the same revision. Preserve the catalog, accepted evidence, referenced bytes, terminal decisions, and attempt high-water mark. Open the worker service after recovery verification succeeds. If the standby restarts after persisting the promotion, it resumes verification from the promoted revision. Replication and promotion take the same lock. An old-epoch commit that precedes the fence is recovered, and one that reaches the standby afterward is rejected. A delayed success for a commit before the fence refers to recovered data.
5. After promotion, the survivor resumes in an explicitly reported single-copy mode. New commits in this mode survive process restart on that host. Restore two-copy durability by quiescing the survivor and verifying and seeding a replacement standby under a fresh signed authority record. The former primary can rejoin through this path. The pilot's failure budget resets after the second durable copy is restored.

Require a current-authority check for paths that would otherwise serve stale claims, replay acknowledgments, or authoritative status from local state alone. Validate authority again at the commit boundary. An upload may stream before the final authority and lease checks. Keep unreferenced bytes invisible to task state. The standby's durable fence applies when the former primary returns with its old disk and credentials. Keep the project signing key outside coordinator services.

## Artifacts and recovery verification

The recovery set includes all task inputs, distinct pinned models, and all accepted result artifacts, including inference evidence for unresolved shards. Scope replication access to authorized coordinator identities and the project generation. Reuse bounded content-addressed transfers and resumable staging. Verify size and BLAKE3 before publication and verify SHA-256 for pinned models. A transfer receipt requires durable publication on the receiving host. Stage large models during bootstrap and transfer them once per cache. Retain referenced objects for the life of the generation. Defer deletion of unreferenced objects during the pilot.

The first implementation step is `hydra verify-recovery <coordinator> <project_key>`. It verifies the on-disk catalog, referenced artifacts, and stored evidence. It can verify an independently copied coordinator directory before the replication path exists. Authority and revision checks establish whether a verified directory can serve work.

## Run with a standby

Build with `--features network`. Create distinct endpoint keys on the active and standby hosts. On the project owner's machine, create an authority JSON file using the catalog generation and the hexadecimal public keys printed by `hydra keygen`. Keep the project signing key on the owner's machine.

```sh
hydra sign-authority project.key authority.json > signed-authority.json
```

The authority JSON has `project`, `generation`, `epoch`, `active`, and `standby` fields. Use epoch 1 for the initial pair. The project catalog must have a positive generation.

Stop the standalone coordinator and run bootstrap with its directory and a second directory on disk. Bootstrap verifies the source, freezes standalone work, and copies and verifies the recovery set. For separate hosts, place the seeded standby directory on the standby host's independent storage before starting either service. Move only coordinator state and cache files. Each host uses its own endpoint key. An interrupted bootstrap can be rerun with the same directories and authority while the pair is still at revision 1.

```sh
hydra bootstrap-standby active-dir standby-dir "$project_key" signed-authority.json
hydra verify-recovery standby-dir "$project_key"
```

Start the standby before starting the active. Use the same authorized relay and lookup services on both hosts.

```sh
hydra serve-standby standby-dir "$project_key" standby.key \
  --relay-url "$relay_url" --lookup-url "$lookup_url" --path-policy relay-only
hydra serve-coordinator active-dir "$project_key" active.key \
  --relay-url "$relay_url" --lookup-url "$lookup_url" --path-policy relay-only
```

For a single-host test, use `--loopback` on both services and pass the standby's printed `loopback_addr` to `serve-coordinator --standby-loopback-peer`. Workers continue to use `work-remote` with the active endpoint. If you raise the result size limit, set `--max-output-bytes` on both services. The pilot caps replication RPC messages at 16 MiB and streams result artifacts separately.

Both directories hold an atomic head at `replicated-v1/head.json`. Revision 1 is the bootstrap snapshot. Each new lease or accepted result advances it. A worker receives a successful mutation reply after the standby confirms the revision and the active publishes its local head. Worker requests pause if the standby becomes unavailable. When it returns, the active reconciles its local head with the standby before serving work. Offline `verify-recovery` checks each directory's authority signature, revision digest, and stored contents. Live peer confirmation establishes freshness.

### Promote and reconnect

On the project owner's machine, create a promotion authority JSON using the same project and generation. Set `epoch` to the previous epoch plus one, `active` to the standby's endpoint key, and `standby` to `null`. Sign it with the project key and give the signed record to the standby operator.

```sh
hydra sign-authority project.key promotion.json > signed-promotion.json
hydra promote-standby standby-dir "$project_key" signed-promotion.json
hydra verify-recovery standby-dir "$project_key"
```

Promotion advances the durable head by one revision and retires all outstanding leases. Applying the same signed promotion again verifies and syncs the current head. Stop `serve-standby` and start the worker service using the standby's own endpoint key.

```sh
hydra serve-coordinator standby-dir "$project_key" standby.key \
  --relay-url "$relay_url" --lookup-url "$lookup_url" --path-policy relay-only
```

The service reports single-copy durability. The original active needs confirmation from the standby for work and cannot commit after the fence.

Existing workers learn both identities from the active and store the current authority alongside their pending result in the worker cache. Keep the cache directory and catalog replay file across restarts. For a worker starting while the original active is already unavailable, pass the signed initial record with `--authority signed-authority.json` and use its original active endpoint ID as the publisher argument. The same relay URL, lookup URL, CA, and path policy govern both candidates and all bulk transfers.

```sh
hydra work-remote "$project_key" "$active_endpoint" replay.json worker.key worker-cache \
  --authority signed-authority.json \
  --relay-url "$relay_url" --lookup-url "$lookup_url" --path-policy relay-only
```

In loopback mode, pass the original active's socket via `--loopback-peer` and the promoted endpoint's socket via `--standby-loopback-peer`. The worker resubmits the same signed result and verified output before claiming again. An exact replay preserves the accepted revision. When the current coordinator confirms an uncommitted result is obsolete, the worker clears it and can claim a new attempt.

### Restore two-copy durability

Stop the promoted coordinator. On the project owner's machine, sign a new authority with the same project, generation, and active endpoint. Increment the epoch by one and set `standby` to the replacement's distinct endpoint key. The former active can return as the replacement. Stop its old service and use a fresh coordinator directory for the seed.

```sh
hydra sign-authority project.key replacement.json > signed-replacement.json
hydra bootstrap-standby promoted-dir replacement-dir "$project_key" signed-replacement.json
hydra verify-recovery replacement-dir "$project_key"
```

Bootstrap advances the promoted head by one revision and preserves the exact scheduler state, including live leases, attempt numbers, and signed result evidence. The promoted directory switches to the new authority before bootstrap publishes the verified replacement head. If copying is interrupted, rerun the same command with the same directories and signed record. If bootstrap returns after switching authority, claims and commits need the replacement. The completed pair cannot be used to seed an empty replacement a second time.

Move the seeded directory to the replacement host's independent storage and verify it there. Start `serve-standby` with the replacement's endpoint key, then restart `serve-coordinator` with the promoted host's endpoint key. Use the same relay, lookup, and path policy on both. Claims and accepted results again require a matching durable standby revision. In loopback mode, pass the replacement's reported socket to `serve-coordinator --standby-loopback-peer`.

Workers learn the new pair when they contact the current active. In loopback tests, supply each additional candidate's socket with `work-remote --coordinator-loopback-peer ENDPOINT=SOCKET`. Workers coming back online after all their known candidates have become unavailable need a fresh signed authority with a reachable candidate and a publisher ID in that authority. Keep their replay file and cache for pending result recovery.

The active logs one `replication` line for each successful head, offset, upload, or commit acknowledgment. `sent_bytes` and `received_bytes` count application-stream bytes from the active's perspective, including framing and any resumed artifact suffix. `ack_latency_us` measures the elapsed microseconds from the start of the transport call to receipt and decoding of the response. A commit acknowledgment follows durable standby publication. The measurement ends before local publication and excludes failed requests, retransmissions, and QUIC, TLS, and relay overhead.

## Worker retries and scheduling

- Use versioned work and bulk envelopes for the authority epoch. Preserve existing catalog generation and signed result fields. A live assignment still binds project, generation, task, attempt, and worker. Promotion preserves the globally increasing attempt counter, so an old uncommitted result cannot match a newly issued lease.
- Preserve exact signed evidence and its verified output bytes in the worker cache until the submission's outcome is known. After reconnect, send the same evidence to the verified active endpoint before claiming again. Check for an exact committed replay before checking the old lease. Reject an uncommitted old result after promotion, then let the worker claim a fresh attempt. A different result for an already accepted slot remains a conflict.
- Keep two initial inference slots and a conditional tiebreak slot. Record the worker-to-slot assignment in the durable lease. Any eligible worker can claim an open slot or replace an expired attempt. Exclude workers that already have a live lease or finalized vote for that row. Use catalog order and row rotation to prefer placements without reserving slots for absent workers. Preserve accepted votes and their slot indices in the snapshot.
- Keep the terminal rule of two matching valid votes or three finalized outcomes. A tiebreak needs a third distinct worker. Enroll at least four worker keys for the pilot that loses one worker and still needs a tiebreak. With fewer than three eligible identities available for a row, leave its tiebreak pending until another worker returns. Version the inference catalog admission rule for larger worker pools and preserve v1 verification rules and signing bytes for existing batches.

Publish an elastic batch with `hydra inference publish --elastic`, or sign a prepared inference catalog with `hydra sign-project --elastic`. Catalog v2 binds the same fields in the same order as v1, with version 2 in the signing prefix. It admits at least three distinct enrolled workers. Use four or more for the one-worker-loss pilot. Catalog v1 retains its fixed rotation across three enrolled keys. Both versions retain the same signed result format.

## Implementation and fault gates

1. Verify existing state and referenced bytes through the CLI and test a copied directory with missing or corrupt data.
2. Add versioned authority and revision storage, standby bootstrap, and durable replication of artifacts and commits. Exercise standby writes with small synthetic artifacts before adding worker routing.
3. Add promotion and reconnect with durable pending submissions. Verify against the normal Iroh coordinator and worker commands. Add elastic replica assignment and exercise the inference fixture with synthetic outcomes and a spare worker.
4. Run the fault matrix on loopback in CI. Repeat coordinator loss, relay-only reconnect, and cold artifact retrieval on separate hosts with independent storage before sign-off. Include one run with the pinned model and an empty worker cache.

| Fault | Required evidence |
| --- | --- |
| Active dies before standby commit | The interrupted mutation receives no success reply. The standby reissues unfinished work with a higher attempt. |
| Active dies after standby commit, before the worker receives the reply | Exact signed replay succeeds on the promoted host. Accepted evidence and the result digest are unchanged. |
| Standby loses power or rejects an artifact or state write | A new mutation receives success only after a durable standby revision. Restore the standby and resolve any ambiguous write against its recovered head. |
| Old active returns during or after promotion | The standby rejects old-epoch commits, and workers that reached the new epoch reject old authority. An old lease cannot produce a second accepted result. |
| Cold standby stages a model or receives damaged bytes | Verify the catalog, referenced inputs, model pins, and accepted output hashes. An interrupted transfer resumes, and an invalid cache entry blocks activation. |
| A worker disappears with an initial or tiebreak lease | Another eligible identity claims after expiry. Late attempts are refused and accepted votes remain distinct by worker. |

Record the host and build for each network result, the last confirmed revision before the fault, and the recovered revision and artifact digests. Use one pilot clock across harness restarts to timestamp the fault, confirmed promotion, first successful claim reply, and first acknowledgment of a new result commit. Record the corresponding attempt and revision where available. Record replication bytes and acknowledgment latency. Count exact duplicate submissions, leases that expire before reassignment, and live leases retired by promotion separately. The exit gate requires recovery and batch completion without losing acknowledged evidence or manually reconstructing tasks.

For timed runs, pass `work-remote --observe-claims` and timestamp its `claim` line on stderr and the signed result on stdout as the collector receives them. The claim line includes `task`, `attempt`, and `authority_epoch` when authority is configured. It follows reply validation and precedes input fetching. The signed result follows the successful upload reply and durable outbox clearing. Keep the collector and its monotonic clock origin on one host, and use the same clock when it sends the fault signal and receives successful promotion completion.

For a controlled count, run one worker action at a time with `--once` and save the before and after heads. Count expiry when a higher attempt takes the same task or slot after the original deadline. Count a retirement as live only if the deadline is still in the future at promotion, allowing for clock offset between coordinators. Verify an exact replay against the prior signed result and the unchanged durable head. Account for any upload retries or ambiguous replies before reporting a submission count.
