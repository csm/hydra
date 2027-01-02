use super::super::develop::tests::{Fixture, Locked};
use super::*;
use hydra_protocol::{
    ArtifactRef, Project, Recipe, SignedProject, SignedResult, SigningKey, Task, TaskResult,
    training::{self, TrainingResultDescriptor, TrainingRuntime},
};
use serde_json::{Value, json};
use std::fs;

/// A coordinator with both committed training results, and the operator records for them.
struct Training {
    coordinator: PathBuf,
    merge: Vec<PathBuf>,
    conversion: Vec<PathBuf>,
}

impl Training {
    fn evidence(&self) -> Option<(&Path, &[PathBuf], &[PathBuf])> {
        Some((&self.coordinator, &self.merge, &self.conversion))
    }
}

/// Commit a synthetic adapter for each seed. `runtime_ms` changes only the result package.
fn train(f: &Fixture, name: &str, runtime_ms: u64) -> Training {
    let root = f.path(name);
    let cache = Cache::open(root.join("artifacts")).unwrap();
    let dataset = f.dev_export.dataset;
    let shard_bytes: Vec<Vec<u8>> = (0..16).map(|n| vec![n]).collect();
    let shards: Vec<ArtifactRef> = shard_bytes
        .iter()
        .map(|bytes| cache.insert(bytes.as_slice()).unwrap())
        .collect();
    let parts: Vec<_> = shard_bytes.iter().map(Vec::as_slice).collect();
    let tasks: Vec<Task> = training::SEEDS
        .into_iter()
        .zip(&f.worker_keys)
        .map(|(seed, &worker)| {
            let binding = crate::training::test_binding(seed, shards.clone(), dataset);
            let package =
                training::encode_input_package(&serde_json::to_vec(&binding).unwrap(), &parts)
                    .unwrap();
            Task {
                id: seed,
                input: cache.insert(package.as_slice()).unwrap(),
                recipe: Recipe::TrainingV1 { worker, seed },
            }
        })
        .collect();
    let catalog = SignedProject::sign(
        Project {
            generation: 1,
            workers: f.worker_keys[..2].to_vec(),
            tasks,
        },
        &f.key,
    )
    .unwrap();
    crate::Coordinator::initialize(&root, f.project, catalog, crate::training::LEASE_SECONDS)
        .unwrap();
    let coordinator = crate::Coordinator::open(&root, f.project).unwrap();
    let (config, weights) = crate::training::adapter::tests::fixture();
    let outputs = Cache::open(root.join("worker-cache")).unwrap();
    for worker in &f.workers[..2] {
        let binding = crate::training::test_binding(42, shards.clone(), dataset);
        let assignment = coordinator
            .claim_with_capability(worker.into(), Some(binding.cuda))
            .unwrap()
            .unwrap();
        let descriptor = TrainingResultDescriptor {
            version: training::VERSION,
            adapter: ref_bytes(&weights),
            adapter_config: ref_bytes(&config),
            binding: assignment.task.input,
            recipe: binding.recipe,
            seed: assignment.task.id,
            attempt: assignment.attempt,
            steps: 512,
            tokens: 512,
            runtime_ms,
            peak_memory_bytes: 1,
            peak_cuda_reserved_bytes: 1,
            output_file_bytes: (config.len() + weights.len()) as u64,
            runtime: TrainingRuntime {
                platform: "Linux-test".into(),
                python: "3.12.16".into(),
                cuda_runtime: "12.8".into(),
                accelerator: "NVIDIA L4".into(),
                torch: "2.7.1+cu128".into(),
                transformers: "4.53.3".into(),
                peft: "0.16.0".into(),
                accelerate: "1.8.1".into(),
                safetensors: "0.5.3".into(),
            },
        };
        let package = training::encode_output_package(
            &serde_json::to_vec(&descriptor).unwrap(),
            &config,
            &weights,
        )
        .unwrap();
        let result = TaskResult {
            project: f.project,
            generation: assignment.generation,
            task: assignment.task.id,
            attempt: assignment.attempt,
            output: outputs.insert(package.as_slice()).unwrap(),
        };
        coordinator
            .submit(SignedResult::sign(result, worker), &outputs)
            .unwrap();
    }
    let (merge, conversion) = records(f, name, &config, &weights);
    Training {
        coordinator: root,
        merge,
        conversion,
    }
}

