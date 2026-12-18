use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufReader, Read};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::inference::{
    BackendProfile, GSM8K_ROWS, GSM8K_SHA256, InferenceRecipe, MAX_PROMPT_TOKENS,
    MAX_QUESTION_BYTES, MAX_TEXT_BYTES, ShardInput, ShardOutput, StopReason,
};
use hydra_protocol::{
    ArtifactRef, Digest, Project, PublicKey, Recipe, Sha256, SignedProject, Task,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256 as Sha256Hasher};

use crate::coordinator::Coordinator;

pub(crate) mod evaluation;
pub(crate) mod executor;

// Twelve rows spread across the test split, outside the feasibility sample.
const PILOT_ROWS: [u32; 12] = [55, 166, 275, 385, 495, 605, 715, 825, 937, 1045, 1155, 1265];
const DATASET_BYTES: u64 = 749_738;
pub(crate) const LEASE_SECONDS: NonZeroU32 = NonZeroU32::new(900).unwrap();
// JSON can use six bytes to escape one byte of text. Allow room for metadata.
pub(crate) const MAX_SHARD_INPUT_BYTES: u64 = (6 * MAX_QUESTION_BYTES + 256) as u64;
pub(crate) const MAX_OUTCOME_BYTES: u64 = (6 * MAX_TEXT_BYTES + 1024) as u64;

#[derive(clap::Subcommand)]
pub(crate) enum Command {
    /// Stage or report a Phase 4 evaluation.
    Evaluation {
        #[command(subcommand)]
        command: evaluation::Command,
    },
    /// Verify and pre-stage the pinned GGUF, then print its inference recipe.
    StageModel { cache: PathBuf, model: PathBuf },
    /// Verify a staged model against an inference recipe.
    VerifyModel { cache: PathBuf, recipe: PathBuf },
    /// Prepare a batch plan from the pinned GSM8K test split.
    Plan {
        dataset: PathBuf,
        recipe: PathBuf,
        /// Comma-separated zero-based row indices. Defaults to the twelve pilot rows.
        #[arg(long, value_delimiter = ',')]
        rows: Vec<u32>,
    },
    /// Stage shard inputs and initialize a coordinator with a signed inference catalog.
    Publish {
        dataset: PathBuf,
        plan: PathBuf,
        coordinator: PathBuf,
        project_key_file: PathBuf,
        /// Distinct enrolled worker keys in scheduling order. Use four or more for failover.
        #[arg(long, required = true, value_delimiter = ',')]
        workers: Vec<PublicKey>,
        /// Publish a v2 inference catalog with reassignable replica slots.
        #[arg(long)]
        elastic: bool,
        #[arg(long, default_value_t = 1)]
        generation: u64,
    },
    /// Export verified observations from a live or stopped inference coordinator.
    Observations {
        coordinator: PathBuf,
        project_key: PublicKey,
    },
    /// Score a batch from trusted coordinator observations in replica order.
    Validate {
        dataset: PathBuf,
        plan: PathBuf,
        observations: PathBuf,
    },
}

