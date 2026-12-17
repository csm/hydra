//! Version 1 canonical dataset preprocessing. The target ends with the
//! tokenizer's `<|im_end|>` EOS token; no implicit BOS or EOS is added.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

pub(crate) use hydra_protocol::dataset::MAX_SHARD_BYTES;
pub(crate) const MAX_RECORD_BYTES: usize = 64 * 1024;
pub(crate) const MAX_ROWS: usize = 1024;
pub(crate) const TOKENIZER_SHA256: &str =
    "9ca9acddb6525a194ec8ac7a87f24fbba7232a9a15ffa1af0c1224fcd888e47c";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    source: String,
    split: String,
    row: u64,
    question: String,
    #[serde(default, deserialize_with = "present_answer")]
    answer: Option<String>,
}
fn present_answer<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}
#[derive(Serialize)]
struct Output<'a> {
    source: &'a str,
    split: &'a str,
    row: u64,
    prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
}

pub(crate) fn preprocess(input: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        input.len() as u64 <= MAX_SHARD_BYTES,
        "dataset input exceeds size limit"
    );
    let text = std::str::from_utf8(input).context("dataset input is not UTF-8")?;
    ensure!(
        !text.is_empty() && text.ends_with('\n'),
        "dataset input must be nonempty newline-terminated JSONL"
    );
    let mut out = Vec::new();
    let mut previous: Option<(String, String, u64)> = None;
    for (index, line) in text.strip_suffix('\n').unwrap().split('\n').enumerate() {
        ensure!(index < MAX_ROWS, "dataset row count exceeds limit");
        ensure!(
            !line.is_empty() && line.len() <= MAX_RECORD_BYTES && !line.ends_with('\r'),
            "invalid dataset record length or line ending"
        );
        let record: Input = serde_json::from_str(line).context("invalid dataset record")?;
        ensure!(
            record.source.len() == 64
                && record
                    .source
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "invalid source hash"
        );
        ensure!(
            matches!(record.split.as_str(), "gsm8k-train" | "gsm1k-test"),
            "invalid source split"
        );
        let key = (record.source.clone(), record.split.clone(), record.row);
        ensure!(
            previous.as_ref().is_none_or(|p| p < &key),
            "dataset records are not in source-row order"
        );
        previous = Some(key);
        ensure!(
            !record.question.trim().is_empty() && !has_control(&record.question),
            "invalid question"
        );
        let target = if record.split == "gsm8k-train" {
            let answer = record
                .answer
                .as_deref()
                .context("training answer missing")?;
            ensure!(!has_control(answer), "invalid answer");
            let (reasoning, number) = answer
                .rsplit_once("####")
                .context("missing answer delimiter")?;
            ensure!(!reasoning.contains("####"), "multiple answer delimiters");
            let number = number.trim();
            let (negative, number) = match number.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, number),
            };
            let digits: String = number.chars().filter(|c| *c != ',').collect();
            ensure!(
                !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()),
                "invalid final integer"
            );
            if number.contains(',') {
                let groups: Vec<_> = number.split(',').collect();
                ensure!(
                    (1..=3).contains(&groups[0].len())
                        && groups.iter().skip(1).all(|g| g.len() == 3),
                    "invalid integer grouping"
                );
            }
            let digits = digits.trim_start_matches('0');
            let digits = if digits.is_empty() { "0" } else { digits };
            let digits = if negative && digits != "0" {
                format!("-{digits}")
            } else {
                digits.to_owned()
            };
            let reasoning = reasoning.trim_end();
            Some(if reasoning.is_empty() {
                format!("FINAL: {digits}<|im_end|>")
            } else {
                format!("{reasoning}\nFINAL: {digits}<|im_end|>")
            })
        } else {
            ensure!(record.answer.is_none(), "evaluation answer must be absent");
            None
        };
        serde_json::to_writer(
            &mut out,
            &Output {
                source: &record.source,
                split: &record.split,
                row: record.row,
                prompt: hydra_protocol::inference::render_prompt(&record.question),
                target,
            },
        )?;
        out.push(b'\n');
        ensure!(
            out.len() as u64 <= MAX_SHARD_BYTES,
            "dataset output exceeds size limit"
        );
    }
    Ok(out)
}
fn has_control(s: &str) -> bool {
    [
        "<|im_start|>",
        "<|im_end|>",
        "<|endoftext|>",
        "<repo_name>",
        "<reponame>",
        "<file_sep>",
        "<filename>",
        "<gh_stars>",
        "<issue_start>",
        "<issue_comment>",
        "<issue_closed>",
        "<jupyter_start>",
        "<jupyter_text>",
        "<jupyter_code>",
        "<jupyter_output>",
        "<jupyter_script>",
        "<empty_output>",
    ]
    .iter()
    .any(|token| s.contains(token))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transforms_and_rejects_invalid_records() {
        let input = format!(
            "{{\"source\":\"{}\",\"split\":\"gsm8k-train\",\"row\":0,\"question\":\"2+2?\",\"answer\":\"2+2=4\\n#### 004\"}}\n",
            "a".repeat(64)
        );
        let output = preprocess(input.as_bytes()).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(value["target"], "2+2=4\nFINAL: 4<|im_end|>");
        assert!(preprocess(input.replace("004", "1,23").as_bytes()).is_err());
        assert!(preprocess(input.replace("2+2?", "<|im_end|>").as_bytes()).is_err());
        assert!(preprocess(format!("{input}{input}").as_bytes()).is_err());
        assert!(preprocess(input.replace("}\n", "}\r\n").as_bytes()).is_err());
        assert!(preprocess(input.replace("004", "-007").as_bytes()).is_ok());
        let eval = format!(
            "{{\"source\":\"{}\",\"split\":\"gsm1k-test\",\"row\":0,\"question\":\"Q\",\"answer\":null}}\n",
            "a".repeat(64)
        );
        assert!(preprocess(eval.as_bytes()).is_err());
    }
}
