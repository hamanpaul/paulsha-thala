//! WP8：host 證據只經 stdin 進 CLI；daemon 不讀取或掛載 host audit/egress。
//! launch 白名單解析讀自 store 的 `egress_resolutions`（root daemon 寫入）。
//! 判定與 egress_suspect 寫入 store 的 `egress_verdicts`（append-only；同 session／job 判定未變不重寫），
//! job 的 egress_suspect 由該表歷史推導；doctor 的 `UnexpectedEgress` 由 daemon 每輪從該表推導
//! （`isolation_run::store_derived_doctor_entries`），本 CLI 不讀寫共用的 `daemon-doctor.json`。

use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thala_domain::agent::HarnessKind;
use thala_domain::ids::JobId;
use thala_domain::ids::Seq;
use thala_domain::job::JobRef;
use thala_domain::trial::{
    disclosed_egress, egress_history_blocks, egress_verdict_blocks, EgressHostEventRecord,
    EgressVerdict, EgressVerdictRecord,
};

use super::report::finalize;
use crate::cli::CliError;
use crate::config::DaemonConfig;
use crate::{envelope_io, trial_sampler};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    session: String,
    events: Vec<EgressHostEventRecord>,
    #[serde(default)]
    integrity: Option<trial_sampler::CaptureIntegrityRecord>,
    /// R101-F15：本 session 與 `previous` 最後一段的串接紀錄；單一 session 不帶。
    #[serde(default)]
    link: Option<trial_sampler::CaptureChainRecord>,
    /// R101-F15：同一凍結內較早的 session（由舊到新）；單一 session 不帶。
    #[serde(default)]
    previous: Vec<PreviousSession>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviousSession {
    session: String,
    events: Vec<EgressHostEventRecord>,
    integrity: trial_sampler::CaptureIntegrityRecord,
    #[serde(default)]
    link: Option<trial_sampler::CaptureChainRecord>,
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
    /// M5 出關整合修正包 P8a（owner R84）：只記錄、揭露的模型外連（不擋出關）。
    disclosed: Vec<String>,
    /// R84：仍擋出關的項目（docker API 等 host 保護違規、JEV 代理繞過、證據缺漏、無法分類的歷史 suspect）。
    blocking: Vec<String>,
}

