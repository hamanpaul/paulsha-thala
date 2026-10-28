//! WP8：host 證據只經 stdin 進 CLI；daemon 不讀取或掛載 host audit/egress。
//! launch 白名單解析讀自 store 的 `egress_resolutions`（root daemon 寫入）。
//! 判定與 egress_suspect 寫入 store 的 `egress_verdicts`（append-only；同 session／job 判定未變不重寫），
//! job 的 egress_suspect 由該表歷史推導；doctor 仍沿用既有 state/daemon-doctor.json 載體。

use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thala_domain::agent::HarnessKind;
use thala_domain::ids::Seq;
use thala_domain::ids::{ClaimId, JobId};
use thala_domain::job::JobRef;
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_domain::trial::{EgressHostEventRecord, EgressVerdict, EgressVerdictRecord};

use crate::cli::CliError;
use crate::config::DaemonConfig;
use crate::{envelope_io, trial_sampler};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    session: String,
    events: Vec<EgressHostEventRecord>,
}

#[derive(Serialize, PartialEq, Eq)]
struct JobVerdict {
    job: JobRef,
    egress_suspect: bool,
    verdict: EgressVerdict,
}

#[derive(Serialize, PartialEq, Eq)]
struct SessionVerdict {
    session: String,
    jobs: Vec<JobVerdict>,
    container: Vec<EgressVerdict>,
}