impl Command {
    pub(crate) fn run(self) -> Result<()> {
        match self {
            Self::Evaluation { command } => command.run(),
            Self::StageModel { cache, model } => {
                let file = File::open(model).context("open local GGUF")?;
                let recipe = InferenceRecipe::v1();
                Cache::open(cache)?.import_pinned(recipe.model, recipe.model_sha256, file)?;
                crate::print_json(&recipe)
            }
            Self::VerifyModel { cache, recipe } => {
                let recipe: InferenceRecipe = read_json(&recipe)?;
                recipe.validate()?;
                Cache::open(cache)?.open_pinned(recipe.model, recipe.model_sha256)?;
                Ok(())
            }
            Self::Plan {
                dataset,
                recipe,
                rows,
            } => {
                let dataset = load_dataset(&dataset)?;
                let rows = if rows.is_empty() {
                    &PILOT_ROWS
                } else {
                    rows.as_slice()
                };
                crate::print_json(&BatchPlan::new(read_json(&recipe)?, &dataset, rows)?)
            }
            Self::Publish {
                dataset,
                plan,
                coordinator,
                project_key_file,
                workers,
                elastic,
                generation,
            } => {
                let dataset = load_dataset(&dataset)?;
                let plan: BatchPlan = read_json(&plan)?;
                plan.verify(&dataset)?;
                let key = crate::read_key(&project_key_file)?;
                let tasks = plan.shards.iter().map(|shard| Task {
                    id: u64::from(shard.input.row),
                    input: shard.artifact,
                    recipe: Recipe::Gsm8k(Box::new(plan.recipe.clone())),
                });
                let project = Project {
                    generation,
                    workers,
                    tasks: tasks.collect(),
                };
                let catalog = if elastic {
                    SignedProject::sign_elastic(project, &key)?
                } else {
                    SignedProject::sign(project, &key)?
                };
                let cache = Cache::open(coordinator.join("artifacts"))?;
                for shard in plan.shards {
                    cache.import(shard.artifact, serde_json::to_vec(&shard.input)?.as_slice())?;
                }
                Coordinator::initialize(
                    &coordinator,
                    (&key).into(),
                    catalog.clone(),
                    LEASE_SECONDS,
                )?;
                crate::print_json(&catalog)
            }
            Self::Observations {
                coordinator,
                project_key,
            } => crate::print_json(&Coordinator::open(&coordinator, project_key)?.observations()?),
            Self::Validate {
                dataset,
                plan,
                observations,
            } => {
                let dataset = load_dataset(&dataset)?;
                let plan: BatchPlan = read_json(&plan)?;
                let observations: Vec<Observation> = read_json(&observations)?;
                crate::print_json(&report(plan, &dataset, observations)?)
            }
        }
    }
}

