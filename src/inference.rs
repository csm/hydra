use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use hydra_artifacts::Cache;
use hydra_protocol::inference::{
    BackendProfile, GSM8K_ROWS, GSM8K_SHA256, InferenceRecipe, MAX_PROMPT_TOKENS, ShardInput,
    ShardOutput, StopReason,
};
use hydra_protocol::{ArtifactRef, Digest, PublicKey, Sha256};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256 as Sha256Hasher};

// Twelve rows spread across the test split, outside the feasibility sample.
const PILOT_ROWS: [u32; 12] = [55, 166, 275, 385, 495, 605, 715, 825, 937, 1045, 1155, 1265];
const DATASET_BYTES: u64 = 749_738;

#[derive(clap::Subcommand)]
pub(crate) enum Command {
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
    /// Score a batch from trusted coordinator observations in arrival order.
    Validate {
        dataset: PathBuf,
        plan: PathBuf,
        observations: PathBuf,
    },
}

impl Command {
    pub(crate) fn run(self) -> Result<()> {
        match self {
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
}

#[derive(PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    row: u32,
    worker: PublicKey,
    outcome: Outcome,
}

#[derive(PartialEq, Eq, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Outcome {
    Completed { output: ShardOutput },
    ExecutionFailed,
    PromptTooLong { prompt_tokens: u32 },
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
        let mut vote = Self {
            worker: observation.worker,
            backend: None,
            binary_sha256: None,
            prompt_tokens: None,
            generated_tokens: None,
            status: VoteStatus::ExecutionFailed,
            answer: None,
            correct: None,
        };
        vote.status = match observation.outcome {
            Outcome::ExecutionFailed => VoteStatus::ExecutionFailed,
            Outcome::PromptTooLong { prompt_tokens } => {
                ensure!(
                    prompt_tokens > MAX_PROMPT_TOKENS,
                    "invalid prompt_too_long evidence"
                );
                vote.prompt_tokens = Some(prompt_tokens);
                VoteStatus::PromptTooLong
            }
            Outcome::Completed { output } => {
                ensure!(
                    output.input == artifact,
                    "output references a different shard artifact"
                );
                vote.backend = Some(output.backend);
                vote.binary_sha256 = Some(output.binary_sha256);
                vote.prompt_tokens = Some(output.prompt_tokens);
                vote.generated_tokens = Some(output.generated_tokens);
                if output.validate().is_err() {
                    VoteStatus::InvalidOutput
                } else if output.truncated
                    || !matches!(output.stop, StopReason::Eos | StopReason::Word)
                {
                    VoteStatus::UncleanStop
                } else if let Some(answer) = extract_answer(&output.text) {
                    vote.correct = Some(answer == reference);
                    vote.answer = Some(answer);
                    VoteStatus::Valid
                } else {
                    VoteStatus::MalformedAnswer
                }
            }
        };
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
        let agrees = |a: &Vote, b: &Vote| a.answer.is_some() && a.answer == b.answer;
        let initial_agreement = (votes.len() >= 2).then(|| agrees(&votes[0], &votes[1]));
        let (status, answer) = match initial_agreement {
            None => (RowStatus::AwaitingInitialReplicas, None),
            Some(true) => {
                ensure!(
                    votes.len() == 2,
                    "row {row} has a tiebreak after initial consensus"
                );
                (RowStatus::Consensus, votes[0].answer.clone())
            }
            Some(false) if votes.len() == 2 => (RowStatus::NeedsTiebreak, None),
            Some(false) => match votes[..2].iter().find(|vote| agrees(vote, &votes[2])) {
                Some(vote) => (RowStatus::Consensus, vote.answer.clone()),
                None => (RowStatus::Unresolved, None),
            },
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
    let expected = BatchPlan::new(plan.recipe, dataset, &selected)?;
    ensure!(
        expected.shards == plan.shards,
        "plan shards do not match the pinned dataset"
    );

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
    for shard in &expected.shards {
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
        recipe: expected.recipe,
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