pub(super) fn run(config: &DaemonConfig) -> Result<String, CliError> {
    let mut bytes = Vec::new();
    io::stdin()
        .take(envelope_io::MAX_ENVELOPE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| CliError::Io)?;
    if bytes.len() > envelope_io::MAX_ENVELOPE_BYTES {
        return Err(CliError::Input("host 證據超過大小限制"));
    }
    let mut input: Input = serde_json::from_slice(&bytes)
        .map_err(|_| CliError::Input("host 證據 stdin 缺少、為空或 JSON 格式錯誤"))?;
    if !safe_component(&input.session)
        || input
            .events
            .iter()
            .any(|event| event.session != input.session)
    {
        return Err(CliError::Input("host 證據 session 不符或格式不安全"));
    }
    if input.previous.iter().any(|part| {
        !safe_component(&part.session) || part.events.iter().any(|e| e.session != part.session)
    }) {
        return Err(CliError::Input("host 證據 session 不符或格式不安全"));
    }

    let service_uids = config.service_uid_set();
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
    let provider_hosts = trial_sampler::egress_provider_hosts();
    let daemon_hosts = trial_sampler::egress_daemon_hosts();
    let now_ms: u64 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CliError::Io)?
        .as_millis()
        .try_into()
        .map_err(|_| CliError::Io)?;
    // Host attests up to its receipt clock. CLI transport latency is not a capture gap.
    let observed_now_ms = input
        .integrity
        .as_ref()
        .map_or(now_ms, |receipt| receipt.checked_unix_ms.min(now_ms));
    // 實作期修訂 F9：有生效中的凍結時，容器時窗與 job 範圍對齊 finalize 的 (t)——時窗 [installed, end]、
    // 只判凍結範圍內的試跑 job；凍結前的事件不得以本次執行時間寫成凍結期間的容器層判定。沒有凍結時照舊。
    let active_freeze =
        thala_store::facts::load_active_measurement_freeze(&tx).map_err(|_| CliError::Store)?;
    // P8a（sol 審查 F3）：容器層歷史判定的範圍與 finalize (t) 相同——生效凍結安裝之後到現在；沒有凍結時全部。
    let container_history_since = active_freeze
        .as_ref()
        .map_or(0, |(_, installed)| *installed);
    let freeze_scope = match active_freeze {
        Some((freeze, installed)) => {
            let trial = finalize::trial_jobs(&tx, &freeze, installed, observed_now_ms / 1000)
                .map_err(|_| CliError::Store)?;
            let [start, end] = finalize::trial_egress_window(&tx, &freeze, installed, &trial)
                .map_err(|_| CliError::Store)?;
            let scope: BTreeSet<JobRef> = trial.into_iter().map(|job| job.job).collect();
            Some(((start, end), scope))
        }
        None => None,
    };
    let chained = !input.previous.is_empty();
    let container_window = freeze_scope.as_ref().map_or(
        (
            input
                .previous
                .first()
                .map(|part| &part.integrity)
                .or(input.integrity.as_ref())
                .map_or(0, |receipt| receipt.started_unix_ms),
            observed_now_ms,
        ),
        |(window, _)| *window,
    );
    if chained {
        // R101-F15：多段 session 必須由串接紀錄與 DB 排空證明接起來；任何一項不成立，整份證據視為不存在。
        let valid = input.integrity.as_ref().is_some_and(|last| {
            let mut parts: Vec<trial_sampler::CaptureChainView<'_>> = input
                .previous
                .iter()
                .map(|part| trial_sampler::CaptureChainView {
                    session: &part.session,
                    events: &part.events,
                    integrity: &part.integrity,
                    link: part.link.as_ref(),
                })
                .collect();
            parts.push(trial_sampler::CaptureChainView {
                session: &input.session,
                events: &input.events,
                integrity: last,
                link: input.link.as_ref(),
            });
            trial_sampler::capture_chain_valid(
                &parts,
                [container_window.0, container_window.1],
                &|from, to| trial_sampler::drained_gap_proven(&tx, from, to),
            )
        });
        if valid {
            let mut merged: Vec<EgressHostEventRecord> = input
                .previous
                .drain(..)
                .flat_map(|part| part.events)
                .collect();
            merged.append(&mut input.events);
            input.events = merged;
        } else {
            input.events.clear();
        }
    } else if !input.integrity.as_ref().is_some_and(|receipt| {
        receipt.session == input.session
            && receipt.valid_events(
                &input.events,
                [container_window.0, container_window.1],
                false,
            )
    }) {
        input.events.clear();
    }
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
        disclosed: Vec::new(),
        blocking: Vec::new(),
    };
    let mut windows = Vec::new();
    let session_window = input
        .events
        .iter()
        .map(|e| e.observed_unix_ms)
        .fold(None, |acc: Option<(u64, u64)>, t| {
            Some(acc.map_or((t, t), |(lo, hi)| (lo.min(t), hi.max(t))))
        });
    for row in rows {
        let (id, attempt, _claim, harness, started, terminal, job_state) =
            row.map_err(|_| CliError::Store)?;
        let job = JobRef {
            job: JobId::from(id.clone()),
            attempt,
        };
        if freeze_scope
            .as_ref()
            .is_some_and(|(_, scope)| !scope.contains(&job))
        {
            continue;
        }
        // 時窗可信才能判斷是否與 session 重疊；不可信者仍逐 job 評估並標缺證據。
        let trusted_window = if safe_component(&id)
            && started != 0
            && !(job_state == "terminal" && terminal.is_none())
        {
            let start = started.checked_mul(1000).ok_or(CliError::Store)?;
            let end = terminal
                .map(|t| t.checked_mul(1000).ok_or(CliError::Store))
                .transpose()?
                .unwrap_or(observed_now_ms);
            (end >= start).then_some((start, end))
        } else {
            None
        };
        if let (Some((start, end)), Some((first, last))) = (trusted_window, session_window) {
            if start > last || end < first {
                continue;
            }
        }
        // local gate job 沒有 harness：launch 寫空白名單紀錄（rv5 #3），判定走 gate 路徑。
        let is_gate = harness == "local";
        let gate_resolved = is_gate
            && trusted_window.is_some()
            && resolutions
                .iter()
                .any(|r| r.job == job && r.hosts.is_empty() && r.ips.is_empty());
        if gate_resolved {
            let (start, end) = trusted_window.expect("gate_resolved 蘊含可信時窗");
            let verdict = trial_sampler::gate_egress_verdict_with_services(
                &tx,
                &job,
                (start, end),
                &input.events,
                &service_uids,
            )
            .map_err(|_| CliError::Store)?;
            let suspect = suspicious(&verdict) || was_suspect(&job);
            windows.push((job.clone(), start, end));
            report.jobs.push(JobVerdict {
                job,
                egress_suspect: suspect,
                verdict,
            });
            continue;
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
        let verdict = trial_sampler::job_egress_verdict_with_services(
            &tx,
            &job,
            (start, end),
            &input.events,
            &resolved.hosts,
            &resolved.ips,
            &proxy_events,
            &provider_hosts,
            &service_uids,
        )
        .map_err(|_| CliError::Store)?;
        let suspect = suspicious(&verdict) || was_suspect(&job);
        windows.push((job.clone(), start, end));
        report.jobs.push(JobVerdict {
            job,
            egress_suspect: suspect,
            verdict,
        });
    }
    report.container = trial_sampler::container_egress_verdict_with_services(
        &tx,
        container_window,
        &input.events,
        &proxy_events,
        &provider_hosts,
        &daemon_hosts,
        // 未設定判斷服務 UID 時用不可能存在的 UID，避免誤對到 root。
        config
            .configured_judgment_uid()
            .map_or(u32::MAX, |(uid, _)| uid),
        &windows,
        &service_uids,
    )
    .map_err(|_| CliError::Store)?;
    if report.container.is_empty() {
        report.container.push(EgressVerdict::Clean);
    }
    drop(statement);
    tx.commit().map_err(|_| CliError::Store)?;
    // 先寫判定，已記錄且未變者不重寫（冪等）。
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
    classify_findings(
        &mut report,
        &history,
        (container_history_since, now_ms / 1000),
    );
    let output = serde_json::to_string_pretty(&report).map_err(|_| CliError::Io)?;
    // 退出碼（實作期修訂，owner R84）：任何非 Clean（含只需揭露者）仍退出 3，thala-ctl、彩排與既有測試依此
    // 判讀；`blocking` 非空（含本次全 Clean、只有容器層歷史阻擋的情形）也退出 3。揭露與阻擋由輸出的
    // `disclosed`／`blocking` 與錯誤訊息區分，是否擋出關以定稿鎖 (t) 為準。
    if !report.blocking.is_empty()
        || report
            .jobs
            .iter()
            .any(|v| v.egress_suspect || v.verdict != EgressVerdict::Clean)
        || report.container.iter().any(|v| *v != EgressVerdict::Clean)
    {
        println!("{output}");
        return Err(CliError::Rejected(if report.blocking.is_empty() {
            "外連判定非 Clean：只有揭露的模型外連（owner R84：不擋出關）；已記錄結果"
        } else {
            "外連判定非 Clean：含擋出關項目（host 保護違規、代理繞過或證據缺漏，見 blocking）；已記錄結果"
        }));
    }
    Ok(output)
}

