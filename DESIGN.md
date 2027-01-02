# Distributed AI Computing Commons

## Vision

Build an open, decentralized infrastructure for AI model development, training, evaluation and inference using voluntarily contributed computing resources. Inspired by SETI@Home and Folding@Home, the system should allow individuals and organizations to contribute spare CPU, GPU, memory, storage and bandwidth without dedicating machines permanently to the network.

Unlike traditional volunteer computing projects, the infrastructure itself should be decentralized. Independent communities should be able to publish projects, coordinate work, distribute artifacts and develop models without relying on a single indispensable service or organization.

The project is a protocol and a reference implementation, not a GPU marketplace. Its long-term purpose is a persistent computational commons for publicly accessible AI research and model development.

## Goals

- Support heterogeneous, intermittently available hardware, including consumer GPUs, Apple Silicon, CPUs and dedicated accelerators.
- Allow contributors to control resource usage, schedules, bandwidth and which projects they support.
- Support independent projects sharing a common network and execution protocol.
- Make datasets, model checkpoints, training recipes and results versioned, attributable and reproducible wherever practical.
- Support batch inference, evaluation, dataset preparation, fine-tuning and eventually collaborative pretraining.
- Make infrastructure replaceable, independently operable and resistant to ordinary node failures.
- Publish the reference implementation under an open-source license and encourage compatible implementations. Public model releases should carry explicit licenses and data provenance.

## Non-goals

- Replicating a tightly coupled data-center GPU cluster over residential broadband.
- Requiring cryptocurrency, tokens, proof of work or financial incentives.
- Guaranteeing anonymity, confidentiality, perfect reproducibility or Byzantine fault tolerance from the outset.
- Running arbitrary remotely supplied executable code on volunteer machines.
- Training frontier-scale models as an initial milestone.

## Architecture

Separate the system into three logical planes:

| Plane | Responsibility | Proposed implementation |
|---|---|---|
| Control | Discovery, project metadata, task negotiation, leases, notifications | Iroh endpoints with signed records, request/reply protocols and gossip |
| Data | Immutable models, datasets, checkpoints and results | Content-addressed storage; Iroh blobs for bulk transfers |
| Compute | Local execution, resource management, checkpointing | Rust daemon with pluggable ML backends |

```mermaid
flowchart TD
    P[Project manifests and signed releases] --> C[Iroh control plane]
    C --> S[Project scheduling and validation]
    S --> W1[Volunteer worker A]
    S --> W2[Volunteer worker B]
    S --> W3[Volunteer worker C]
    W1 <--> A[Content-addressed artifact network]
    W2 <--> A
    W3 <--> A
    A --> P
```

### Networking

Use Iroh for the control plane as well as bulk transfer, subject to a Phase 0 feasibility probe. Endpoints are addressed by public key and located through an address lookup service. Initially, Hydra uses a small self-hostable discovery service, Iroh's DNS and pkarr server, with optional self-hosted relays. Full decentralization is preferred but must not block a working network. The discovery service maps endpoint identifiers to addresses only. It is not trusted for content: project records are signed by the project key and verified by readers, so the service can withhold or serve stale addresses but cannot forge records. Keep address lookup behind an interface so that decentralized lookup, such as a Mainline DHT, can replace or supplement the service later. Projects publish signed, sequenced records that readers fetch over an application protocol, announce updates over a gossip topic derived from the project key, and exchange task messages over request/reply protocols. The application must supply its own discovery indexes, authorization rules, consistency semantics and recovery protocols; address lookup and gossip are not a searchable database or a consensus system.

Veilid was the original control-plane candidate. Phase 0 dropped it in December 2026: on the public network it missed the baseline gate between separate networks, and a keyed private Veilid 0.5.8 network could not cold-start (see `docs/handoff.md`). Iroh does not provide Veilid's private routes, so participants' addresses are visible to direct peers and connection metadata to relay operators.

