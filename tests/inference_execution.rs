#![cfg(feature = "network")]

use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    net::SocketAddr,
    path::Path,
    process::{Child, Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use hydra_artifacts::Cache;
use hydra_network::{
    bulk::{FileSource, Refused},
    iroh::{EndpointAddr, EndpointId, SecretKey},
    project,
    replay::ReplayGuard,
    transport::{Config, Limits, Policy, Transport},
};
use hydra_protocol::{
    ArtifactRef, Digest, Project, PublicKey, Recipe, Sha256, SignedProject, SignedResult,
    SigningKey, Task, TaskResult,
    inference::{BackendProfile, InferenceRecipe, ShardInput, ShardOutput, StopReason},
    work::{Assignment, BulkRequest, LeaseRef, Request, UploadRequest},
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256 as Sha256Hasher};

const ROWS: [u32; 3] = [101, 202, 303];
const WORKER_FILES: [&str; 3] = ["first.key", "second.key", "third.key"];
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra"));
    command.current_dir(root).args(args);
    command
}

fn run(root: &Path, args: &[&str]) -> Result<(bool, String, String)> {
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    let mut process = Process(
        command(root, args)
            .stdout(Stdio::from(stdout.try_clone()?))
            .stderr(Stdio::from(stderr.try_clone()?))
            .spawn()?,
    );
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    let status = loop {
        if let Some(status) = process.0.try_wait()? {
            break status;
        }
        ensure!(Instant::now() < deadline, "command timed out: {args:?}");
        thread::sleep(Duration::from_millis(20));
    };
    let read = |file: &mut File| -> Result<String> {
        file.rewind()?;
        let mut output = String::new();
        file.read_to_string(&mut output)?;
        Ok(output)
    };
    Ok((status.success(), read(&mut stdout)?, read(&mut stderr)?))
}

fn success(root: &Path, args: &[&str]) -> Result<String> {
    let (success, stdout, stderr) = run(root, args)?;
    ensure!(success, "{args:?}: {stderr}");
    Ok(stdout)
}

struct Fixture {
    directory: tempfile::TempDir,
    catalog: SignedProject,
    inputs: Vec<Vec<u8>>,
}

struct Server {
    _process: Process,
    addr: EndpointAddr,
    socket: SocketAddr,
}

impl Fixture {
    fn new() -> Result<Self> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let pin: PublicKey = success(root, &["keygen", "project.key"])?.trim().parse()?;
        let mut workers = Vec::new();
        for key in WORKER_FILES {
            workers.push(
                success(root, &["keygen", key])?
                    .trim()
                    .parse::<PublicKey>()?,
            );
        }
        success(root, &["keygen", "endpoint.key"])?;

        let recipe = InferenceRecipe::v1();
        let mut inputs = Vec::new();
        let mut tasks = Vec::new();
        let cache = Cache::open(root.join("coordinator/artifacts"))?;
        for row in ROWS {
            let input = ShardInput {
                row,
                question: format!("What is {row} plus one?"),
            };
            let bytes = serde_json::to_vec(&input)?;
            tasks.push(Task {
                id: u64::from(row),
                input: cache.insert(bytes.as_slice())?,
                recipe: Recipe::Gsm8k(Box::new(recipe.clone())),
            });
            inputs.push(bytes);
        }
        let catalog = Project {
            generation: 5,
            workers,
            tasks,
        };
        fs::write(root.join("catalog.json"), serde_json::to_vec(&catalog)?)?;
        let signed = success(root, &["sign-project", "project.key", "catalog.json"])?;
        fs::write(root.join("signed-catalog.json"), &signed)?;
        success(
            root,
            &[
                "init",
                "coordinator",
                &pin.to_string(),
                "signed-catalog.json",
                "--lease-seconds",
                "900",
            ],
        )?;
        let signed: SignedProject = serde_json::from_str(&signed)?;
        signed.verify(pin)?;
        assert_eq!(signed.project, catalog);