fn initialize_evaluation(
    stage: &Path,
    project: PublicKey,
    coordinator: &Path,
    catalog: &str,
) -> Result<()> {
    ensure!(
        matches!(
            catalog,
            "parent-0" | "parent-1" | "parent-2" | "candidate-0" | "candidate-1" | "candidate-2"
        ),
        "invalid staged catalog name"
    );
    let signed: SignedProject = read_json(&stage.join(format!("{catalog}.json")))?;
    signed.verify(project)?;
    let first = signed
        .project
        .tasks
        .first()
        .context("empty evaluation catalog")?;
    let Recipe::ModelBoundEvalV1(recipe) = &first.recipe else {
        anyhow::bail!("catalog has no model-bound evaluation recipe");
    };
    let source = Cache::open(stage.join("artifacts"))?;
    let destination = Cache::open(coordinator.join("artifacts"))?;
    source.transfer_to(&destination, recipe.run)?;
    destination.import_pinned(
        recipe.model,
        recipe.model_sha256,
        source.open_reader(recipe.model)?,
    )?;
    for task in &signed.project.tasks {
        source.transfer_to(&destination, task.input)?;
    }
    Coordinator::initialize(coordinator, project, signed, LEASE_SECONDS)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    serde_json::from_reader(BufReader::new(file))
        .with_context(|| format!("read {}", path.display()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DatasetRow {
    question: String,
    answer: String,
}

fn load_dataset(path: &Path) -> Result<Vec<DatasetRow>> {
    let mut data = Vec::new();
    File::open(path)?
        .take(DATASET_BYTES + 1)
        .read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 == DATASET_BYTES
            && Sha256(Sha256Hasher::digest(&data).into()) == GSM8K_SHA256,
        "dataset does not match the pinned GSM8K test split"
    );
    let rows = std::str::from_utf8(&data)?
        .lines()
        .map(serde_json::from_str)
        .collect::<serde_json::Result<Vec<_>>>()?;
    ensure!(
        rows.len() == GSM8K_ROWS as usize,
        "unexpected GSM8K row count"
    );
    Ok(rows)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchPlan {
    recipe: InferenceRecipe,
    shards: Vec<PlannedShard>,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlannedShard {
    input: ShardInput,
    artifact: ArtifactRef,
}

impl BatchPlan {
    fn new(recipe: InferenceRecipe, dataset: &[DatasetRow], rows: &[u32]) -> Result<Self> {
        recipe.validate()?;
        ensure!(!rows.is_empty(), "batch has no shards");
        let mut seen = BTreeSet::new();
        let mut shards = Vec::new();
        for &row in rows {
            ensure!(seen.insert(row), "duplicate batch row {row}");
            let entry = dataset
                .get(row as usize)
                .with_context(|| format!("unknown GSM8K row {row}"))?;
            let input = ShardInput {
                row,
                question: entry.question.clone(),
            };
            input
                .validate()
                .with_context(|| format!("invalid GSM8K row {row}"))?;
            let bytes = serde_json::to_vec(&input)?;
            let artifact = ArtifactRef {
                digest: Digest(*blake3::hash(&bytes).as_bytes()),
                size: bytes.len() as u64,
            };
            shards.push(PlannedShard { input, artifact });
        }
        Ok(Self { recipe, shards })
    }

    fn verify(&self, dataset: &[DatasetRow]) -> Result<()> {
        let selected: Vec<_> = self.shards.iter().map(|shard| shard.input.row).collect();
        let expected = Self::new(self.recipe.clone(), dataset, &selected)?;
        ensure!(
            expected.shards == self.shards,
            "plan shards do not match the pinned dataset"
        );
        Ok(())
    }
}

pub(crate) fn decode_shard(task: &Task, bytes: &[u8]) -> Result<ShardInput> {
    ensure!(
        bytes.len() as u64 <= MAX_SHARD_INPUT_BYTES,
        "inference input exceeds size limit"
    );
    let input: ShardInput =
        serde_json::from_slice(bytes).context("decode inference shard input")?;
    match &task.recipe {
        Recipe::ModelBoundEvalV1(recipe) => input.validate_for_rows(recipe.source.rows())?,
        _ => input.validate()?,
    }
    ensure!(
        u64::from(input.row) == task.id,
        "inference input row differs from the catalog task ID"
    );
    Ok(input)
}

pub(crate) fn prompt_limit(recipe: &Recipe) -> u32 {
    match recipe {
        Recipe::ModelBoundEvalV1(_) => hydra_protocol::inference::EVALUATION_MAX_PROMPT_TOKENS,
        _ => MAX_PROMPT_TOKENS,
    }
}

pub(crate) fn decode_outcome(task: &Task, worker: PublicKey, bytes: &[u8]) -> Result<Observation> {
    ensure!(
        bytes.len() as u64 <= MAX_OUTCOME_BYTES,
        "inference output exceeds size limit"
    );
    let outcome: Outcome = serde_json::from_slice(bytes).context("decode inference outcome")?;
    match (&task.recipe, &outcome) {
        (Recipe::ModelBoundEvalV1(recipe), Outcome::Evaluated { execution, outcome }) => {
            ensure!(
                execution.model == recipe.model
                    && execution.run == recipe.run
                    && (1..=64).contains(&execution.threads)
                    && execution.gpu_layers <= 256
                    && execution.binary_size > 0
                    && execution.elapsed_ms <= 610_000
                    && (execution.backend == BackendProfile::Metal || execution.gpu_layers == 0),
                "execution evidence differs from the model-bound recipe"
            );
            outcome.verify_input(task.input, prompt_limit(&task.recipe))?;
            if let Outcome::Completed { output } = outcome.as_ref() {
                ensure!(
                    output.backend == execution.backend
                        && output.binary_sha256 == execution.binary_sha256,
                    "completion differs from the execution profile"
                );
            }
        }
        (Recipe::ModelBoundEvalV1(_), _) => anyhow::bail!("missing model-bound execution evidence"),
        _ => outcome.verify_input(task.input, prompt_limit(&task.recipe))?,
    }
    Ok(Observation {
        row: task.id.try_into()?,
        worker,
        outcome,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Observation {
    pub row: u32,
    pub worker: PublicKey,
    pub outcome: Outcome,
}

impl Observation {
    pub(crate) fn value_for(&self, limit: u32) -> Option<String> {
        self.outcome.vote(limit).1
    }

    pub(crate) fn model_bound(&self) -> Option<(&EvaluationExecution, &Outcome)> {
        match &self.outcome {
            Outcome::Evaluated { execution, outcome } => Some((execution, outcome)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EvaluationExecution {
    pub model: ArtifactRef,
    pub run: ArtifactRef,
    pub backend: BackendProfile,
    pub binary_sha256: Sha256,
    pub binary_size: u64,
    pub threads: u32,
    pub gpu_layers: u32,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Outcome {
    Completed {
        output: ShardOutput,
    },
    ExecutionFailed,
    PromptTooLong {
        prompt_tokens: u32,
    },
    Evaluated {
        execution: EvaluationExecution,
        outcome: Box<Outcome>,
    },
}

impl Outcome {
    fn verify_input(&self, input: ArtifactRef, limit: u32) -> Result<()> {
        match self {
            Self::Completed { output } => ensure!(
                output.input == input,
                "output references a different shard artifact"
            ),
            Self::PromptTooLong { prompt_tokens } => {
                ensure!(*prompt_tokens > limit, "invalid prompt_too_long evidence")
            }
            Self::ExecutionFailed => {}
            Self::Evaluated { .. } => anyhow::bail!("unexpected model-bound outcome"),
        }
        Ok(())
    }

    fn vote(&self, limit: u32) -> (VoteStatus, Option<String>) {
        match self {
            Self::Evaluated { outcome, .. } => outcome.vote(limit),
            Self::ExecutionFailed => (VoteStatus::ExecutionFailed, None),
            Self::PromptTooLong { .. } => (VoteStatus::PromptTooLong, None),
            Self::Completed { output } if output.validate_with_prompt_limit(limit).is_err() => {
                (VoteStatus::InvalidOutput, None)
            }
            Self::Completed { output }
                if output.truncated
                    || !matches!(output.stop, StopReason::Eos | StopReason::Word) =>
            {
                (VoteStatus::UncleanStop, None)
            }
            Self::Completed { output } => match extract_answer(&output.text) {
                Some(answer) => (VoteStatus::Valid, Some(answer)),
                None => (VoteStatus::MalformedAnswer, None),
            },
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum VoteStatus {
    Valid,
    InvalidOutput,
    UncleanStop,
    MalformedAnswer,
    ExecutionFailed,
    PromptTooLong,
}

#[derive(Serialize)]
struct Vote {
    worker: PublicKey,
    backend: Option<BackendProfile>,
    binary_sha256: Option<Sha256>,
    prompt_tokens: Option<u32>,
    generated_tokens: Option<u32>,
    status: VoteStatus,
    answer: Option<String>,
    correct: Option<bool>,
}

impl Vote {
    fn from_observation(
        observation: Observation,
        artifact: ArtifactRef,
        reference: &str,
    ) -> Result<Self> {
        observation
            .outcome
            .verify_input(artifact, MAX_PROMPT_TOKENS)?;
        let (status, answer) = observation.outcome.vote(MAX_PROMPT_TOKENS);
        let mut vote = Self {
            worker: observation.worker,
            backend: None,
            binary_sha256: None,
            prompt_tokens: None,
            generated_tokens: None,
            status,
            correct: answer.as_ref().map(|answer| answer == reference),
            answer,
        };
        match observation.outcome {
            Outcome::Evaluated { .. } => anyhow::bail!("unexpected model-bound outcome"),
            Outcome::ExecutionFailed => {}
            Outcome::PromptTooLong { prompt_tokens } => {
                vote.prompt_tokens = Some(prompt_tokens);
            }
            Outcome::Completed { output } => {
                vote.backend = Some(output.backend);
                vote.binary_sha256 = Some(output.binary_sha256);
                vote.prompt_tokens = Some(output.prompt_tokens);
                vote.generated_tokens = Some(output.generated_tokens);
            }
        }
        Ok(vote)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum RowStatus {
    AwaitingInitialReplicas,
    NeedsTiebreak,
    Consensus,
    Unresolved,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Decision {
    AwaitingInitialReplicas,
    NeedsTiebreak,
    Consensus(String),
    Unresolved,
}

pub(crate) fn decide(values: &[Option<&str>]) -> Result<Decision> {
    let matches = |a: Option<&str>, b| a.is_some() && a == b;
    Ok(match values {
        [] | [_] => Decision::AwaitingInitialReplicas,
        [Some(a), Some(b)] if a == b => Decision::Consensus((*a).to_owned()),
        [_, _] => Decision::NeedsTiebreak,
        [a, b, c] => {
            ensure!(!matches(*a, *b), "tiebreak after initial consensus");
            match c {
                Some(value) if matches(*c, *a) || matches(*c, *b) => {
                    Decision::Consensus((*value).to_owned())
                }
                _ => Decision::Unresolved,
            }
        }
        _ => anyhow::bail!("more than three replica outcomes"),
    })
}

#[derive(Serialize)]
struct RowReport {
    row: u32,
    reference: String,
    status: RowStatus,
    initial_agreement: Option<bool>,
    answer: Option<String>,
    correct: Option<bool>,
    votes: Vec<Vote>,
}

impl RowReport {
    fn new(row: u32, reference: String, votes: Vec<Vote>) -> Result<Self> {
        let values: Vec<_> = votes.iter().map(|vote| vote.answer.as_deref()).collect();
        let initial_agreement =
            (values.len() >= 2).then(|| values[0].is_some() && values[0] == values[1]);
        let (status, answer) = match decide(&values)
            .with_context(|| format!("invalid replica sequence for row {row}"))?
        {
            Decision::AwaitingInitialReplicas => (RowStatus::AwaitingInitialReplicas, None),
            Decision::Consensus(value) => (RowStatus::Consensus, Some(value)),
            Decision::NeedsTiebreak => (RowStatus::NeedsTiebreak, None),
            Decision::Unresolved => (RowStatus::Unresolved, None),
        };
        let correct = answer.as_ref().map(|answer| *answer == reference);
        Ok(Self {
            row,
            reference,
            status,
            initial_agreement,
            answer,
            correct,
            votes,
        })
    }
}

#[derive(Default, Serialize)]
struct Agreement {
    initial_pairs: usize,
    initial_matches: usize,
    awaiting_initial_replicas: usize,
    needs_tiebreak: usize,
    consensus: usize,
    unresolved: usize,
}

#[derive(Default, Serialize)]
struct Accuracy {
    assigned_rows: usize,
    correct_consensus: usize,
    incorrect_consensus: usize,
}

#[derive(Serialize)]
struct BatchReport {
    recipe: InferenceRecipe,
    agreement: Agreement,
    accuracy: Accuracy,
    rows: Vec<RowReport>,
}

fn report(
    plan: BatchPlan,
    dataset: &[DatasetRow],
    observations: Vec<Observation>,
) -> Result<BatchReport> {
    let selected: Vec<_> = plan.shards.iter().map(|shard| shard.input.row).collect();
    plan.verify(dataset)?;

    let mut by_row: BTreeMap<_, Vec<Observation>> =
        selected.iter().map(|&row| (row, Vec::new())).collect();
    for observation in observations {
        let row = observation.row;
        let replicas = by_row
            .get_mut(&row)
            .with_context(|| format!("observation for unassigned row {row}"))?;
        if let Some(previous) = replicas
            .iter()
            .find(|previous| previous.worker == observation.worker)
        {
            ensure!(
                previous == &observation,
                "conflicting observations for worker {} on row {row}",
                observation.worker
            );
            continue;
        }
        ensure!(
            replicas.len() < 3,
            "more than three distinct observations for row {row}"
        );
        replicas.push(observation);
    }

    let mut agreement = Agreement::default();
    let mut accuracy = Accuracy {
        assigned_rows: selected.len(),
        ..Accuracy::default()
    };
    let mut rows = Vec::new();
    for shard in &plan.shards {
        let row = shard.input.row;
        let reference = dataset[row as usize]
            .answer
            .rsplit_once("####")
            .and_then(|(_, number)| normalize_number(number.trim()))
            .with_context(|| format!("invalid GSM8K reference for row {row}"))?;
        let votes = by_row
            .remove(&row)
            .unwrap()
            .into_iter()
            .map(|observation| Vote::from_observation(observation, shard.artifact, &reference))
            .collect::<Result<_>>()
            .with_context(|| format!("invalid observations for row {row}"))?;
        let result = RowReport::new(row, reference, votes)?;
        agreement.initial_pairs += usize::from(result.initial_agreement.is_some());
        agreement.initial_matches += usize::from(result.initial_agreement == Some(true));
        match result.status {
            RowStatus::AwaitingInitialReplicas => agreement.awaiting_initial_replicas += 1,
            RowStatus::NeedsTiebreak => agreement.needs_tiebreak += 1,
            RowStatus::Consensus => agreement.consensus += 1,
            RowStatus::Unresolved => agreement.unresolved += 1,
        }
        accuracy.correct_consensus += usize::from(result.correct == Some(true));
        accuracy.incorrect_consensus += usize::from(result.correct == Some(false));
        rows.push(result);
    }
    Ok(BatchReport {
        recipe: plan.recipe,
        agreement,
        accuracy,
        rows,
    })
}

fn extract_answer(text: &str) -> Option<String> {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let last = lines.next_back()?.strip_prefix("FINAL:")?;
    if lines.any(|line| line.starts_with("FINAL:")) {
        return None;
    }
    normalize_number(last.trim_start_matches([' ', '\t']))
}

// Decimal normalization uses strings to keep large and fractional values exact.
fn normalize_number(number: &str) -> Option<String> {
    let digits = number.strip_prefix(['+', '-']).unwrap_or(number);
    let (integer, fraction) = match digits.split_once('.') {
        Some((integer, fraction)) if ascii_digits(fraction) => {
            (integer, fraction.trim_end_matches('0'))
        }
        Some(_) => return None,
        None => (digits, ""),
    };
    let mut groups = integer.split(',');
    let first = groups.next()?;
    if !ascii_digits(first)
        || (integer.contains(',') && first.len() > 3)
        || !groups.all(|group| group.len() == 3 && ascii_digits(group))
    {
        return None;
    }
    let integer = integer.replace(',', "");
    let integer = integer.trim_start_matches('0');
    let sign = if number.starts_with('-') && (!integer.is_empty() || !fraction.is_empty()) {
        "-"
    } else {
        ""
    };
    let integer = if integer.is_empty() { "0" } else { integer };
    Some(if fraction.is_empty() {
        format!("{sign}{integer}")
    } else {
        format!("{sign}{integer}.{fraction}")
    })
}

fn ascii_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dataset() -> Vec<DatasetRow> {
        (0..4)
            .map(|row| DatasetRow {
                question: format!("Question {row}"),
                answer: "Work\n#### 10".into(),
            })
            .collect()
    }

    fn completion(shard: &PlannedShard, worker: u8, text: &str, stop: StopReason) -> Observation {
        Observation {
            row: shard.input.row,
            worker: PublicKey([worker; 32]),
            outcome: Outcome::Completed {
                output: ShardOutput {
                    input: shard.artifact,
                    backend: BackendProfile::Metal,
                    binary_sha256: Sha256([42; 32]),
                    stop,
                    truncated: false,
                    prompt_tokens: 110,
                    generated_tokens: 6,
                    text: text.into(),
                },
            },
        }
    }

    #[test]
    fn extracts_one_final_decimal_without_rounding() {
        for (response, expected) in [
            ("Work\r\n  FINAL: +01,234.500\r\n  ", Some("1234.5")),
            ("FINAL:\t-000.00", Some("0")),
            ("FINAL: -000.00100", Some("-0.001")),
            ("FINAL: 9007199254740993", Some("9007199254740993")),
            ("FINAL: 1e3", None),
            ("FINAL: 12,34", None),
            ("FINAL: 1,000.", None),
            ("FINAL: 5 dollars", None),
            ("FINAL: 5\nMore work", None),
            ("FINAL: wrong\nFINAL: 5", None),
            ("FINAL: --5", None),
            ("FINAL: ５", None),
        ] {
            assert_eq!(
                extract_answer(response).as_deref(),
                expected,
                "{response:?}"
            );
        }
    }

    #[test]
    fn scores_consensus_and_accuracy_over_all_assigned_rows() {
        let dataset = dataset();
        let plan = BatchPlan::new(InferenceRecipe::v1(), &dataset, &[0, 1, 2, 3]).unwrap();
        let [wrong, correct, unresolved, _] = plan.shards.as_slice() else {
            unreachable!()
        };
        let evidence = vec![
            completion(wrong, 1, "FINAL: 9", StopReason::Eos),
            completion(wrong, 1, "FINAL: 9", StopReason::Eos), // exact replay
            completion(wrong, 2, "Different work\nFINAL: +09.0", StopReason::Word),
            completion(correct, 1, "FINAL: 10", StopReason::Eos),
            completion(correct, 2, "FINAL: 10", StopReason::Limit),
            completion(correct, 3, "FINAL: 10.0", StopReason::Word),
            completion(unresolved, 1, "FINAL: 0", StopReason::Eos),
            completion(unresolved, 2, "FINAL: 1", StopReason::Word),
            completion(unresolved, 3, "FINAL: 10", StopReason::Eos),
        ];
        let report = report(plan, &dataset, evidence).unwrap();
        assert_eq!(report.agreement.initial_pairs, 3);
        assert_eq!(report.agreement.initial_matches, 1);
        assert_eq!(report.agreement.consensus, 2);
        assert_eq!(report.agreement.unresolved, 1);
        assert_eq!(report.agreement.awaiting_initial_replicas, 1);
        assert_eq!(report.accuracy.assigned_rows, 4);
        assert_eq!(report.accuracy.correct_consensus, 1);
        assert_eq!(report.accuracy.incorrect_consensus, 1);
        assert_eq!(report.rows[0].votes.len(), 2);
        assert!(matches!(
            report.rows[1].votes[1].status,
            VoteStatus::UncleanStop
        ));
        assert_eq!(report.rows[2].votes[2].correct, Some(true));
        assert_eq!(report.rows[2].correct, None);
    }

    #[test]
    fn rejects_conflicting_replays_and_wrong_artifact() {
        let dataset = dataset();
        let plan = || BatchPlan::new(InferenceRecipe::v1(), &dataset, &[0]).unwrap();
        let batch = plan();
        let shard = &batch.shards[0];
        let evidence = vec![
            completion(shard, 1, "FINAL: 1", StopReason::Eos),
            completion(shard, 1, "FINAL: 2", StopReason::Eos),
        ];
        assert!(report(batch, &dataset, evidence).is_err());

        let batch = plan();
        let mut observation = completion(&batch.shards[0], 1, "FINAL: 1", StopReason::Eos);
        let Outcome::Completed { output } = &mut observation.outcome else {
            unreachable!()
        };
        output.input.size += 1;
        assert!(report(batch, &dataset, vec![observation]).is_err());

        let mut batch = plan();
        batch.shards[0].input.question.push('?');
        assert!(report(batch, &dataset, vec![]).is_err());
    }

    #[test]
    fn reports_over_cap_prompts_and_truncated_completions_without_votes() {
        let dataset = dataset();
        let plan = BatchPlan::new(InferenceRecipe::v1(), &dataset, &[0]).unwrap();
        let too_long = Observation {
            row: 0,
            worker: PublicKey([1; 32]),
            outcome: Outcome::PromptTooLong { prompt_tokens: 161 },
        };
        let mut truncated = completion(&plan.shards[0], 2, "FINAL: 10", StopReason::Eos);
        let Outcome::Completed { output } = &mut truncated.outcome else {
            unreachable!()
        };
        output.truncated = true;
        let report = report(plan, &dataset, vec![too_long, truncated]).unwrap();
        let votes = &report.rows[0].votes;
        assert!(matches!(votes[0].status, VoteStatus::PromptTooLong));
        assert_eq!(votes[0].prompt_tokens, Some(161));
        assert!(matches!(votes[1].status, VoteStatus::UncleanStop));
        assert!(votes.iter().all(|vote| vote.answer.is_none()));
        assert_eq!(report.agreement.needs_tiebreak, 1);
    }
}