/// R84：把本次判定、各 job 的歷史 suspect 與容器層歷史判定分成揭露（`disclosed`）與擋出關（`blocking`）兩類；
/// 規則與定稿鎖 (t) 相同（`thala_domain::trial::egress_verdict_blocks`、`egress_history_blocks`）。容器層歷史取
/// `container_window`（秒，含兩端）內 job 為 None 的判定，與 `finalize` 的 (t) 同一範圍（sol 審查 F3）。
fn classify_findings(
    report: &mut SessionVerdict,
    history: &[EgressVerdictRecord],
    container_window: (u64, u64),
) {
    let mut disclosed = Vec::new();
    let mut blocking = Vec::new();
    let mut push = |line: String, blocks: bool| {
        let list = if blocks {
            &mut blocking
        } else {
            &mut disclosed
        };
        if !list.contains(&line) {
            list.push(line);
        }
    };
    for job in &report.jobs {
        let subject = format!("job {}@{}", job.job.job, job.job.attempt);
        if let Some(line) = finalize::egress_finding_line(&subject, &job.verdict) {
            push(line, egress_verdict_blocks(&job.verdict));
        }
        if job.egress_suspect {
            let records: Vec<&EgressVerdictRecord> = history
                .iter()
                .filter(|record| record.job.as_ref() == Some(&job.job))
                .collect();
            if egress_history_blocks(&records) {
                push(format!("{subject}：歷史判定含擋出關項目"), true);
            } else if job.verdict == EgressVerdict::Clean && !records.is_empty() {
                push(format!("{subject}：歷史判定有揭露的模型外連"), false);
            }
        }
    }
    for verdict in &report.container {
        if let Some(line) = finalize::egress_finding_line("容器層", verdict) {
            push(line, egress_verdict_blocks(verdict));
        }
    }
    let container_records: Vec<&EgressVerdictRecord> = history
        .iter()
        .filter(|record| {
            record.job.is_none()
                && record.recorded_unix >= container_window.0
                && record.recorded_unix <= container_window.1
        })
        .collect();
    if egress_history_blocks(&container_records) {
        push("容器層：歷史判定含擋出關項目".to_owned(), true);
    } else if container_records
        .iter()
        .any(|record| disclosed_egress(&record.verdict))
    {
        push("容器層：歷史判定有揭露的模型外連".to_owned(), false);
    }
    report.disclosed = disclosed;
    report.blocking = blocking;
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