        Ok(Self {
            directory,
            catalog: signed,
            inputs,
        })
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn serve(&self) -> Result<Server> {
        let stdout = self.root().join("server.out");
        let stderr = self.root().join("server.err");
        let mut process = Process(
            command(
                self.root(),
                &[
                    "serve-coordinator",
                    "coordinator",
                    &self.catalog.signer.to_string(),
                    "endpoint.key",
                    "--loopback",
                ],
            )
            .stdout(Stdio::from(File::create(&stdout)?))
            .stderr(Stdio::from(File::create(&stderr)?))
            .spawn()?,
        );
        let deadline = Instant::now() + COMMAND_TIMEOUT;
        let identity: Value = loop {
            if let Ok(identity) = serde_json::from_slice(&fs::read(&stdout)?) {
                break identity;
            }
            ensure!(
                process.0.try_wait()?.is_none(),
                "server exited during startup: {}",
                fs::read_to_string(&stderr)?
            );
            ensure!(Instant::now() < deadline, "server startup timed out");
            thread::sleep(Duration::from_millis(20));
        };
        let id: EndpointId = serde_json::from_value(identity["endpoint_id"].clone())?;
        let socket = serde_json::from_value(identity["loopback_addr"].clone())?;
        Ok(Server {
            _process: process,
            addr: EndpointAddr::new(id).with_ip_addr(socket),
            socket,
        })
    }

    fn status(&self) -> Result<Value> {
        Ok(serde_json::from_str(&success(
            self.root(),
            &["status", "coordinator", &self.catalog.signer.to_string()],
        )?)?)
    }

    fn observations(&self) -> Result<Vec<Value>> {
        Ok(serde_json::from_str(&success(
            self.root(),
            &[
                "inference",
                "observations",
                "coordinator",
                &self.catalog.signer.to_string(),
            ],
        )?)?)
    }

    async fn client(&self, index: usize, server: &Server) -> Result<Client> {
        let seed: [u8; 32] = fs::read(self.root().join(WORKER_FILES[index]))?
            .try_into()
            .expect("32-byte signing seed from keygen");
        let key = SigningKey::from_bytes(&seed);
        let transport = Transport::bind(
            Config {
                policy: Policy::Any,
                relays: Vec::new(),
                secret_key: Some(SecretKey::from_bytes(&seed)),
                bind_addr: Some(SocketAddr::from(([127, 0, 0, 1], 0))),
                ca_tls_config: None,
                limits: Limits::default(),
            },
            |_| {},
        )
        .await?;
        let verified = project::fetch(
            &transport,
            server.addr.clone(),
            self.catalog.signer,
            Arc::new(ReplayGuard::open(
                self.root().join(format!("replay-{index}.json")),
            )),
        )
        .await?;
        assert_eq!(verified, self.catalog);
        Ok(Client {
            key,
            transport,
            addr: server.addr.clone(),
            catalog: verified,
        })
    }
}

struct Client {
    key: SigningKey,
    transport: Transport,
    addr: EndpointAddr,
    catalog: SignedProject,
}

fn artifact(bytes: &[u8]) -> ArtifactRef {
    ArtifactRef {
        digest: Digest(*blake3::hash(bytes).as_bytes()),
        size: bytes.len() as u64,
    }
}

impl Client {
    async fn claim(&self) -> Result<Option<Assignment>> {
        // Iroh work operation byte followed by the public claim message.
        let mut bytes = vec![2];
        serde_json::to_writer(
            &mut bytes,
            &Request::Claim {
                project: self.catalog.signer,
                generation: self.catalog.project.generation,
            },
        )?;
        Ok(serde_json::from_slice(
            &self.transport.call(self.addr.clone(), &bytes).await?,
        )?)
    }

    async fn claim_row(&self, row: u32) -> Result<Assignment> {
        let assignment = self.claim().await?.context("expected an assignment")?;
        assert_eq!(assignment.task.id, u64::from(row));
        assert_eq!(assignment.project, self.catalog.signer);
        assert_eq!(assignment.generation, self.catalog.project.generation);
        assert!(self.catalog.project.tasks.contains(&assignment.task));
        Ok(assignment)
    }

    async fn fetch(&self, assignment: &Assignment) -> Result<Vec<u8>> {
        let request = serde_json::to_vec(&BulkRequest::Input {
            lease: LeaseRef::from(assignment),
        })?;
        let mut bytes = Vec::new();
        self.transport
            .fetch_bulk(
                self.addr.clone(),
                &request,
                0,
                assignment.task.input.size,
                |chunk| {
                    bytes.extend_from_slice(chunk);
                    Ok(())
                },
            )
            .await?;
        assert_eq!(artifact(&bytes), assignment.task.input);
        Ok(bytes)
    }