Keep a separate bulk-transfer interface for large artifacts and tensor data. Iroh is the first implementation for authenticated peer-to-peer streams and content-addressed blob transfer. HTTP mirrors, BitTorrent or other transports may be supported later. Avoid coupling the wire protocol to any single artifact transport.

Direct connections expose network addresses to peers, and relayed connections expose connection metadata to relay operators. Make transport and privacy policies explicit, and never silently downgrade a participant's chosen privacy policy. Validate current library APIs, payload limits, relay behavior and licensing before committing to a dependency.

### Projects and coordination

A project is identified by an application-level public key and a signed manifest. The manifest references its current release, task catalogs, approved execution recipes, validation policy and authorized coordinator identities. Project discovery may begin with explicitly shared project identifiers; federated catalogs can follow.

Nodes may act as workers, schedulers, aggregators, validators or artifact seeders. Roles are logical and need not correspond to dedicated machines. Initially, a project may have a designated scheduling authority; later versions can replicate or delegate that role using explicit epochs, fencing and failover rules. Do not mistake eventual DHT visibility for exclusive lease ownership.

The long-term architecture permits independent project operators and forks, without requiring global consensus across unrelated projects. Each project chooses its own governance and release authorization policy.

### Artifacts and lineage

Store large objects outside the DHT, indexed by cryptographic content hashes. Use immutable manifests to describe chunked objects, dependencies, licenses and available providers. Support resumable transfers, local caching, integrity verification, pinning, retention and replication. A hash establishes integrity, not availability or trustworthiness.

Represent model development as a directed acyclic graph of versioned artifacts: datasets, transformations, training recipes, checkpoints, adapters, weight deltas and evaluation reports. A model release references its ancestry and the evidence supporting its acceptance.

This permits a Git-like workflow of independent experiments, branches, evaluation and releases. Weight merging is an experimental operation, not equivalent to merging source code; candidate merges must be evaluated independently.

## Execution model

The fundamental abstraction is a declarative work unit consuming immutable artifacts and producing new artifacts. A task specification should include:

- Protocol version, project identity, task kind and stable task identifier.
- Input artifact hashes, execution recipe and required backend capabilities.
- Resource estimates, execution limits, checkpoint policy and retry policy.
- Expected output schema and validation requirements.

Workers pull compatible work rather than accepting unrestricted remote execution. They advertise coarse capabilities and availability, cache input artifacts, execute approved operations and publish signed result manifests. The task lifecycle is offered, leased, running, submitted, validated and accepted or rejected. Expired leases may be reissued.

Assume at-least-once execution. Deduplicate committed results by logical task identity and project generation where appropriate. Repeated attempts may yield different numerical results; the validation and acceptance policy must account for this. Checkpoint recovery is desirable for expensive tasks, but not mandatory for short jobs.

Worker policies should include time windows, idle detection, battery and thermal constraints, memory and disk budgets, bandwidth limits, project allowlists and immediate local cancellation. No remote project can override local limits.

## AI workloads

Prioritize workloads that maximize computation per byte transferred and tolerate independent execution.

| Workload | Initial suitability | Notes |
|---|---|---|
| Batch inference | High | Independent requests against cached models |
| Evaluation | High | Independent examples or benchmark shards |
| Dataset preprocessing | High | Immutable input and output shards |
| Synthetic data and RL rollouts | High | Versioned policies, quality checks and deduplication |
| Fine-tuning / LoRA | High | Independent experiments; evaluate before integration |
| Collaborative pretraining | Experimental | Communication, convergence and memory constraints |
| Sharded interactive inference | Experimental | Latency, churn and privacy constraints |

### Training strategy

Start with independent fine-tuning and evaluation. Then investigate low-communication optimization such as local SGD and DiLoCo-style training: workers train local replicas for multiple steps, submit versioned updates and periodically aggregate them. Compare against a conventional training baseline at matched token and compute budgets. Specify optimizer state ownership, aggregation weights, stale-update policy and checkpoint semantics per recipe.

