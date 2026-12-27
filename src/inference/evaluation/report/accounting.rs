//! Attempt accounting from coordinator snapshots, and relay byte counters supplied
//! as supplemental evidence. A quantity that the evidence cannot support is `None`.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use hydra_protocol::{ArtifactRef, PublicKey};
use serde::{Deserialize, Serialize};

use super::super::{bounded, ref_bytes};

const SENT: &str = "relayserver_bytes_sent_total";
const RECEIVED: &str = "relayserver_bytes_recv_total";
const MAX_EVIDENCE_BYTES: u64 = 1024 * 1024;

/// One accepted result, listed in replica slot order within its row.
pub(super) struct Vote {
    pub row: u32,
    pub worker: PublicKey,
    pub attempt: u64,
    pub execution_failed: bool,
}

/// What one verified coordinator snapshot records about a catalog.
pub(super) struct CatalogEvidence {
    pub model: &'static str,
    pub generation: u64,
    pub catalog: ArtifactRef,
    /// The coordinator issues attempt IDs from 1, one for each new lease.
    pub last_attempt: u64,
    pub votes: Vec<Vote>,
}

#[derive(Default, Serialize)]
pub(crate) struct AttemptCounts {
    pub allocated_attempts: u64,
    pub accepted_results: u64,
    /// Leases that ended without a result. The snapshot does not say why.
    pub allocated_without_accepted_result: u64,
    /// Rows that needed a third vote. A tiebreak is not a retry.
    pub tiebreak_rows: u64,
    /// Accepted votes that report an execution failure. These are also not retries.
    pub accepted_execution_failures: u64,
}

impl AttemptCounts {
    fn add(&mut self, other: &Self) -> Result<()> {
        let sum = |a: u64, b: u64| a.checked_add(b).context("attempt count overflow");
        self.allocated_attempts = sum(self.allocated_attempts, other.allocated_attempts)?;
        self.accepted_results = sum(self.accepted_results, other.accepted_results)?;
        self.allocated_without_accepted_result = sum(
            self.allocated_without_accepted_result,
            other.allocated_without_accepted_result,
        )?;
        self.tiebreak_rows = sum(self.tiebreak_rows, other.tiebreak_rows)?;
        self.accepted_execution_failures = sum(
            self.accepted_execution_failures,
            other.accepted_execution_failures,
        )?;
        Ok(())
    }
}

#[derive(Serialize)]
pub(crate) struct CatalogAttempts {
    pub model: &'static str,
    pub generation: u64,
    pub catalog: ArtifactRef,
    #[serde(flatten)]
    pub counts: AttemptCounts,
}

#[derive(Default, Serialize)]
pub(crate) struct ProfileAttempts {
    pub accepted_results: u64,
    pub tiebreak_votes: u64,
    pub accepted_execution_failures: u64,
    /// Snapshots do not keep the worker of an ended lease. This is zero when every
    /// attempt for the model has a result, and unknown otherwise.
    pub allocated_without_accepted_result: Option<u64>,
}