/// Merge and conversion records that match the adapters and the fixture GGUF bytes.
fn records(f: &Fixture, name: &str, config: &[u8], weights: &[u8]) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let parent: Value = serde_json::from_slice(crate::training::PARENT).unwrap();
    let file = |bytes: &[u8]| json!({"sha256": sha(bytes), "bytes": bytes.len()});
    let gguf = |bytes: &[u8]| {
        json!({
            "q4_k_m_sha256": sha(bytes),
            "q4_k_m_bytes": bytes.len(),
            "convert_command": ["python", "convert", "in", "--outfile", "f16", "--outtype", "f16"],
            "quantize_command": ["quantize", "f16", "out", "Q4_K_M", "4"],
        })
    };
    let (mut merges, mut conversions) = (Vec::new(), Vec::new());
    for seed in training::SEEDS {
        let merged = json!({"seed": seed});
        let merge = serde_json::to_vec(&json!({
            "mode": "merge-exported-adapter",
            "adapter_source_unchanged": true,
            "device": "cpu",
            "parent_manifest_sha256": sha(crate::training::PARENT),
            "adapter_tensor_count": 96,
            "merge_checked_layers": 24,
            "merge_checked_targets_per_layer": ["q_proj", "v_proj"],
            "lora": {"rank": 4, "alpha": 8, "targets": ["q_proj", "v_proj"]},
            "adapter_files": {
                "adapter_config.json": file(config),
                "adapter_model.safetensors": file(weights),
            },
            "merged_files": merged,
        }))
        .unwrap();
        let conversion = serde_json::to_vec(&json!({
            "schema": 1,
            "commit": "88405c1afe4557e6e90e078650d94d61a3a568aa",
            "source": {
                "archive_sha256":
                    "6d0d668d61d3fd223a78890ed6685cd412f3c118df8092ec5f45b9fea9c11759",
            },
            "training_evidence_sha256": sha(&merge),
            "inputs": {"parent": parent["files"], "merged": merged},
            "models": {
                "parent": gguf(b"parent bytes"),
                "merged": gguf(format!("seed {seed} bytes").as_bytes()),
            },
            "tools": {
                "converter": {"sha256": "a"},
                "quantize": {"sha256": "b"},
                "server": {"sha256": "c"},
            },
        }))
        .unwrap();
        merges.push(f.write(&format!("{name}-merge-{seed}"), &merge));
        conversions.push(f.write(&format!("{name}-conversion-{seed}"), &conversion));
    }
    (merges, conversions)
}

/// A completed pilot: training, a v2 development run, the test run, and its report.
struct Pilot {
    f: Fixture,
    training: Training,
    locked: Locked,
    stage: PathBuf,
    coordinators: Vec<PathBuf>,
    report: PathBuf,
}

impl Pilot {
    fn new(answer: &dyn Fn(&str, u32, usize) -> String) -> Self {
        let f = Fixture::new();
        let training = train(&f, "training", 1000);
        let locked = f.locked_with(training.evidence());
        let (stage, coordinators) = f.test_run_answering(&locked, answer);
        let report = report::build_with_evidence(
            stage.clone(),
            f.project,
            f.manifest.clone(),
            f.private.clone(),
            coordinators.clone(),
            &locked.evidence,
            &ReportEvidence::default(),
        )
        .unwrap();
        let report = f.write("report.json", &canonical(&report).unwrap());
        Self {
            f,
            training,
            locked,
            stage,
            coordinators,
            report,
        }
    }

    fn inputs(&self) -> Inputs {
        Inputs {
            stage: self.stage.clone(),
            project: self.f.project,
            manifest: self.f.manifest.clone(),
            private_cache: self.f.private.clone(),
            coordinators: self.coordinators.clone(),
            development: self.locked.evidence.clone(),
            training_coordinator: self.training.coordinator.clone(),
            report: self.report.clone(),
            evidence: ReportEvidence::default(),
        }
    }
}

fn error<T>(result: Result<T>) -> String {
    format!("{:#}", result.err().expect("expected an error"))
}

fn replace(bytes: &[u8], old: &str, new: &str) -> Vec<u8> {
    let text = std::str::from_utf8(bytes).unwrap();
    assert!(text.contains(old), "{old}");
    text.replacen(old, new, 1).into_bytes()
}

