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
use thala_domain::ids::JobId;
use thala_domain::ids::Seq;
use thala_domain::job::JobRef;
use thala_domain::trial::{
    egress_verdict_blocks, EgressHistoryFacts, EgressHostEventRecord, EgressVerdict,
    EgressVerdictRecord,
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
    drop(bytes);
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
    super::trial::limit_scan_cache(&connection);
    // 全部 DB 讀取共享同一 snapshot；讀取失敗時尚未寫 doctor 或任何判定。
    let tx = connection
        .unchecked_transaction()
        .map_err(|_| CliError::Store)?;
    let proxy_evidence =
        thala_store::facts::load_judgment_proxy_evidence(&tx).map_err(|_| CliError::Store)?;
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
            input.events = Vec::new();
        }
    } else if !input.integrity.as_ref().is_some_and(|receipt| {
        receipt.session == input.session
            && receipt.valid_events(
                &input.events,
                [container_window.0, container_window.1],
                false,
            )
    }) {
        input.events = Vec::new();
    }
    drop(input.previous);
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
    let mut jobs = Vec::new();
    for row in rows {
        let (id, attempt, _claim, harness, started, terminal, job_state) =
            row.map_err(|_| CliError::Store)?;
        let job = JobRef {
            job: JobId::from(id),
            attempt,
        };
        if freeze_scope
            .as_ref()
            .is_some_and(|(_, scope)| !scope.contains(&job))
        {
            continue;
        }
        // 時窗可信才能判斷是否與 session 重疊；不可信者仍逐 job 評估並標缺證據。
        let trusted_window = if safe_component(job.job.as_ref())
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
        jobs.push((job, harness, trusted_window));
    }
    drop(freeze_scope);
    let samples = trial_sampler::EgressSamples::load(
        &tx,
        &input.events,
        config.egress_judgment_uid(),
        container_window,
        &proxy_evidence,
        jobs.iter()
            .filter_map(|(job, _, window)| window.map(|w| (job, w))),
    )
    .map_err(|_| CliError::Store)?;
    let evidence = trial_sampler::EgressEvidence::new(
        &samples,
        &resolutions,
        input.events.into(),
        &proxy_evidence,
        &provider_hosts,
        &service_uids,
    );
    let verdicts = evidence.resolved_verdicts(
        jobs.iter()
            .map(|(job, harness, window)| (job, harness.as_str(), *window)),
    );
    report.jobs.reserve_exact(jobs.len());
    for ((job, _, trusted_window), verdict) in jobs.into_iter().zip(verdicts) {
        let Some(((start, end), verdict)) = trusted_window.zip(verdict) else {
            // 缺可信時窗或 launch 白名單紀錄：逐 job 標 NoHostEvidence，繼續其餘 job。
            report.jobs.push(JobVerdict {
                egress_suspect: false,
                job,
                verdict: EgressVerdict::NoHostEvidence,
            });
            continue;
        };
        let suspect = suspicious(&verdict);
        windows.push((job.clone(), start, end));
        report.jobs.push(JobVerdict {
            job,
            egress_suspect: suspect,
            verdict,
        });
    }
    report.container = evidence.container_verdict(&daemon_hosts, &windows);
    if report.container.is_empty() {
        report.container.push(EgressVerdict::Clean);
    }
    drop(statement);
    // 後續只需判定和歷史紀錄。先釋放證據與索引，讀取連線的維護鎖仍持有至函式結束。
    drop(evidence);
    drop((samples, proxy_evidence, resolutions, windows));
    let recorded_unix = now_ms / 1000;
    // 先取得本次判定，再於同一 snapshot 逐列比對。歷史解碼失敗時仍未寫入任何判定。
    let mut history = SessionHistory::new(&report);
    thala_store::facts::visit_egress_verdicts(&tx, None, |row| {
        history.observe(&report, row, (container_history_since, recorded_unix));
    })
    .map_err(|_| CliError::Store)?;
    tx.commit().map_err(|_| CliError::Store)?;
    // 之後不再讀取。釋放讀取用的敘述與分頁，連線和維護共享鎖仍持有至函式結束。
    release_read_cache(&connection);
    // 先寫判定，已記錄且未變者不重寫（冪等）。
    for (job, prior) in report.jobs.iter_mut().zip(&history.jobs) {
        job.egress_suspect |= prior.status.suspect();
    }
    let jobs = report
        .jobs
        .iter()
        .zip(&history.jobs)
        .filter(|(job, prior)| prior.latest_matching_suspect != Some(job.egress_suspect));
    let container = report
        .container
        .iter()
        .zip(&history.known)
        .filter(|(_, known)| !**known);
    // 先數實際要寫的列。剛多一筆就倍增容量會讓寫入期間保留整批額外空間。
    let mut fresh = Vec::with_capacity(jobs.clone().count() + container.clone().count());
    for (job, _) in jobs {
        fresh.push(record(
            &report.session,
            Some(&job.job),
            job.egress_suspect,
            &job.verdict,
            recorded_unix,
        ));
    }
    for (verdict, _) in container {
        fresh.push(record(
            &report.session,
            None,
            suspicious(verdict),
            verdict,
            recorded_unix,
        ));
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
    drop(fresh);
    classify_findings(&mut report, &history);
    drop(history);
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

#[derive(Default)]
struct JobHistory {
    status: EgressHistoryFacts,
    // 同 session 最後一列與本次判定相同才保留其 suspect，讀完歷史才知道最終的 suspect。
    latest_matching_suspect: Option<bool>,
}

struct SessionHistory {
    jobs: Vec<JobHistory>,
    container: EgressHistoryFacts,
    known: Vec<bool>,
}

impl SessionHistory {
    fn new(report: &SessionVerdict) -> Self {
        Self {
            jobs: report.jobs.iter().map(|_| JobHistory::default()).collect(),
            container: EgressHistoryFacts::default(),
            known: vec![false; report.container.len()],
        }
    }

    fn observe(&mut self, report: &SessionVerdict, row: EgressVerdictRecord, window: (u64, u64)) {
        if let Some(job) = &row.job {
            // 讀取 jobs 時已依 job_id、attempt 排序，後續只篩選，未改變順序。
            if let Ok(i) = report.jobs.binary_search_by(|v| v.job.cmp(job)) {
                let prior = &mut self.jobs[i];
                prior.status.observe(&row.verdict, row.egress_suspect);
                if row.session == report.session {
                    prior.latest_matching_suspect =
                        (row.verdict == report.jobs[i].verdict).then_some(row.egress_suspect);
                }
            }
        } else {
            // 容器的阻擋與揭露限凍結時窗（含兩端），去重則看同 session 的全部紀錄。
            if (window.0..=window.1).contains(&row.recorded_unix) {
                self.container.observe(&row.verdict, row.egress_suspect);
            }
            if row.session == report.session {
                for (known, verdict) in self.known.iter_mut().zip(&report.container) {
                    *known = *known || *verdict == row.verdict;
                }
            }
        }
    }
}

fn release_read_cache(connection: &rusqlite::Connection) {
    connection.flush_prepared_statement_cache();
    // 這條專用唯讀連線已結束最後一筆交易。RESET 會維持 schema 寫入關閉，
    // 並丟棄本連線已解析的 schema。保留 SQLite 連線和維護鎖原本的關閉時機。
    let _ = connection.execute_batch("PRAGMA writable_schema=RESET; PRAGMA shrink_memory");
}

/// R84：把本次判定、各 job 的歷史 suspect 與容器層歷史判定分成揭露與擋出關兩類，與定稿鎖 (t) 同一規則。
fn classify_findings(report: &mut SessionVerdict, history: &SessionHistory) {
    let mut disclosed = finalize::DistinctLines::default();
    let mut blocking = finalize::DistinctLines::default();
    let mut push = |line: String, blocks: bool| {
        if blocks {
            blocking.push(line);
        } else {
            disclosed.push(line);
        }
    };
    for (job, prior) in report.jobs.iter().zip(&history.jobs) {
        if !job.egress_suspect && job.verdict == EgressVerdict::Clean {
            continue;
        }
        let subject = format!("job {}@{}", job.job.job, job.job.attempt);
        if let Some(line) = finalize::egress_finding_line(&subject, &job.verdict) {
            push(line, egress_verdict_blocks(&job.verdict));
        }
        if job.egress_suspect {
            if prior.status.blocks() {
                push(format!("{subject}：歷史判定含擋出關項目"), true);
            } else if job.verdict == EgressVerdict::Clean && prior.status.suspect() {
                push(format!("{subject}：歷史判定有揭露的模型外連"), false);
            }
        }
    }
    for verdict in &report.container {
        if let Some(line) = finalize::egress_finding_line("容器層", verdict) {
            push(line, egress_verdict_blocks(verdict));
        }
    }
    if history.container.blocks() {
        push("容器層：歷史判定含擋出關項目".to_owned(), true);
    } else if history.container.disclosed() {
        push("容器層：歷史判定有揭露的模型外連".to_owned(), false);
    }
    report.disclosed = disclosed.into_lines();
    report.blocking = blocking.into_lines();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_history_keeps_suspect_across_sessions_and_matches_only_the_latest_job_verdict() {
        let mut report = SessionVerdict {
            session: "session".into(),
            jobs: [1, 2, 12]
                .map(|attempt| JobVerdict {
                    job: JobRef {
                        job: JobId::from("J"),
                        attempt,
                    },
                    egress_suspect: false,
                    verdict: EgressVerdict::Clean,
                })
                .into(),
            container: vec![EgressVerdict::NoSamples, EgressVerdict::Clean],
            disclosed: Vec::new(),
            blocking: Vec::new(),
        };
        let mut history = SessionHistory::new(&report);
        let model = EgressVerdict::Violation {
            job: None,
            remote_addrs: vec!["192.0.2.1:443".into()],
            hosts: Vec::new(),
        };
        let docker = EgressVerdict::Violation {
            job: None,
            remote_addrs: vec!["192.0.2.1:2375".into()],
            hosts: Vec::new(),
        };
        let current = &report.jobs[1].job;
        let other = &report.jobs[2].job;
        for row in [
            record("session", Some(current), true, &EgressVerdict::Clean, 100),
            record(
                "session",
                Some(current),
                false,
                &EgressVerdict::NoSamples,
                90,
            ),
            record("other", Some(current), true, &model, 0),
            record("session", Some(other), true, &EgressVerdict::Clean, 20),
            record("other", Some(other), false, &docker, 50),
            record("other", None, true, &docker, 9),
            record("other", None, true, &docker, 21),
            record("session", None, false, &EgressVerdict::Clean, 21),
            record("other", None, false, &EgressVerdict::NoSamples, 15),
            record("other", None, true, &model, 10),
        ] {
            history.observe(&report, row, (10, 20));
        }
        assert_eq!(history.jobs[1].latest_matching_suspect, None);
        assert_eq!(history.jobs[2].latest_matching_suspect, Some(true));
        assert_eq!(history.known, [false, true]);
        assert!(!history.container.blocks());
        assert!(history.container.disclosed());
        for (job, prior) in report.jobs.iter_mut().zip(&history.jobs) {
            job.egress_suspect |= prior.status.suspect();
        }
        classify_findings(&mut report, &history);
        assert_eq!(
            report.disclosed,
            [
                "job J@2：歷史判定有揭露的模型外連",
                "容器層：歷史判定有揭露的模型外連",
            ]
        );
        assert_eq!(
            report.blocking,
            [
                "job J@12：歷史判定含擋出關項目",
                "容器層：缺取樣器樣本（NoSamples）",
            ]
        );
        history.observe(&report, record("other", None, true, &docker, 20), (10, 20));
        assert!(history.container.blocks());
    }
}