pub(super) fn run(args: &[String], config: &DaemonConfig) -> Result<String, CliError> {
    if args.first().map(String::as_str) != Some("egress-verdict") {
        return Err(CliError::Input(super::NOT_IMPLEMENTED));
    }
    if args.len() == 2 && matches!(args[1].as_str(), "--help" | "-h") {
        return Ok("trial egress-verdict：stdin JSON {session, events}；host 證據由 thala-ctl m5 egress-verdict --session 傳入".into());
    }
    if args.len() != 1 {
        return Err(CliError::Input("egress-verdict 只接受 stdin JSON"));
    }
    let mut bytes = Vec::new();
    io::stdin()
        .take(envelope_io::MAX_ENVELOPE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| CliError::Io)?;
    if bytes.len() > envelope_io::MAX_ENVELOPE_BYTES {
        return Err(CliError::Input("host 證據超過大小限制"));
    }
    let input: Input = serde_json::from_slice(&bytes)
        .map_err(|_| CliError::Input("host 證據 stdin 缺少、為空或 JSON 格式錯誤"))?;
    if !safe_component(&input.session)
        || input
            .events
            .iter()
            .any(|event| event.session != input.session)
    {
        return Err(CliError::Input("host 證據 session 不符或格式不安全"));
    }

    let connection = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        false,
    )
    .map_err(|_| CliError::Store)?;
    // 全部 DB 讀取共享同一 snapshot；讀取失敗時尚未寫 doctor 或任何判定。
    let tx = connection
        .unchecked_transaction()
        .map_err(|_| CliError::Store)?;
    let proxy_events =
        thala_store::facts::load_judgment_proxy_events(&tx).map_err(|_| CliError::Store)?;
    let resolutions =
        thala_store::facts::load_egress_resolutions(&tx, None).map_err(|_| CliError::Store)?;
    let provider_hosts = BTreeSet::from(["api.typesafe.ai".to_owned()]);
    let daemon_hosts = BTreeSet::from(["api.typesafe.ai".to_owned(), "api.github.com".to_owned()]);
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CliError::Io)?
        .as_millis()
        .try_into()
        .map_err(|_| CliError::Io)?;
    let mut statement = tx
        .prepare(
            "SELECT j.job_id, j.attempt, j.claim_id, j.agent_harness, j.launched_unix,
                c.terminal_unix, j.state
         FROM jobs j LEFT JOIN job_result_clock c USING(job_id, attempt)
         WHERE j.launched_unix IS NOT NULL ORDER BY j.job_id, j.attempt",
        )
        .map_err(|_| CliError::Store)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, u64>(4)?,
                row.get::<_, Option<u64>>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .map_err(|_| CliError::Store)?;
    let state = Path::new(&config.paths.state_dir);
    // 歷史判定（同一 snapshot）：job 的 egress_suspect 為歷史任一列為真即維持。
    let history =
        thala_store::facts::load_egress_verdicts(&tx, None).map_err(|_| CliError::Store)?;
    let was_suspect = |job: &JobRef| {
        history
            .iter()
            .any(|r| r.egress_suspect && r.job.as_ref() == Some(job))
    };
    let mut report = SessionVerdict {
        session: input.session,
        jobs: Vec::new(),
        container: Vec::new(),
    };
    let mut windows = Vec::new();
    let session_window = input
        .events
        .iter()
        .map(|e| e.observed_unix_ms)
        .fold(None, |acc: Option<(u64, u64)>, t| {
            Some(acc.map_or((t, t), |(lo, hi)| (lo.min(t), hi.max(t))))
        });
    let mut doctors: Vec<DoctorEntry> =
        read_optional(&state.join("daemon-doctor.json"))?.unwrap_or_default();
    for row in rows {
        let (id, attempt, claim, harness, started, terminal, job_state) =
            row.map_err(|_| CliError::Store)?;
        let job = JobRef {
            job: JobId::from(id.clone()),
            attempt,
        };
        // 時窗可信才能判斷是否與 session 重疊；不可信者仍逐 job 評估並標缺證據。
        let trusted_window = if safe_component(&id)
            && started != 0
            && !(job_state == "terminal" && terminal.is_none())
        {
            let start = started.checked_mul(1000).ok_or(CliError::Store)?;
            let end = terminal
                .map(|t| t.checked_mul(1000).ok_or(CliError::Store))
                .transpose()?
                .unwrap_or(now_ms);
            (end >= start).then_some((start, end))
        } else {
            None
        };
        if let (Some((start, end)), Some((first, last))) = (trusted_window, session_window) {
            if start > last || end < first {
                continue;
            }
        }
        let resolved = trusted_window.and_then(|_| {
            let expected: HarnessKind =
                serde_json::from_value(serde_json::Value::String(harness)).ok()?;
            resolutions
                .iter()
                .find(|r| r.job == job && r.harness == expected)
        });
        let (Some((start, end)), Some(resolved)) = (trusted_window, resolved) else {
            // 缺可信時窗或 launch 白名單紀錄：逐 job 標 NoHostEvidence，繼續其餘 job。
            let egress_suspect = was_suspect(&job);
            report.jobs.push(JobVerdict {
                job,
                egress_suspect,
                verdict: EgressVerdict::NoHostEvidence,
            });
            continue;
        };
        let verdict = trial_sampler::job_egress_verdict(
            &tx,
            &job,
            (start, end),
            &input.events,
            &resolved.hosts,
            &resolved.ips,
            &proxy_events,
            &provider_hosts,
        )
        .map_err(|_| CliError::Store)?;
        let suspect = suspicious(&verdict) || was_suspect(&job);
        if suspicious(&verdict) {
            add_doctor(
                &mut doctors,
                Some(ClaimId::from(claim)),
                Some(job.clone()),
                &verdict,
            )?;
        }
        windows.push((job.clone(), start, end));
        report.jobs.push(JobVerdict {
            job,
            egress_suspect: suspect,
            verdict,
        });
    }
    report.container = trial_sampler::container_egress_verdict(
        &tx,
        (0, now_ms),
        &input.events,
        &proxy_events,
        &provider_hosts,
        &daemon_hosts,
        23013,
        &windows,
    )
    .map_err(|_| CliError::Store)?;
    if report.container.is_empty() {
        report.container.push(EgressVerdict::Clean);
    }
    for verdict in &report.container {
        if suspicious(verdict) {
            add_doctor(&mut doctors, None, None, verdict)?;
        }
    }
    drop(statement);
    tx.commit().map_err(|_| CliError::Store)?;
    // 先寫判定（失敗時不留 doctor 以外的半套狀態），已記錄且未變者不重寫（冪等）。
    let recorded_unix = now_ms / 1000;
    let mut fresh = Vec::new();
    for v in &report.jobs {
        let latest = history
            .iter()
            .rev()
            .find(|r| r.session == report.session && r.job.as_ref() == Some(&v.job));
        if latest.map(|r| (r.egress_suspect, &r.verdict)) != Some((v.egress_suspect, &v.verdict)) {
            fresh.push(record(
                &report.session,
                Some(&v.job),
                v.egress_suspect,
                &v.verdict,
                recorded_unix,
            ));
        }
    }
    for verdict in &report.container {
        let known = history
            .iter()
            .any(|r| r.session == report.session && r.job.is_none() && &r.verdict == verdict);
        if !known {
            fresh.push(record(
                &report.session,
                None,
                suspicious(verdict),
                verdict,
                recorded_unix,
            ));
        }
    }
    if !fresh.is_empty() {
        let writer = thala_store::connection::open_checked(
            Path::new(&config.paths.state_db),
            &crate::cli::current_schema_range(),
            true,
        )
        .map_err(|_| CliError::Store)?;
        thala_store::write::record_egress_verdicts(&writer, &fresh).map_err(|_| CliError::Store)?;
    }
    if !doctors.is_empty() {
        envelope_io::write_doctor_entries(state, &doctors).map_err(|_| CliError::Io)?;
    }
    let output = serde_json::to_string_pretty(&report).map_err(|_| CliError::Io)?;
    if report
        .jobs
        .iter()
        .any(|v| v.egress_suspect || v.verdict != EgressVerdict::Clean)
        || report.container.iter().any(|v| *v != EgressVerdict::Clean)
    {
        println!("{output}");
        return Err(CliError::Rejected("外連判定非 Clean；已記錄結果"));
    }
    Ok(output)
}

fn read_optional<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, CliError> {
    match envelope_io::read_json(path) {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(CliError::Io),
    }
}

fn record(
    session: &str,
    job: Option<&JobRef>,
    egress_suspect: bool,
    verdict: &EgressVerdict,
    recorded_unix: u64,
) -> EgressVerdictRecord {
    EgressVerdictRecord {
        session: session.to_owned(),
        job: job.cloned(),
        egress_suspect,
        verdict: verdict.clone(),
        recorded_unix,
        recorded_seq: Seq(0),
    }
}

fn safe_component(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn suspicious(verdict: &EgressVerdict) -> bool {
    matches!(
        verdict,
        EgressVerdict::Violation { .. } | EgressVerdict::JudgmentProxyBypass { .. }
    )
}

fn add_doctor(
    entries: &mut Vec<DoctorEntry>,
    claim: Option<ClaimId>,
    job: Option<JobRef>,
    verdict: &EgressVerdict,
) -> Result<(), CliError> {
    let entry = DoctorEntry {
        kind: DoctorKind::UnexpectedEgress,
        claim,
        job,
        detail: format!(
            "error: egress_suspect：{}",
            serde_json::to_string(verdict).map_err(|_| CliError::Io)?
        ),
    };
    if !entries.contains(&entry) {
        entries.push(entry);
    }
    Ok(())
}
