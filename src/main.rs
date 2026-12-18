mod coordinator;
mod dataset;
#[cfg(feature = "network")]
mod discovery;
mod inference;
#[cfg(feature = "network")]
mod remote;
#[cfg(feature = "network")]
mod replication;
mod training;
mod worker;

use std::fs::File;
use std::io::{self, Read, Write};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use hydra_artifacts::Cache;
use hydra_protocol::authority::{Authority, SignedAuthority};
use hydra_protocol::{ArtifactRef, PublicKey, SignedProject, SigningKey};
use serde::Serialize;
use tempfile::NamedTempFile;

use coordinator::Coordinator;

#[derive(Parser)]
#[command(version, about = "Run a Hydra project")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a private Ed25519 key file and print its public key.
    Keygen { key_file: PathBuf },
    /// Sign a JSON project catalog and print its signed envelope.
    SignProject {
        key_file: PathBuf,
        catalog: PathBuf,
        /// Sign a v2 inference catalog with reassignable replica slots.
        #[arg(long)]
        elastic: bool,
    },
    /// Sign a coordinator authority record using the project key.
    SignAuthority {
        key_file: PathBuf,
        authority: PathBuf,
    },
    /// Add a file to a cache and print its artifact reference.
    CacheAdd { cache: PathBuf, input: PathBuf },
    /// Verify an artifact and write it to a new output file.
    CacheGet {
        cache: PathBuf,
        artifact: PathBuf,
        output: PathBuf,
    },
    /// Prepare and validate the Phase 2 inference experiment.
    Inference {
        #[command(subcommand)]
        command: inference::Command,
    },
    /// Stage, seal, or reproduce the Phase 4 dataset.
    Dataset {
        #[command(subcommand)]
        command: dataset::Command,
    },
    /// Stage or verify a Phase 4 training run.
    Training {
        #[command(subcommand)]
        command: training::Command,
    },
    /// Initialize a coordinator using a pinned project key and signed catalog.
    Init {
        coordinator: PathBuf,
        project_key: PublicKey,
        signed_project: PathBuf,
        /// Lease duration in seconds. Inference and training use their recipe defaults.
        #[arg(long)]
        lease_seconds: Option<NonZeroU32>,
    },
    /// Poll the coordinator for work using a separate local artifact cache.
    Work {
        coordinator: PathBuf,
        project_key: PublicKey,
        worker_key_file: PathBuf,
        cache: PathBuf,
        /// Process at most one task and exit.
        #[arg(long)]
        once: bool,
        #[command(flatten)]
        executor: inference::executor::ExecutorOptions,
        #[command(flatten)]
        training: training::ExecutorOptions,
    },
    /// Verify the contents of one coordinator snapshot.
    VerifyRecovery {
        coordinator: PathBuf,
        project_key: PublicKey,
    },
    /// Freeze a quiesced coordinator and seed a verified standby directory.
    BootstrapStandby {
        active: PathBuf,
        standby: PathBuf,
        project_key: PublicKey,
        signed_authority: PathBuf,
    },
    /// Apply a project-signed promotion to the standby's verified head.
    PromoteStandby {
        coordinator: PathBuf,
        project_key: PublicKey,
        signed_authority: PathBuf,
    },
    /// Print leases and accepted results for the pinned project.
    Status {
        coordinator: PathBuf,
        project_key: PublicKey,
    },
    /// Serve a signed project catalog over Iroh.
    #[cfg(feature = "network")]
    ServeProject(discovery::Serve),
    /// Fetch and verify a catalog against a pinned project key.
    #[cfg(feature = "network")]
    FetchProject(discovery::Fetch),
    /// Serve a coordinator and its signed project catalog over Iroh.
    #[cfg(feature = "network")]
    ServeCoordinator(remote::Serve),
    /// Serve replication requests for a bootstrapped standby.
    #[cfg(feature = "network")]
    ServeStandby(remote::ServeStandby),
    /// Claim tasks and exchange verified artifacts with a remote coordinator.
    #[cfg(feature = "network")]
    WorkRemote(Box<remote::Work>),
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Keygen { key_file } => {
            let mut seed = [0; 32];
            getrandom::fill(&mut seed).map_err(|err| anyhow::anyhow!("generate key: {err}"))?;
            write_new_file(&key_file, |output| Ok(output.write_all(&seed)?))?;
            let key = SigningKey::from_bytes(&seed);
            writeln!(io::stdout().lock(), "{}", PublicKey::from(&key))?;
        }
        Command::SignProject {
            key_file,
            catalog,
            elastic,
        } => {
            let project = serde_json::from_reader(File::open(catalog)?)?;
            let key = read_key(&key_file)?;
            let signed = if elastic {
                SignedProject::sign_elastic(project, &key)?
            } else {
                SignedProject::sign(project, &key)?
            };
            print_json(&signed)?;
        }
        Command::SignAuthority {
            key_file,
            authority,
        } => {
            let authority: Authority = serde_json::from_reader(File::open(authority)?)?;
            print_json(&SignedAuthority::sign(authority, &read_key(&key_file)?)?)?;
        }
        Command::CacheAdd { cache, input } => {
            let artifact = Cache::open(cache)?.insert(File::open(input)?)?;
            print_json(&artifact)?;
        }
        Command::CacheGet {
            cache,
            artifact,
            output,
        } => {
            let artifact: ArtifactRef = serde_json::from_reader(File::open(artifact)?)?;
            let cache = Cache::open(cache)?;
            write_new_file(&output, |file| Ok(cache.copy_verified(artifact, file)?))?;
        }
        Command::Inference { command } => command.run()?,
        Command::Dataset { command } => command.run()?,
        Command::Training { command } => command.run()?,
        Command::Init {
            coordinator,
            project_key,
            signed_project,
            lease_seconds,
        } => {
            let signed: SignedProject = serde_json::from_reader(File::open(signed_project)?)?;
            let lease_seconds = lease_seconds.unwrap_or_else(|| {
                if signed
                    .project
                    .tasks
                    .iter()
                    .any(|task| task.recipe.training_assignment().is_some())
                {
                    training::LEASE_SECONDS
                } else if signed
                    .project
                    .tasks
                    .iter()
                    .any(|task| task.recipe.is_inference())
                {
                    inference::LEASE_SECONDS
                } else {
                    NonZeroU32::new(60).unwrap()
                }
            });
            Coordinator::initialize(&coordinator, project_key, signed, lease_seconds)?;
        }
        Command::Work {
            coordinator,
            project_key,
            worker_key_file,
            cache,
            once,
            executor,
            training,
        } => {
            let key = read_key(&worker_key_file)?;
            let coordinator = Coordinator::open(&coordinator, project_key)?;
            coordinator.authorize((&key).into())?;
            let worker =
                worker::Worker::prepare(&cache, key, &coordinator.project()?, executor, training)?;
            if once {
                if let Some(result) = worker::run_once(&coordinator, &worker)? {
                    print_json(&result)?;
                }
            } else {
                run_worker(&coordinator, &worker)?;
            }
        }
        Command::VerifyRecovery {
            coordinator,
            project_key,
        } => {
            Coordinator::verify_recovery(&coordinator, project_key)?;
        }
        Command::BootstrapStandby {
            active,
            standby,
            project_key,
            signed_authority,
        } => Coordinator::bootstrap_standby(
            &active,
            &standby,
            project_key,
            serde_json::from_reader(File::open(signed_authority)?)?,
        )?,
        Command::PromoteStandby {
            coordinator,
            project_key,
            signed_authority,
        } => Coordinator::promote_standby(
            &coordinator,
            project_key,
            serde_json::from_reader(File::open(signed_authority)?)?,
        )?,
        Command::Status {
            coordinator,
            project_key,
        } => print_json(&Coordinator::open(&coordinator, project_key)?.status()?)?,
        #[cfg(feature = "network")]
        Command::ServeProject(args) => discovery::run(args.run())?,
        #[cfg(feature = "network")]
        Command::FetchProject(args) => discovery::run(args.run())?,
        #[cfg(feature = "network")]
        Command::ServeCoordinator(args) => discovery::run(args.run())?,
        #[cfg(feature = "network")]
        Command::ServeStandby(args) => discovery::run(args.run())?,
        #[cfg(feature = "network")]
        Command::WorkRemote(args) => discovery::run(args.run())?,
    }
    Ok(())
}

fn run_worker(coordinator: &Coordinator, worker: &worker::Worker) -> Result<()> {
    loop {
        match worker::run_once(coordinator, worker) {
            Ok(Some(result)) => {
                print_json(&result)?;
                continue;
            }
            Ok(None) => {}
            Err(error) => eprintln!("worker: {error:#}"),
        }
        thread::sleep(Duration::from_secs(1));
    }
}

fn read_key(path: &Path) -> Result<SigningKey> {
    let mut file = File::open(path).context("open private key file")?;
    let mut seed = [0; 32];
    file.read_exact(&mut seed).context("read private key")?;
    ensure!(file.read(&mut [0])? == 0, "private key must be 32 bytes");
    Ok(SigningKey::from_bytes(&seed))
}

fn write_new_file(path: &Path, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let directory = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = NamedTempFile::new_in(directory)?;
    write(temp.as_file_mut())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)?;
    File::open(directory)?.sync_all()?;
    Ok(())
}

fn print_json(value: &impl Serialize) -> Result<()> {
    let mut output = io::stdout().lock();
    serde_json::to_writer_pretty(&mut output, value)?;
    writeln!(output)?;
    Ok(())
}