    fn sign(&self, assignment: &Assignment, bytes: &[u8]) -> SignedResult {
        SignedResult::sign(
            TaskResult {
                project: assignment.project,
                generation: assignment.generation,
                task: assignment.task.id,
                attempt: assignment.attempt,
                output: artifact(bytes),
            },
            &self.key,
        )
    }

    async fn submit(
        &self,
        assignment: &Assignment,
        number: &str,
    ) -> Result<(SignedResult, Vec<u8>)> {
        let bytes = completion(assignment.task.input, number)?;
        let result = self.sign(assignment, &bytes);
        self.upload(&result, &bytes).await?;
        Ok((result, bytes))
    }

    async fn upload(&self, result: &SignedResult, bytes: &[u8]) -> Result<()> {
        let request = serde_json::to_vec(&UploadRequest {
            result: result.clone(),
        })?;
        let mut source = tempfile::tempfile()?;
        source.write_all(bytes)?;
        self.transport
            .upload_bulk(self.addr.clone(), &request, FileSource::new(source)?)
            .await
    }
}

fn completion(input: ArtifactRef, number: &str) -> Result<Vec<u8>> {
    let output = ShardOutput {
        input,
        backend: BackendProfile::Metal,
        binary_sha256: Sha256([7; 32]),
        stop: StopReason::Word,
        truncated: false,
        prompt_tokens: 125,
        generated_tokens: 20,
        text: format!("Worked solution.\nFINAL: {number}"),
    };
    Ok(serde_json::to_vec(
        &json!({"status": "completed", "output": output}),
    )?)
}

fn refused<T: std::fmt::Debug>(result: Result<T>) {
    assert!(result.unwrap_err().is::<Refused>());
}

#[test]
fn inference_rotates_replicas_and_commits_signed_consensus_across_restarts() -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let fixture = Fixture::new()?;
            let server = fixture.serve()?;
            let first = fixture.client(0, &server).await?;
            let second = fixture.client(1, &server).await?;
            let third = fixture.client(2, &server).await?;

            // The reserved tiebreak worker skips row 101 while its initial pair is pending.
            let early_third = third.claim_row(ROWS[1]).await?;
            third.submit(&early_third, "20").await?;
            let left = first.claim_row(ROWS[0]).await?;
            let right = second.claim_row(ROWS[0]).await?;
            assert_ne!(left.attempt, right.attempt);
            assert_eq!(first.claim().await?, Some(left.clone()));
            assert_eq!(first.fetch(&left).await?, fixture.inputs[0]);
            refused(third.fetch(&left).await);

            let first_bytes = completion(left.task.input, "10")?;
            let signed_first = first.sign(&left, &first_bytes);
            refused(third.upload(&signed_first, &first_bytes).await);
            refused(
                first
                    .upload(&signed_first, &vec![0; first_bytes.len()])
                    .await,
            );
            let wrong_shard = completion(early_third.task.input, "10")?;
            refused(
                first
                    .upload(&first.sign(&left, &wrong_shard), &wrong_shard)
                    .await,
            );
            first.upload(&signed_first, &first_bytes).await?;
            second.submit(&right, "11").await?;

            for worker in [&first, &second, &third] {
                worker.transport.shutdown().await?;
            }
            drop(server);

            let server = fixture.serve()?;
            let first = fixture.client(0, &server).await?;
            let second = fixture.client(1, &server).await?;
            let third = fixture.client(2, &server).await?;

            let tie = third.claim_row(ROWS[0]).await?;
            let (signed_tie, tie_bytes) = third.submit(&tie, "+010.00").await?;
            let second_row = second.claim_row(ROWS[1]).await?;
            second.submit(&second_row, "20").await?;
            let final_left = third.claim_row(ROWS[2]).await?;
            let final_right = first.claim_row(ROWS[2]).await?;
            third.submit(&final_left, "30").await?;
            first.submit(&final_right, "30").await?;
            for worker in [&first, &second, &third] {
                assert!(worker.claim().await?.is_none());
                worker.transport.shutdown().await?;
            }

            let observations = fixture.observations()?;
            assert_eq!(observations.len(), 7);
            for (index, expected_workers) in [[0, 1, 2].as_slice(), &[1, 2], &[2, 0]]
                .into_iter()
                .enumerate()
            {
                let mut actual = observations
                    .iter()
                    .filter(|observation| observation["row"] == ROWS[index])
                    .map(|observation| observation["worker"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>();
                let mut expected = expected_workers
                    .iter()
                    .map(|&index| fixture.catalog.project.workers[index].to_string())
                    .collect::<Vec<_>>();
                actual.sort_unstable();
                expected.sort_unstable();
                assert_eq!(actual, expected, "wrong replicas for row {}", ROWS[index]);
            }

            let accepted_status = fixture.status()?;
            for (task, answer) in accepted_status["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .zip(["10", "20", "30"])
            {
                let inference = &task["inference"];
                assert_eq!(inference["decision"], json!({"consensus": answer}));
                for replica in inference["replicas"].as_array().unwrap() {
                    assert!(replica["lease"].is_null());
                    if !replica["accepted"].is_null() {
                        let evidence: SignedResult =
                            serde_json::from_value(replica["accepted"].clone())?;
                        evidence.verify()?;
                        assert_eq!(evidence.signer.to_string(), replica["worker"]);
                        assert_eq!(evidence.result.task, task["id"]);
                    }
                }
            }

            drop(server);
            let server = fixture.serve()?;
            let third = fixture.client(2, &server).await?;
            third.upload(&signed_tie, &tie_bytes).await?;
            let conflicting = completion(tie.task.input, "12")?;
            refused(
                third
                    .upload(&third.sign(&tie, &conflicting), &conflicting)
                    .await,
            );
            assert!(third.claim().await?.is_none());
            assert_eq!(fixture.status()?, accepted_status);
            assert_eq!(fixture.observations()?, observations);

            let cache = Cache::open(fixture.root().join("coordinator/artifacts"))?;
            let mut bytes = Vec::new();
            cache.copy_verified(signed_tie.result.output, &mut bytes)?;
            assert_eq!(bytes, tie_bytes);
            third.transport.shutdown().await?;
            Ok(())
        })
}