Later investigate elastic pipeline/model parallelism for models that cannot fit on one worker. This introduces activation transfers, state recovery, pipeline scheduling and stricter availability requirements. Treat it as a separate research track, not a prerequisite for the platform.

A longer-term research direction is architectures designed for distributed development, such as modular models, independently trained adapters or expert pools. Independently trained components are not guaranteed to compose; shared representations, routing and joint evaluation are open problems.

### Inference strategy

Start with replicated batch inference on workers that can hold the entire model. Add interactive routing only after measuring latency and availability. Eventually explore sharded inference with redundant stages and recoverable state. Arbitrary volunteer hardware is not suitable for confidential prompts or private training data; initially accept only public or explicitly shareable inputs.

## Trust, safety and governance

Both project publishers and workers may be unreliable or malicious. Separate artifact integrity, contributor identity, computational correctness and model quality: none implies the others.

Use signed manifests, hash verification, bounded workloads, resource isolation and approved local execution backends. Avoid unsafe artifact deserialization and automatically executing downloaded code. Validate untrusted inputs and enforce local resource limits independently of scheduler claims.

Evaluate results using redundant execution, sampled audits, independent benchmarks and robust aggregation where applicable. These techniques are probabilistic and cannot prove arbitrary neural-network training was executed correctly or rule out poisoned models. Keep release authorization separate from task submission; require appropriate review and provenance before publishing accepted checkpoints.

Define project-specific data licenses, model licenses, contributor expectations and release policies. Avoid collecting unnecessary personal information. Provide transparent contribution accounting without requiring financial incentives. The initial network should be permissioned for testing before opening participation broadly.

## Implementation strategy

Use Rust for networking, protocol types, scheduling, artifact storage and the worker daemon. Reuse existing ML runtimes rather than implementing tensor computation from scratch. Potential backends include llama.cpp for inference, PyTorch for training and MLX for Apple Silicon. Backend selection is driven by workload and measured compatibility.

Proposed workspace boundaries (not mandatory initial crate boundaries):

```text
crates/
  protocol/       # Versioned wire types, manifests, signatures
  network/        # Iroh adapter and network abstraction
  artifacts/      # Content-addressed storage and transfers
  registry/       # Project discovery and metadata
  scheduler/      # Work catalogs, leases, acceptance
  executor/       # Local task lifecycle and resource policy
  runtime/        # ML backend interfaces and adapters
  validation/     # Result validation and evaluation
  worker/         # Volunteer daemon
  cli/            # Project and worker administration
```

The reference implementation, protocol specification and documentation are licensed under MIT OR Apache-2.0. Phase 1 is distributed as source from tagged Git commits. `scripts/cross-build` generates third-party notices for each Linux binary; review the open points in `docs/distribution.md` before any binary release. Network service operators follow `docs/operator-policy.md`.

Keep protocol types independent of networking and runtime libraries. Begin with a small number of modules or crates, extracting boundaries as implementation experience warrants. Version the wire format, specify canonical signing encodings, and use integration tests with simulated disconnections and duplicate messages. Instrument queue latency, task completion, transfer volume, cache hit rate, useful compute utilization and failure recovery.

## Development roadmap

| Phase | Deliverable | Exit criterion |
|---|---|---|
| 0: Feasibility | Control-plane and bulk-transfer spikes on multiple machines | Measure discovery, messaging, transfer and reconnection; document dependency and privacy constraints |
| 1: Execution substrate | Project manifests, artifact cache, worker daemon and one scheduling authority | Workers discover a project, obtain tasks and submit verified artifacts; interrupted tasks can be retried |
| 2: Batch inference | One supported small model and inference backend | Multiple heterogeneous machines complete a shared batch with validated, deduplicated results |
| 3: Resilience | Replicated artifacts, coordinator recovery and fault injection | A designated coordinator can fail over without losing committed results or requiring manual task reconstruction |
| 4: Model development | Evaluation, dataset operations and independent fine-tuning | Produce a reproducible, versioned candidate model and evaluation report from distributed work |
| 5: Collaborative training | Small-model local-SGD/DiLoCo experiment | Measure convergence, bandwidth and useful throughput against a conventional baseline |
| 6: Open network | Hardened workers, federated discovery and project governance | Independent operators can host projects and contribute under documented trust and resource policies |
| 7: Research | Elastic model parallelism, sharded inference and modular models | Demonstrate measurable benefits under realistic network and churn conditions |

