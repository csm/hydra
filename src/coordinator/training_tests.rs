use super::*;
use hydra_protocol::{
    Project, SigningKey, TaskResult,
    training::{self, TrainingResultDescriptor, TrainingRuntime},
};

#[test]
fn training_leases_attempt_caps_and_verified_replay() -> Result<()> {
    let root = tempfile::tempdir()?;
    let cache = Cache::open(root.path().join("artifacts"))?;
    let project_key = SigningKey::from_bytes(&[11; 32]);
    let workers = [
        SigningKey::from_bytes(&[12; 32]),
        SigningKey::from_bytes(&[13; 32]),
    ];
    let pin = PublicKey::from(&project_key);
    let shard_bytes: Vec<Vec<u8>> = (0..16).map(|n| vec![n]).collect();
    let shards: Vec<_> = shard_bytes
        .iter()
        .map(|bytes| cache.insert(bytes.as_slice()))
        .collect::<Result<_, _>>()?;
    let parts: Vec<_> = shard_bytes.iter().map(Vec::as_slice).collect();
    let mut tasks = Vec::new();
    for (seed, worker) in [42, 43].into_iter().zip(&workers) {
        let binding = crate::training::test_binding(seed, shards.clone(), shards[0]);
        let package = training::encode_input_package(&serde_json::to_vec(&binding)?, &parts)?;
        tasks.push(Task {
            id: seed,
            input: cache.insert(package.as_slice())?,
            recipe: Recipe::TrainingV1 {
                worker: worker.into(),
                seed,
            },
        });
    }
    let signed = SignedProject::sign(
        Project {
            generation: 1,
            workers: workers.iter().map(PublicKey::from).collect(),
            tasks,
        },
        &project_key,
    )?;
    Coordinator::initialize(root.path(), pin, signed, crate::training::LEASE_SECONDS)?;
    let coordinator = Coordinator::open(root.path(), pin)?;
    let worker0 = PublicKey::from(&workers[0]);
    let worker1 = PublicKey::from(&workers[1]);
    assert!(coordinator.claim_with_capability(worker0, None)?.is_none());
    let cuda = crate::training::test_binding(42, shards.clone(), shards[0]).cuda;
    let mut weak = cuda;
    weak.min_memory_bytes -= 1;
    assert!(
        coordinator
            .claim_with_capability(worker0, Some(weak))
            .is_err()
    );
    assert!(
        coordinator
            .claim_with_capability(
                PublicKey::from(&SigningKey::from_bytes(&[14; 32])),
                Some(cuda)
            )
            .is_err()
    );
    let first = coordinator
        .claim_with_capability(worker0, Some(cuda))?
        .unwrap();
    assert_eq!(first.task.id, 42);
    assert_eq!(
        coordinator.claim_with_capability(worker0, Some(cuda))?,
        Some(first.clone())
    );
    let other = coordinator
        .claim_with_capability(worker1, Some(cuda))?
        .unwrap();
    assert_eq!(other.task.id, 43);
    // Force expiry without waiting; retain the recorded attempt history.
    {
        let _lock = coordinator.lock()?;
        let mut state = coordinator.load()?;
        state.leases.get_mut(&42).unwrap().expires_at_ms = 0;
        coordinator.save(&state, false)?;
    }
    let retry = coordinator
        .claim_with_capability(worker0, Some(cuda))?
        .unwrap();
    assert_ne!(retry.attempt, first.attempt);
    let (config, weights) = crate::training::adapter::tests::fixture();
    let output_cache = Cache::open(root.path().join("worker-cache"))?;
    let artifact = |bytes: &[u8]| ArtifactRef {
        digest: Digest(*blake3::hash(bytes).as_bytes()),
        size: bytes.len() as u64,
    };
    let binding = crate::training::test_binding(42, shards, artifact(b"dataset"));
    let descriptor = TrainingResultDescriptor {
        version: training::VERSION,
        adapter: artifact(&weights),
        adapter_config: artifact(&config),
        binding: retry.task.input,
        recipe: binding.recipe,
        seed: 42,
        attempt: retry.attempt,
        steps: 512,
        tokens: 512,
        runtime_ms: 1000,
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
    let package =
        training::encode_output_package(&serde_json::to_vec(&descriptor)?, &config, &weights)?;
    let output = output_cache.insert(package.as_slice())?;
    let result = TaskResult {
        project: pin,
        generation: 1,
        task: 42,
        attempt: retry.attempt,
        output,
    };
    let mut stale = result.clone();
    stale.attempt = first.attempt;
    assert!(
        coordinator
            .submit(SignedResult::sign(stale, &workers[0]), &output_cache)
            .is_err()
    );
    let signed_result = SignedResult::sign(result, &workers[0]);
    coordinator.submit(signed_result.clone(), &output_cache)?;
    coordinator.submit(signed_result.clone(), &output_cache)?;
    assert_eq!(coordinator.status()?.tasks[0].accepted, Some(signed_result));
    cache.verify(output)?;
    Coordinator::verify_recovery(root.path(), pin)?;
    // Seed 43 exhausts two attempts independently, including after state reload.
    {
        let _lock = coordinator.lock()?;
        let mut state = coordinator.load()?;
        // Promotion fences every live lease while preserving attempt history.
        state.leases.clear();
        state.verify_shape()?;
        assert_eq!(state.training_attempts[&43], vec![other.attempt]);
        coordinator.save(&state, false)?;
    }
    let retry_other = coordinator
        .claim_with_capability(worker1, Some(cuda))?
        .unwrap();
    assert_ne!(other.attempt, retry_other.attempt);
    {
        let _lock = coordinator.lock()?;
        let mut state = coordinator.load()?;
        state.leases.get_mut(&43).unwrap().expires_at_ms = 0;
        coordinator.save(&state, false)?;
    }
    assert!(
        Coordinator::open(root.path(), pin)?
            .claim_with_capability(worker1, Some(cuda))?
            .is_none()
    );
    Ok(())
}