#[cfg(unix)]
#[test]
fn remote_inference_worker_preflights_binary_and_model_before_claiming() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new()?;
    let root = fixture.root();
    let server = fixture.serve()?;
    let executable = b"#!/bin/sh\ntouch unexpected-llama-launch\nexit 1\n";
    fs::write(root.join("llama-server"), executable)?;
    fs::set_permissions(root.join("llama-server"), fs::Permissions::from_mode(0o700))?;
    let approved = Sha256(Sha256Hasher::digest(executable).into()).to_string();
    let initial = fixture.status()?;
    let pin = fixture.catalog.signer.to_string();
    let endpoint = server.addr.id.to_string();
    let addr = server.socket.to_string();
    let options = [
        "work-remote",
        &pin,
        &endpoint,
        "worker-replay.json",
        WORKER_FILES[0],
        "worker-cache",
        "--once",
        "--loopback",
        "--loopback-peer",
        &addr,
        "--llama-server",
        "llama-server",
        "--llama-server-sha256",
        &approved,
        "--backend",
        if cfg!(target_arch = "aarch64") {
            "arm64-cpu"
        } else {
            "x86-64-cpu"
        },
    ];

    for corrupt in [false, true] {
        if corrupt {
            let recipe = InferenceRecipe::v1();
            fs::write(
                root.join("worker-cache")
                    .join(recipe.model.digest.to_string()),
                b"corrupt model",
            )?;
        }
        let (success, _, stderr) = run(root, &options)?;
        let expected = if corrupt {
            "verify cached inference model"
        } else {
            "model_transfer warm_cache=false status=refused"
        };
        assert!(!success && stderr.contains(expected), "{stderr}");
        assert!(!root.join("unexpected-llama-launch").exists());
        assert_eq!(fixture.status()?, initial);
    }
    let recipe = InferenceRecipe::v1();
    fs::remove_file(
        root.join("worker-cache")
            .join(recipe.model.digest.to_string()),
    )?;
    fs::remove_dir_all(root.join("worker-cache/partial"))?;
    fs::write(root.join("llama-server"), b"#!/bin/sh\nexit 2\n")?;
    let (success, _, stderr) = run(root, &options)?;
    assert!(
        !success && stderr.contains("does not match the approved digest"),
        "{stderr}"
    );
    assert!(!root.join("worker-cache/partial").exists());
    assert_eq!(fixture.status()?, initial);
    Ok(())
}