The [Phase 3 design](docs/phase-3.md) specifies the durability rule, coordinator promotion, and fault tests for the resilience milestone.

The [Phase 4 plan](docs/phase-4.md) specifies the dataset pipeline, independent fine-tuning runs, and distributed evaluation for the first versioned candidate model.

The [Phase 5 plan](docs/phase-5.md) specifies the first DiLoCo experiment, the round lifecycle, and the measurements against a conventional baseline.

### First concrete experiment

Run three or four nodes on separate machines, including at least one non-CUDA system if available. Publish a project manifest, distribute a small quantized language model, split a public prompt dataset into independent tasks, and collect results into a versioned artifact. Disconnect workers during execution, duplicate submissions and interrupt transfers. Test recovery of the scheduling authority separately once failover exists.

Measure completion time, network overhead, cache effectiveness, result acceptance, wasted work and recovery latency. Compare against a single-machine run. Establish correctness and resource control before optimizing throughput or decentralizing additional roles.

## Limitations and open questions

- **Bandwidth and latency:** Large weight updates and activation streams can dominate compute time. Scheduling must account for locality and transfer costs.
- **Memory:** Local-replica training requires sufficient memory for weights, gradients and optimizer state; inference fit does not imply training fit.
- **Heterogeneity:** Backends differ in numerical behavior, supported operations and performance. Bitwise reproducibility is not a general guarantee.
- **Churn:** Volunteer availability is correlated and unpredictable; replication and checkpointing have real overhead.
- **Consistency:** Decentralized metadata does not solve conflicting updates, stale leases or network partitions. Define explicit project-level consistency requirements.
- **Trust:** Result checking can be expensive, and benchmark success does not establish model safety or provenance.
- **Privacy:** Network privacy and data confidentiality are distinct; direct transfers and volunteer execution may expose information.
- **Economics:** Spare hardware is not free compute. Electricity, cooling, hardware wear and bandwidth costs affect willingness to contribute.
- **Availability:** Content addressing alone does not keep artifacts online. Long-term preservation requires active replication and seeders.
- **Governance:** Open infrastructure does not automatically make models publicly owned or legally redistributable. Licenses and project governance must establish those rights.
- **Scale:** Iroh address lookup, gossip and the proposed application protocols must be benchmarked rather than assumed to support very large volunteer populations.

## Relevant prior art

These are starting points for technical investigation, not dependencies or claims of current capabilities:

- [BOINC](https://boinc.berkeley.edu/) — volunteer computing and work units.
- [Veilid](https://veilid.com/) — decentralized application networking; evaluated and dropped in Phase 0.
- [Iroh](https://www.iroh.computer/) — peer-to-peer networking for the control and data planes.
- [Hivemind](https://github.com/learning-at-home/hivemind) — decentralized deep learning.
- [Petals](https://github.com/bigscience-workshop/petals) — distributed model inference and fine-tuning.
- [DiLoCo](https://arxiv.org/abs/2311.08105) — low-communication distributed optimization.
- [OpenDiLoCo](https://github.com/PrimeIntellect-ai/OpenDiLoCo) — implementation of low-communication training.
- [Agora](https://github.com/PluralisResearch/agora) — distributed model-parallel training research.

## Guiding principle

Build a useful distributed execution protocol first. Treat decentralized AI training as a workload that can evolve atop that protocol, rather than making successful large-scale training a condition for the infrastructure to be useful. Preserve the ability for communities to operate, fork and extend the system independently.