#[derive(Serialize)]
pub(crate) struct AttemptAccounting {
    pub source: &'static str,
    pub limitations: [&'static str; 3],
    pub total: AttemptCounts,
    pub catalogs: Vec<CatalogAttempts>,
    /// Keyed like `profile_metrics`. A profile without an accepted result is absent.
    pub profiles: BTreeMap<String, ProfileAttempts>,
}

pub(super) fn attempts(catalogs: &[CatalogEvidence]) -> Result<AttemptAccounting> {
    let mut total = AttemptCounts::default();
    let mut summaries = Vec::new();
    let mut profiles: BTreeMap<String, ProfileAttempts> = BTreeMap::new();
    let mut unaccepted_by_model: BTreeMap<&str, u64> = BTreeMap::new();
    for catalog in catalogs {
        let mut seen = BTreeSet::new();
        let mut row_votes: BTreeMap<u32, u32> = BTreeMap::new();
        let mut counts = AttemptCounts {
            allocated_attempts: catalog.last_attempt,
            ..AttemptCounts::default()
        };
        for vote in &catalog.votes {
            ensure!(
                (1..=catalog.last_attempt).contains(&vote.attempt) && seen.insert(vote.attempt),
                "accepted results have invalid or repeated attempt IDs"
            );
            let position = row_votes.entry(vote.row).or_default();
            *position += 1;
            let tiebreak = *position == 3;
            counts.accepted_results += 1;
            counts.tiebreak_rows += u64::from(tiebreak);
            counts.accepted_execution_failures += u64::from(vote.execution_failed);
            let profile = profiles
                .entry(format!("{}:{}", catalog.model, vote.worker))
                .or_default();
            profile.accepted_results += 1;
            profile.tiebreak_votes += u64::from(tiebreak);
            profile.accepted_execution_failures += u64::from(vote.execution_failed);
        }
        counts.allocated_without_accepted_result = catalog
            .last_attempt
            .checked_sub(counts.accepted_results)
            .context("more accepted results than allocated attempts")?;
        let unaccepted = unaccepted_by_model.entry(catalog.model).or_default();
        *unaccepted = unaccepted
            .checked_add(counts.allocated_without_accepted_result)
            .context("attempt count overflow")?;
        total.add(&counts)?;
        summaries.push(CatalogAttempts {
            model: catalog.model,
            generation: catalog.generation,
            catalog: catalog.catalog,
            counts,
        });
    }
    for (model, unaccepted) in unaccepted_by_model {
        if unaccepted == 0 {
            let prefix = format!("{model}:");
            for (_, profile) in profiles.iter_mut().filter(|(k, _)| k.starts_with(&prefix)) {
                profile.allocated_without_accepted_result = Some(0);
            }
        }
    }
    Ok(AttemptAccounting {
        source: "verified coordinator snapshots",
        limitations: [
            "The attempt counter is coordinator state and is not signed by workers.",
            "A worker that resumes a live lease reuses its attempt ID, so resumptions and reconnects are not counted.",
            "Rejected submissions and the causes of ended leases are not recorded.",
        ],
        total,
        catalogs: summaries,
        profiles,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    run: ArtifactRef,
    catalogs: Vec<ManifestCatalog>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestCatalog {
    catalog: ArtifactRef,
    before: Option<Sample>,
    after: Option<Sample>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    /// Relative to the manifest's directory.
    file: PathBuf,
    artifact: ArtifactRef,
}

#[derive(Serialize)]
pub(crate) struct CatalogTransfer {
    pub model: &'static str,
    pub generation: u64,
    pub catalog: ArtifactRef,
    pub before: Option<ArtifactRef>,
    pub after: Option<ArtifactRef>,
    pub relay_bytes_sent: Option<u64>,
    pub relay_bytes_received: Option<u64>,
}

#[derive(Serialize)]
pub(crate) struct TransferAccounting {
    /// `pending`, `partial` or `recorded`. Totals exist only when `recorded`.
    pub status: &'static str,
    pub source: &'static str,
    pub unit: &'static str,
    pub limitations: [&'static str; 5],
    pub manifest: Option<ArtifactRef>,
    pub catalogs: Vec<CatalogTransfer>,
    pub total_relay_bytes_sent: Option<u64>,
    pub total_relay_bytes_received: Option<u64>,
}

fn counter(text: &str, name: &str) -> Result<u64> {
    let mut values = text.lines().filter_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        (fields.next() == Some(name)).then(|| (fields.next(), fields.next()))
    });
    let (Some((Some(value), None)), None) = (values.next(), values.next()) else {
        anyhow::bail!("relay sample needs exactly one {name} value");
    };
    value
        .parse()
        .with_context(|| format!("{name} is not a byte count"))
}

/// Read one pinned sample and return its sent and received counters.
fn sample(directory: &Path, sample: &Sample) -> Result<(u64, u64)> {
    ensure!(
        sample.file.components().next().is_some()
            && sample
                .file
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
        "relay sample path must stay below the manifest directory"
    );
    let file = directory
        .join(&sample.file)
        .canonicalize()
        .context("open relay sample")?;
    ensure!(
        file.starts_with(directory),
        "relay sample resolves outside the manifest directory"
    );
    let bytes = bounded(&file, MAX_EVIDENCE_BYTES)?;
    ensure!(
        ref_bytes(&bytes) == sample.artifact,
        "relay sample differs from the manifest"
    );
    let text = std::str::from_utf8(&bytes).context("relay sample is not text")?;
    Ok((counter(text, SENT)?, counter(text, RECEIVED)?))
}

/// Attribute relay counter differences to the verified catalogs of `run`.
pub(super) fn transfer(
    manifest: Option<&Path>,
    run: ArtifactRef,
    catalogs: &[CatalogEvidence],
) -> Result<TransferAccounting> {
    let mut rows: Vec<_> = catalogs
        .iter()
        .map(|c| CatalogTransfer {
            model: c.model,
            generation: c.generation,
            catalog: c.catalog,
            before: None,
            after: None,
            relay_bytes_sent: None,
            relay_bytes_received: None,
        })
        .collect();
    let mut reference = None;
    if let Some(path) = manifest {
        let bytes = bounded(path, MAX_EVIDENCE_BYTES)?;
        let document: Manifest =
            serde_json::from_slice(&bytes).context("malformed transfer evidence manifest")?;
        ensure!(
            document.version == 1,
            "unsupported transfer evidence version"
        );
        ensure!(
            document.run == run,
            "transfer evidence belongs to another run"
        );
        let directory = path
            .canonicalize()
            .context("open transfer evidence manifest")?;
        let directory = directory.parent().context("manifest has no directory")?;
        let mut listed = BTreeSet::new();
        let mut samples = vec![(None, None); rows.len()];
        for entry in &document.catalogs {
            let index = rows
                .iter()
                .position(|row| row.catalog == entry.catalog)
                .context("transfer evidence names a catalog outside this run")?;
            ensure!(listed.insert(index), "transfer evidence repeats a catalog");
            let before = entry
                .before
                .as_ref()
                .map(|s| sample(directory, s))
                .transpose()?;
            let after = entry
                .after
                .as_ref()
                .map(|s| sample(directory, s))
                .transpose()?;
            let row = &mut rows[index];
            row.before = entry.before.as_ref().map(|s| s.artifact);
            row.after = entry.after.as_ref().map(|s| s.artifact);
            samples[index] = (before, after);
        }
        // One relay process is assumed: in catalog order no counter may decrease, so
        // windows cannot overlap. A restart or an out of order run is refused.
        let mut previous = (0u64, 0u64);
        for (row, &(before, after)) in rows.iter_mut().zip(&samples) {
            for value in [before, after].into_iter().flatten() {
                ensure!(
                    value.0 >= previous.0 && value.1 >= previous.1,
                    "relay counters decrease in catalog order"
                );
                previous = value;
            }
            if let (Some(before), Some(after)) = (before, after) {
                row.relay_bytes_sent = Some(after.0 - before.0);
                row.relay_bytes_received = Some(after.1 - before.1);
            }
        }
        reference = Some(ref_bytes(&bytes));
    }
    let measured = rows.iter().filter(|r| r.relay_bytes_sent.is_some()).count();
    let status = if measured == 0 {
        "pending"
    } else if measured < rows.len() {
        "partial"
    } else {
        "recorded"
    };
    let total = |value: fn(&CatalogTransfer) -> Option<u64>| -> Result<Option<u64>> {
        if status != "recorded" {
            return Ok(None);
        }
        rows.iter()
            .try_fold(0u64, |sum, row| sum.checked_add(value(row)?))
            .map(Some)
            .context("relay byte total overflow")
    };
    Ok(TransferAccounting {
        status,
        source: "operator-supplied Iroh relay Prometheus samples",
        unit: "bytes, counted by the relay process",
        limitations: [
            "Samples are unsigned. The manifest author asserts which catalog each pair brackets.",
            "One relay process is assumed, with windows ordered by catalog generation. Restarts are not modeled.",
            "Counters cover all clients of the relay between the two samples, including protocol messages and retransmissions.",
            "Traffic outside the relay or the sampled intervals is excluded, including local coordinator access and model provisioning.",
            "Counters do not identify workers, so there is no breakdown by profile.",
        ],
        manifest: reference,
        total_relay_bytes_sent: total(|r| r.relay_bytes_sent)?,
        total_relay_bytes_received: total(|r| r.relay_bytes_received)?,
        catalogs: rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn evidence(n: u8, last_attempt: u64, votes: Vec<Vote>) -> CatalogEvidence {
        CatalogEvidence {
            model: if n == 0 { "parent" } else { "candidate" },
            generation: u64::from(n) + 1,
            catalog: ref_bytes(&[n]),
            last_attempt,
            votes,
        }
    }

    fn vote(worker: u8, attempt: u64, execution_failed: bool) -> Vote {
        Vote {
            row: 7,
            worker: PublicKey([worker; 32]),
            attempt,
            execution_failed,
        }
    }

    #[test]
    fn separates_ended_leases_from_tiebreaks_and_accepted_failures() -> Result<()> {
        let result = attempts(&[
            evidence(
                0,
                5,
                vec![vote(1, 1, false), vote(2, 3, true), vote(3, 5, false)],
            ),
            evidence(1, 2, vec![vote(1, 1, false), vote(2, 2, false)]),
        ])?;
        let total = &result.total;
        assert_eq!(
            (
                total.allocated_attempts,
                total.accepted_results,
                total.allocated_without_accepted_result,
                total.tiebreak_rows,
                total.accepted_execution_failures
            ),
            (7, 5, 2, 1, 1)
        );
        for (key, profile) in &result.profiles {
            assert_eq!(
                profile.allocated_without_accepted_result,
                key.starts_with("candidate:").then_some(0),
                "{key}"
            );
        }
        for votes in [
            vec![vote(1, 1, false), vote(2, 1, false)],
            vec![vote(1, 3, false)],
            vec![vote(1, 0, false)],
        ] {
            assert!(attempts(&[evidence(0, 2, votes)]).is_err());
        }
        Ok(())
    }

    #[test]
    fn scopes_relay_counters_and_keeps_missing_evidence_pending() -> Result<()> {
        use serde_json::{Value, json};
        let dir = tempfile::tempdir()?;
        let catalogs = [evidence(0, 0, vec![]), evidence(1, 0, vec![])];
        let run = ref_bytes(b"run");
        let write = |name: &str, text: String| -> Result<Value> {
            fs::write(dir.path().join(name), &text)?;
            Ok(json!({"file": name, "artifact": ref_bytes(text.as_bytes())}))
        };
        let prom = |sent: u64, received: u64| {
            format!("# TYPE {SENT} counter\n{SENT} {sent}\n{RECEIVED} {received}\n")
        };
        let a = write("a", prom(10, 20))?;
        let b = write("b", prom(15, 27))?;
        let c = write("c", prom(30, 50))?;
        let manifest = dir.path().join("manifest.json");
        let check = |run_ref: ArtifactRef, entries: Value| -> Result<TransferAccounting> {
            let document = json!({"version": 1, "run": run_ref, "catalogs": entries});
            fs::write(&manifest, serde_json::to_vec(&document)?)?;
            transfer(Some(&manifest), run, &catalogs)
        };
        let entry = |n: usize, before: &Value, after: &Value| json!({"catalog": catalogs[n].catalog, "before": before, "after": after});

        let absent = transfer(None, run, &catalogs)?;
        assert_eq!(absent.status, "pending");
        assert_eq!(absent.total_relay_bytes_sent, None);
        assert_eq!(absent.catalogs[0].relay_bytes_sent, None);

        let full = check(run, json!([entry(0, &a, &b), entry(1, &b, &c)]))?;
        assert_eq!(full.status, "recorded");
        assert_eq!(
            (full.total_relay_bytes_sent, full.total_relay_bytes_received),
            (Some(20), Some(30))
        );

        let one = check(run, json!([entry(0, &a, &b), entry(1, &b, &Value::Null)]))?;
        assert_eq!(one.status, "partial");
        assert_eq!(one.total_relay_bytes_sent, None);
        assert_eq!(one.catalogs[0].relay_bytes_sent, Some(5));
        assert_eq!(one.catalogs[1].relay_bytes_sent, None);

        let good = entry(0, &a, &b);
        assert!(check(ref_bytes(b"other"), json!([good])).is_err());
        assert!(check(run, json!([good, good])).is_err());
        let mut foreign = good.clone();
        foreign["catalog"] = json!(ref_bytes(b"foreign"));
        assert!(check(run, json!([foreign])).is_err());
        assert!(check(run, json!([entry(0, &b, &a)])).is_err());
        // Distinct samples whose windows repeat or partly overlap are refused.
        assert!(check(run, json!([entry(0, &a, &b), entry(1, &a, &b)])).is_err());
        assert!(check(run, json!([entry(0, &a, &c), entry(1, &b, &c)])).is_err());
        assert!(check(run, json!([entry(1, &a, &b), entry(0, &b, &c)])).is_err());
        // A symlink must not reach a sample outside the manifest directory.
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir()?;
            fs::write(outside.path().join("b"), prom(15, 27))?;
            std::os::unix::fs::symlink(outside.path().join("b"), dir.path().join("link"))?;
            let mut linked = b.clone();
            linked["file"] = json!("link");
            assert!(check(run, json!([entry(0, &a, &linked)])).is_err());
        }
        for text in [
            "unrelated 1\n".to_owned(),
            format!("{SENT} 1\n"),
            format!("{SENT} -1\n{RECEIVED} 1\n"),
            format!("{}{SENT} 1\n", prom(1, 1)),
        ] {
            let bad = write("bad", text)?;
            assert!(check(run, json!([entry(0, &a, &bad)])).is_err());
        }
        let mut changed = b.clone();
        changed["artifact"] = json!(ref_bytes(b"changed"));
        assert!(check(run, json!([entry(0, &a, &changed)])).is_err());
        let mut escaping = b.clone();
        escaping["file"] = json!("../b");
        assert!(check(run, json!([entry(0, &a, &escaping)])).is_err());
        let mut missing = b.clone();
        missing["file"] = json!("missing");
        assert!(check(run, json!([entry(0, &a, &missing)])).is_err());
        Ok(())
    }
}