#[test]
fn builds_signs_and_verifies_one_manifest_from_the_evidence() {
    let pilot = Pilot::new(&|_, _, _| "FINAL: 1".into());
    let candidate = build(&pilot.inputs()).unwrap();
    let body = canonical(&candidate).unwrap();
    assert_eq!(body, canonical(&build(&pilot.inputs()).unwrap()).unwrap());
    assert_eq!(candidate.selected_seed, 42);
    assert_eq!(candidate.seeds.len(), 2);
    for (seed, worker) in candidate.seeds.iter().zip(&pilot.f.worker_keys) {
        assert_eq!(seed.worker, *worker);
        assert_eq!(
            (seed.accepted_attempt, seed.attempts_used),
            (seed.seed - 41, 1)
        );
    }
    assert_eq!(candidate.parent.gguf.size, 12);
    assert_eq!(
        candidate.report,
        ref_bytes(&fs::read(&pilot.report).unwrap())
    );
    assert_eq!(
        candidate.gaps,
        [
            "improvement_criterion_unmet",
            "missing_reference_evidence",
            "missing_transfer_evidence",
            "unavailable_metric:retry_history",
            "unavailable_metric:single_host_reference",
            "unavailable_metric:transfer_bytes",
            "unavailable_metric:transfer_bytes_by_profile",
        ]
    );

    // The report holds labels and row outcomes. The manifest holds none of them.
    let report = fs::read_to_string(&pilot.report).unwrap();
    let text = String::from_utf8(body.clone()).unwrap();
    for private in [
        "\"rows\"",
        "\"row\"",
        "\"reference\"",
        "\"answer\"",
        "\"correct\"",
        "\"prompt\"",
        "\"observations\"",
        "FINAL:",
        "Question ",
        "Train ",
    ] {
        assert!(!text.contains(private), "{private}");
    }
    assert!(report.contains("\"reference\"") && report.contains("FINAL:"));

    let gaps = candidate.gaps.clone();
    let mut missing = gaps.clone();
    let dropped = missing.remove(0);
    let err = error(sign(&pilot.f.key, &body, &missing));
    assert!(
        err.contains(&format!(
            "missing: [\"{dropped}\"]; not in the manifest: []"
        )),
        "{err}"
    );
    let mut extra = gaps.clone();
    extra.push("invented".into());
    let err = error(sign(&pilot.f.key, &body, &extra));
    assert!(
        err.contains("missing: []; not in the manifest: [\"invented\"]"),
        "{err}"
    );
    let compact = serde_json::to_vec(&candidate).unwrap();
    let err = error(sign(&pilot.f.key, &compact, &gaps));
    assert!(err.contains("manifest is not canonical"), "{err}");

    let document = sign(&pilot.f.key, &body, &gaps).unwrap();
    assert_eq!(document, sign(&pilot.f.key, &body, &gaps).unwrap());
    let signed = pilot.f.write("signed.json", &document);
    let project = pilot.f.project;
    verify(&signed, project, None).unwrap();
    verify(&signed, project, Some(&pilot.inputs())).unwrap();

    let other = PublicKey::from(&SigningKey::from_bytes(&[41; 32]));
    let err = error(verify(&signed, other, None));
    assert!(err.contains("project signer does not match"), "{err}");
    let flipped = replace(&document, "\"selected_seed\": 42", "\"selected_seed\": 43");
    let err = error(load_signed(&flipped, project));
    assert!(err.contains("differs from its signature"), "{err}");
    let spaced = replace(&document, "\"selected_seed\": ", "\"selected_seed\":  ");
    let err = error(load_signed(&spaced, project));
    assert!(err.contains("manifest is not canonical"), "{err}");

    // A validly signed manifest that the evidence does not derive fails the rebuild.
    let mut forged = candidate.clone();
    forged.seeds[0].attempts_used = 2;
    let forged = sign(&pilot.f.key, &canonical(&forged).unwrap(), &gaps).unwrap();
    let forged = pilot.f.write("forged.json", &forged);
    verify(&forged, project, None).unwrap();
    let err = error(verify(&forged, project, Some(&pilot.inputs())));
    assert!(
        err.contains("differs from the manifest rebuilt from the evidence"),
        "{err}"
    );

    // One more byte in a report that parses to the same value.
    let mut inputs = pilot.inputs();
    let mut padded = fs::read(&pilot.report).unwrap();
    padded.push(b'\n');
    inputs.report = pilot.f.write("padded.json", &padded);
    let err = error(build(&inputs));
    assert!(err.contains("supplied report differs"), "{err}");

    // Valid results for the same assignments that are not the ones the lineage binds.
    let mut inputs = pilot.inputs();
    inputs.training_coordinator = train(&pilot.f, "other-training", 2000).coordinator;
    let err = error(build(&inputs));
    assert!(
        err.contains("seed 42 differs from the signed development lineage"),
        "{err}"
    );
}

#[test]
fn signs_a_candidate_that_scored_worse_than_the_parent() {
    let pilot = Pilot::new(&|catalog, row, worker| {
        if !catalog.starts_with("candidate") {
            "FINAL: 1".into()
        } else if row < 10 {
            format!("FINAL: {}", worker + 2)
        } else {
            "FINAL: 2".into()
        }
    });
    let candidate = build(&pilot.inputs()).unwrap();
    for gap in [
        "improvement_criterion_unmet",
        "paired_consensus_below_minimum",
    ] {
        assert!(candidate.gaps.iter().any(|g| g == gap), "{gap}");
    }
    let document = sign(
        &pilot.f.key,
        &canonical(&candidate).unwrap(),
        &candidate.gaps,
    )
    .unwrap();
    load_signed(&document, pilot.f.project).unwrap();
}

#[test]
fn refuses_a_development_run_without_signed_lineage() {
    let f = Fixture::new();
    let locked = f.locked();
    // The lineage check comes first, so the later inputs are never read.
    let absent = f.path("absent");
    let err = error(build(&Inputs {
        stage: absent.clone(),
        project: f.project,
        manifest: f.manifest.clone(),
        private_cache: f.private.clone(),
        coordinators: vec![absent.clone(); 6],
        development: locked.evidence,
        training_coordinator: absent.clone(),
        report: absent,
        evidence: ReportEvidence::default(),
    }));
    assert!(err.contains("no signed lineage (v1)"), "{err}");
}

#[test]
fn rebuild_options_are_all_or_none() {
    let project = PublicKey::from(&SigningKey::from_bytes(&[40; 32]));
    assert!(Rebuild::default().inputs(project).unwrap().is_none());
    let partial = Rebuild {
        report: Some("report.json".into()),
        ..Rebuild::default()
    };
    let err = error(partial.inputs(project));
    assert!(err.contains("six --coordinators"), "{err}");
}
