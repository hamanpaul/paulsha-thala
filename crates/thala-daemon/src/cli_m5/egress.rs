//! WP8：host 證據只經 stdin 進 CLI；daemon 不讀取或掛載 host audit/egress。
//! 判定與 egress_suspect 留在 Core 可寫的 state/egress-verdicts，沿用既有 doctor 載體。

use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thala_domain::agent::HarnessKind;
use thala_domain::ids::{ClaimId, JobId};
use thala_domain::job::JobRef;
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_domain::trial::{EgressHostEventRecord, EgressVerdict};

use crate::cli::CliError;
use crate::config::DaemonConfig;
use crate::{envelope_io, trial_sampler};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    session: String,
    events: Vec<EgressHostEventRecord>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct JobVerdict {
    job: JobRef,
    egress_suspect: bool,
    verdict: EgressVerdict,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct SessionVerdict {
    session: String,
    jobs: Vec<JobVerdict>,
    container: Vec<EgressVerdict>,
}

/// 讀回 WP8 launch 已有的格式，不重新解析 DNS，也不增加 store 契約。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resolved {
    job: String,
    attempt: u32,
    harness: HarnessKind,
    hosts: BTreeSet<String>,
    ips: BTreeSet<String>,
    #[serde(rename = "unresolved")]
    _unresolved: Vec<String>,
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
    let path = state
        .join("egress-verdicts")
        .join(format!("{}.json", input.session));
    let previous: Option<SessionVerdict> = read_optional(&path)?;
    let mut report = SessionVerdict {
        session: input.session,
        jobs: Vec::new(),
        container: Vec::new(),
    };
    let mut windows = Vec::new();
    let mut doctors: Vec<DoctorEntry> =
        read_optional(&state.join("daemon-doctor.json"))?.unwrap_or_default();
    for row in rows {
        let (id, attempt, claim, harness, started, terminal, job_state) =
            row.map_err(|_| CliError::Store)?;
        if !safe_component(&id) || started == 0 || (job_state == "terminal" && terminal.is_none()) {
            return Err(CliError::Rejected("job 缺少可信的外連判定時窗"));
        }
        let job = JobRef {
            job: JobId::from(id.clone()),
            attempt,
        };
        let start = started.checked_mul(1000).ok_or(CliError::Store)?;
        let end = terminal
            .map(|t| t.checked_mul(1000).ok_or(CliError::Store))
            .transpose()?
            .unwrap_or(now_ms);
        if end < start {
            return Err(CliError::Rejected("job 外連判定時窗無效"));
        }
        let resolved: Resolved = envelope_io::read_json(
            state
                .join("m5/egress-resolved")
                .join(format!("{id}-{attempt}.json")),
        )
        .map_err(|_| CliError::Rejected("launch 外連白名單解析紀錄缺失或損壞"))?;
        let expected_harness: HarnessKind =
            serde_json::from_value(serde_json::Value::String(harness))
                .map_err(|_| CliError::Store)?;
        if resolved.job != id || resolved.attempt != attempt || resolved.harness != expected_harness
        {
            return Err(CliError::Rejected("launch 外連白名單解析紀錄與 job 不符"));
        }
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
        let suspect = suspicious(&verdict)
            || previous
                .as_ref()
                .is_some_and(|p| p.jobs.iter().any(|v| v.job == job && v.egress_suspect));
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
    if !doctors.is_empty() {
        envelope_io::write_doctor_entries(state, &doctors).map_err(|_| CliError::Io)?;
    }
    if previous.as_ref() != Some(&report) {
        envelope_io::write_json_atomic(&path, &report).map_err(|_| CliError::Io)?;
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
