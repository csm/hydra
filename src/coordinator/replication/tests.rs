use super::*;
use hydra_protocol::{
    Project, SigningKey,
    authority::Authority,
    inference::{InferenceRecipe, ShardInput},
};
use std::fs;

#[test]
fn corrupt_pinned_model_blocks_promotion() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let standby = root.join("standby");
    let key = SigningKey::from_bytes(&[11; 32]);
    let project = PublicKey::from(&key);
    let active_key = PublicKey::from(&SigningKey::from_bytes(&[12; 32]));
    let standby_key = PublicKey::from(&SigningKey::from_bytes(&[13; 32]));
    let workers = (14..17)
        .map(|n| PublicKey::from(&SigningKey::from_bytes(&[n; 32])))
        .collect();
    let recipe = InferenceRecipe::v1();
    let input_bytes = serde_json::to_vec(&ShardInput {
        row: 1,
        question: "What is one plus one?".into(),
    })?;
    let cache = Cache::open(standby.join("artifacts"))?;
    let input = cache.insert(input_bytes.as_slice())?;
    let catalog = SignedProject::sign(
        Project {
            generation: 1,
            workers,
            tasks: vec![Task {
                id: 1,
                input,
                recipe: Recipe::Gsm8k(Box::new(recipe.clone())),
            }],
        },
        &key,
    )?;
    catalog.verify(project)?;
    Coordinator::initialize(&standby, project, catalog.clone(), LEASE_SECONDS)?;
    let pair = Authority {
        project,
        generation: 1,
        epoch: 1,
        active: active_key,
        standby: Some(standby_key),
    };
    let authority = SignedAuthority::sign(pair.clone(), &key)?;
    let head = Head::new(authority, 1, State::new(catalog, LEASE_SECONDS))?;
    head.publish(&standby, true)?;

    // The production recipe pins a 1 GB model. A same-length sparse file at its
    // content address reaches the hash check without downloading that model.
    let model = standby
        .join("artifacts")
        .join(recipe.model.digest.to_string());
    File::create(&model)?.set_len(recipe.model.size)?;
    let head_path = standby.join("replicated-v1/head.json");
    let original_head = fs::read(&head_path)?;
    let promotion = SignedAuthority::sign(
        Authority {
            epoch: 2,
            active: standby_key,
            standby: None,
            ..pair
        },
        &key,
    )?;
    let error = Coordinator::promote_standby(&standby, project, promotion).unwrap_err();
    assert!(
        format!("{error:#}").contains("verify model for task 1"),
        "{error:#}"
    );
    assert!(matches!(
        error.downcast_ref::<CacheError>(),
        Some(CacheError::Integrity)
    ));
    assert_eq!(fs::read(&head_path)?, original_head);
    assert_eq!(fs::metadata(&model)?.len(), recipe.model.size);
    assert_eq!(
        fs::read(standby.join("artifacts").join(input.digest.to_string()))?,
        input_bytes
    );
    assert_eq!(Head::load(&standby, project)?.authority.authority.epoch, 1);
    Ok(())
}
