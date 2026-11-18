//! §7.2 定稿鎖的報表外事實（F-RPT6 主體、F-FRZ5、F-ISS3、F-RPT14、F-BYP7）。WP1 `finalize_blockers` 判報表內
//! 可判的各項；本模組補 `--out` 目錄內的凍結檔 (e)、價格表與 issues 登記 (l)、所在 checkout 的 HEAD (n)、
//! F-RC1 子集結果 (r)、witness 清單的稽核類 (s) 與對照臂原始檔 (u)，以及真並行隔離／外連 evidence (q)(t)。只讀，不寫。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::intervention::{JobCheckpointKind, WitnessVerdict};
use thala_domain::job::JobRef;
use thala_domain::measurement::{
    finalize_blockers, freeze_digest, CohortReportView, MeasurementFreezeRecord,
    ParallelWindowView, PriceTableRecord, RegisteredIssueRecord, RouteVersionKind,
};
use thala_domain::trial::{
    disclosed_egress, docker_api_target, host_protection_violation, isolation_verdict,
    EgressVerdict, EgressVerdictRecord, IsolationProbeRecord, IsolationVerdict,
};
use thala_git::cli::GitCli;
use thala_store::{connection::StoreError, facts};

use super::signoffs::withdrawal_blocker;
use super::usage::verify_control_raw;
use crate::cli::CliError;
use crate::trial_sampler;

/// 單一 git 子程序的期限；逾時即視同讀不到 HEAD。
const GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// 編排者裁決（缺口 9）：`<out>/rc-subset/<build>.json`，由 WP17 寫出。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RcSubsetResult {
    build: String,
    passed: bool,
}

/// 全部定稿 blocker，依 §7.2 字母排序（同字母保留產生順序）；空＝可定稿。先以 `<out>/rc-subset/` 填
/// `build_cohorts.rc_subset_passed`，再合併 WP1 `finalize_blockers`、(p) 與報表外事實（整合測試需從 crate
/// 外呼叫）。
pub fn lock_blockers(
    out_dir: &Path,
    freeze: &MeasurementFreezeRecord,
    report: &mut CohortReportView,
    now: u64,
    connection: &Connection,
    host_egress: Option<&Path>,
) -> Vec<String> {
    lock_blockers_and_disclosures(out_dir, freeze, report, now, connection, host_egress).0
}

/// 與 [`lock_blockers`] 相同，另回傳 (t) 的外連揭露行（M5 出關整合修正包 P8a，owner R84）：job 與容器層的
/// 模型外連（不含 docker API 等 host 保護目標的 `Violation`）只記錄、揭露，不擋定稿；定稿成功時寫進報表文字。
pub fn lock_blockers_and_disclosures(
    out_dir: &Path,
    freeze: &MeasurementFreezeRecord,
    report: &mut CohortReportView,
    now: u64,
    connection: &Connection,
    host_egress: Option<&Path>,
) -> (Vec<String>, Vec<String>) {
    fill_rc_subset(out_dir, report);
    let mut blockers = finalize_blockers(report, freeze, now);
    blockers.extend(withdrawal_blocker(report));
    blockers.extend(external_blockers(out_dir, freeze, report));
    let certified_ms = certified_windows_ms(&report.parallel_windows);
    let mut disclosures = Vec::new();
    // All WP8 facts used for (q)(t) share one read-only snapshot.
    match connection.unchecked_transaction() {
        Ok(tx) => match trial_evidence_blockers(
            out_dir,
            freeze,
            now,
            &tx,
            host_egress,
            &certified_ms,
            &mut disclosures,
        ) {
            Ok(lines) => blockers.extend(lines),
            Err(_) => {
                disclosures.clear();
                blockers.extend(evidence_unavailable());
            }
        },
        Err(_) => blockers.extend(evidence_unavailable()),
    }
    blockers.sort_by_key(|blocker| letter(blocker));
    (blockers, disclosures)
}

/// F-BYP7：`--out` 所在 checkout 的 HEAD 是 trial 或 inject 分支 → 整個定稿直接拒絕；在組報表與寫讀回請求
/// 之前呼叫。
pub(crate) fn refuse_protected_checkout(
    out_dir: &Path,
    freeze: &MeasurementFreezeRecord,
) -> Result<(), CliError> {
    match checkout_head(out_dir) {
        Some(head) if head == freeze.trial_branch || head == freeze.inject_branch => {
            Err(refused(&[format!(
                "(n) out_checkout_head={head}：trial／inject 分支的 checkout 不得定稿"
            )]))
        }
        _ => Ok(()),
    }
}

/// 定稿拒絕（退出 3）：首行 `REFUSED`，其後每個 blocker 一行。
pub(crate) fn refused(blockers: &[String]) -> CliError {
    let mut text = String::from("REFUSED");
    for blocker in blockers {
        text.push('\n');
        text.push_str(blocker);
    }
    // CliError 只帶 &'static str；CLI 印出後隨即結束，這份一次性訊息不會累積。
    CliError::Rejected(text.leak())
}

/// (e)(l)(n)(s)(u)：報表以外的事實。
pub(crate) fn external_blockers(
    out_dir: &Path,
    freeze: &MeasurementFreezeRecord,
    report: &CohortReportView,
) -> Vec<String> {
    let mut blockers = Vec::new();
    // 庫內 digest 不可變：repo 檔重算的 digest 與其 digest 欄都必須等於庫內。
    let frozen =
        read_json::<MeasurementFreezeRecord>(&out_dir.join("freeze.json")).is_some_and(|record| {
            freeze_digest(&record) == freeze.freeze_digest
                && record.freeze_digest == freeze.freeze_digest
        });
    if !frozen {
        blockers.push("(e) FreezeDrift".to_owned());
    }
    if !read_json::<PriceTableRecord>(&out_dir.join("price-table.json"))
        .is_some_and(|table| Digest::of(&table) == freeze.price_table_digest)
    {
        blockers.push("(l) price_table_digest".to_owned());
    }
    if !read_json::<Vec<RegisteredIssueRecord>>(&out_dir.join("issues.json"))
        .is_some_and(|issues| Digest::of(&issues) == freeze.issue_registry_digest)
    {
        blockers.push("(l) issue_registry_digest".to_owned());
    }
    let head = checkout_head(out_dir);
    if head.as_deref() != Some(freeze.evidence_branch.as_str()) {
        blockers.push(format!(
            "(n) out_checkout_head={} != {}",
            head.as_deref().unwrap_or("unreadable"),
            freeze.evidence_branch
        ));
    }
    // report.witness 只含未沖銷者（UnattestedMutation 已扣沖銷殘差）；(d) 另計全部非 Consistent。
    let mut kinds: Vec<&str> = report
        .witness
        .iter()
        .filter_map(|verdict| match verdict {
            WitnessVerdict::UnattestedMutation { .. } => Some("UnattestedMutation"),
            WitnessVerdict::TriggerSetDrift { .. } => Some("TriggerSetDrift"),
            WitnessVerdict::WorktreeChanged { .. } => Some("WorktreeChanged"),
            WitnessVerdict::OpsReceiptMismatch { .. } => Some("OpsReceiptMismatch"),
            WitnessVerdict::Consistent | WitnessVerdict::Mismatch { .. } => None,
        })
        .collect();
    kinds.sort_unstable();
    kinds.dedup();
    blockers.extend(kinds.into_iter().map(|kind| format!("(s) {kind}")));
    let raw_dir = out_dir.join("control-group").join("raw");
    if report.control.is_empty() && freeze.min_cohort_items > 0 {
        blockers.push("(u) control samples missing".to_owned());
    }
    for sample in &report.control {
        if let Err(error) = verify_control_raw(sample, &raw_dir) {
            blockers.push(format!(
                "(u) control {}#{}: {}",
                sample.pair.repo,
                sample.pair.issue,
                error.trim_start_matches("(u) ")
            ));
        }
    }
    blockers
}

/// (r)：每個 build 讀 `<out>/rc-subset/<build>.json`；讀不到、無法解析或 `build` 欄不符＝None（未跑）。
pub(crate) fn fill_rc_subset(out_dir: &Path, report: &mut CohortReportView) {
    let directory = out_dir.join("rc-subset");
    for cohort in &mut report.build_cohorts {
        let build = cohort.build.0.to_string();
        cohort.rc_subset_passed =
            read_json::<RcSubsetResult>(&directory.join(format!("{build}.json")))
                .filter(|result| result.build == build)
                .map(|result| result.passed);
    }
}

/// `--out` 所在 git checkout 的目前分支（`git rev-parse --abbrev-ref HEAD`；detached 時為 `HEAD`）；git 失敗、
/// 不在 checkout 內 → None。
fn checkout_head(out_dir: &Path) -> Option<String> {
    let git = GitCli::open(out_dir).ok()?;
    let output = git
        .run_with_timeout(["rev-parse", "--abbrev-ref", "HEAD"], GIT_TIMEOUT)
        .ok()?;
    let head = String::from_utf8(output.stdout).ok()?;
    let head = head.trim();
    (!head.is_empty()).then(|| head.to_owned())
}

/// 只讀一般檔（不跟隨 symlink）並依型別嚴格解析；任何失敗 → None。
fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// `(x) …` 的 §7.2 字母；不帶字母者排最後。
fn letter(blocker: &str) -> char {
    blocker
        .strip_prefix('(')
        .and_then(|rest| rest.chars().next())
        .unwrap_or(char::MAX)
}

// WP6-21: local evidence schemas; existing domain records remain the authority.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UidRecheck {
    pub(super) freeze: Digest,
    pub(super) routes: Vec<RouteIsolationEvidence>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RouteIsolationEvidence {
    pub(super) agent_model: AgentModel,
    pub(super) job: JobRef,
    pub(super) window_ms: [u64; 2],
    pub(super) before: IsolationProbeRecord,
    pub(super) after: IsolationProbeRecord,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EgressSummary {
    pub(super) freeze: Digest,
    pub(super) window_ms: [u64; 2],
    pub(super) host_events_digest: Digest,
    pub(super) jobs: Vec<JobEgressEvidence>,
    pub(super) container: Vec<EgressVerdict>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JobEgressEvidence {
    pub(super) agent_model: AgentModel,
    pub(super) job: JobRef,
    pub(super) window_ms: [u64; 2],
    pub(super) verdict: EgressVerdict,
}

pub(crate) struct TrialJob {
    pub(crate) job: JobRef,
    pub(super) agent_model: AgentModel,
    pub(super) window_ms: Option<[u64; 2]>,
}

fn evidence_unavailable() -> Vec<String> {
    vec![
        "(q) trial harness evidence unavailable".into(),
        "(t) egress evidence unavailable".into(),
    ]
}

/// (t) 的試跑外連時窗 `[installed, end]`（毫秒）：end 取試跑 job 視窗終點與凍結 repo 最後結案的較大者，
/// 至少為 installed。finalize、evidence-draft 與正式入口 `trial egress-verdict` 共用（實作期修訂 F9）。
pub(crate) fn trial_egress_window(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    installed: u64,
    jobs: &[TrialJob],
) -> Result<[u64; 2], StoreError> {
    let last_closure: Option<u64> = connection.query_row(
        "SELECT MAX(c.closure_unix) FROM claims c JOIN claim_clock cc USING(claim_id)
         WHERE c.repo = ?1 AND cc.submitted_unix >= ?2",
        rusqlite::params![freeze.target_repo, installed],
        |row| row.get(0),
    )?;
    let end = jobs
        .iter()
        .filter_map(|job| job.window_ms.map(|window| window[1]))
        .max()
        .unwrap_or(installed.saturating_mul(1000))
        .max(last_closure.unwrap_or(installed).saturating_mul(1000));
    Ok([installed.saturating_mul(1000), end])
}

/// The scope includes cohort, lanes and children, with historical attempts retained.
pub(crate) fn trial_jobs(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    installed: u64,
    now: u64,
) -> Result<Vec<TrialJob>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT j.job_id, j.attempt, j.agent_harness, j.agent_model, j.launched_unix, r.terminal_unix
         FROM jobs j JOIN claims c USING(claim_id) JOIN claim_clock cc USING(claim_id)
         LEFT JOIN job_result_clock r USING(job_id, attempt)
         WHERE c.repo = ?1 AND cc.submitted_unix >= ?2 AND j.launched_unix IS NOT NULL
         ORDER BY j.job_id, j.attempt")?;
    let rows = statement.query_map(rusqlite::params![freeze.target_repo, installed], |row| {
        let start: u64 = row.get(4)?;
        let end: Option<u64> = row.get(5)?;
        let window_ms = end
            .filter(|end| start >= installed && *end >= start && *end <= now)
            .and_then(|end| Some([start.checked_mul(1000)?, end.checked_mul(1000)?]));
        Ok(TrialJob {
            job: JobRef {
                job: row.get::<_, String>(0)?.into(),
                attempt: row.get(1)?,
            },
            agent_model: AgentModel {
                harness: row.get(2)?,
                model: row.get(3)?,
            },
            window_ms,
        })
    })?;
    rows.map(|row| row.map_err(StoreError::from)).collect()
}

/// (q)(t) 的試跑證據。`disclosures` 收 R84 的外連揭露行（只記錄、揭露，不擋定稿）。
fn trial_evidence_blockers(
    out: &Path,
    freeze: &MeasurementFreezeRecord,
    now: u64,
    connection: &Connection,
    host_dir: Option<&Path>,
    certified_ms: &[[u64; 2]],
    disclosures: &mut Vec<String>,
) -> Result<Vec<String>, StoreError> {
    let Some((active, installed)) = facts::load_active_measurement_freeze(connection)? else {
        return Ok(evidence_unavailable());
    };
    if active.freeze_digest != freeze.freeze_digest {
        return Ok(evidence_unavailable());
    }
    let jobs = trial_jobs(connection, freeze, installed, now)?;
    let probes = facts::load_isolation_probes(connection)?;
    let resolutions = facts::load_egress_resolutions(connection, None)?;
    let proxy_events = facts::load_judgment_proxy_events(connection)?;
    let history = facts::load_egress_verdicts(connection, None)?;
    let mut blockers = Vec::new();
    let required = required_routes(freeze, &jobs);
    let uid = read_json::<UidRecheck>(&out.join("uid-recheck.json"));
    let isolation_ok = uid.as_ref().is_some_and(|uid| {
        uid.freeze == freeze.freeze_digest
            && !uid.routes.is_empty()
            && uid.routes.iter().all(|route| {
                let matching = jobs.iter().any(|job| {
                    job.job == route.job
                        && job.agent_model == route.agent_model
                        && job.window_ms == Some(route.window_ms)
                });
                matching
                    && probes.contains(&route.before)
                    && probes.contains(&route.after)
                    && route.before.job == route.job
                    && route.after.job == route.job
                    && route.before.checkpoint == JobCheckpointKind::BeforeAgent
                    && route.after.checkpoint == JobCheckpointKind::AgentExited
                    && route.before.uid == route.after.uid
                    && route.before.uid != 0
                    && route.before.attempts > 0
                    && route.before.denied == route.before.attempts
                    && route.after.denied == route.after.attempts
                    && isolation_verdict(Some(&route.before), Some(&route.after), &route.job)
                        == IsolationVerdict::Clean
            })
            && concurrent_routes(&uid.routes, &required, certified_ms)
    });
    if !isolation_ok {
        blockers.push("(q) F-ISO8 missing or inconsistent trial harness evidence".into());
    }
    // Files are only summaries. Recompute all verdicts using WP8's parser and facts, then compare.
    let events = host_dir
        .filter(|dir| regular_event_directory(dir))
        .and_then(|dir| trial_sampler::load_host_events(dir).ok());
    let summary = read_json::<EgressSummary>(&out.join("egress/summary.json"));
    let (Some(events), Some(summary)) = (events, summary) else {
        blockers.push("(q) F-EGR9 missing trial harness evidence".into());
        blockers.push("(t) host egress or summary missing or invalid".into());
        return Ok(blockers);
    };
    let window = trial_egress_window(connection, freeze, installed, &jobs)?;
    let end = window[1];
    let shape_ok = summary.freeze == freeze.freeze_digest
        && summary.window_ms == window
        && end <= now.saturating_mul(1000)
        && end > window[0]
        && summary.host_events_digest == Digest::of(&events)
        && summary.jobs.len() == jobs.len()
        && jobs
            .iter()
            .all(|job| summary.jobs.iter().filter(|row| row.job == job.job).count() == 1);
    if !shape_ok {
        blockers.push("(q) F-EGR9 summary does not match trial facts or host events".into());
        blockers.push("(t) egress summary does not match trial facts or host events".into());
    }
    let provider_hosts = trial_sampler::egress_provider_hosts();
    let daemon_hosts = trial_sampler::egress_daemon_hosts();
    // R84（M5 出關整合修正包 P8a）：(q) 的 F-EGR9 不再要求「無第三方外連」，改要求每條必要路由至少一個 job
    // 有完整、與摘要相符且不擋定稿的外連證據；模型外連只揭露。
    let mut evidenced_routes = BTreeSet::new();
    let mut windows = Vec::new();
    for job in &jobs {
        let result = if let Some([start, end]) = job.window_ms {
            windows.push((job.job.clone(), start, end));
            let resolution = resolutions.iter().find(|r| {
                r.job == job.job
                    && (serde_json::to_value(r.harness)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .as_deref()
                        == Some(&job.agent_model.harness)
                        || job.agent_model.harness == "local")
            });
            match resolution {
                Some(r)
                    if job.agent_model.harness == "local"
                        && r.hosts.is_empty()
                        && r.ips.is_empty() =>
                {
                    trial_sampler::gate_egress_verdict(connection, &job.job, (start, end), &events)?
                }
                Some(r) if job.agent_model.harness != "local" => trial_sampler::job_egress_verdict(
                    connection,
                    &job.job,
                    (start, end),
                    &events,
                    &r.hosts,
                    &r.ips,
                    &proxy_events,
                    &provider_hosts,
                )?,
                _ => EgressVerdict::NoHostEvidence,
            }
        } else {
            EgressVerdict::NoHostEvidence
        };
        let subject = format!("job {}@{}", job.job.job, job.job.attempt);
        let job_history: Vec<&EgressVerdictRecord> = history
            .iter()
            .filter(|r| r.job.as_ref() == Some(&job.job))
            .collect();
        let verdicts = || std::iter::once(&result).chain(job_history.iter().map(|r| &r.verdict));
        disclosures.extend(disclosed_lines(&subject, verdicts()));
        let protected = host_protection_targets(verdicts());
        let valid = shape_ok
            && !egress_blocks(&result)
            && !history_blocks(&job_history)
            && summary.jobs.iter().any(|row| {
                row.job == job.job
                    && row.agent_model == job.agent_model
                    && Some(row.window_ms) == job.window_ms
                    && row.verdict == result
            });
        if valid {
            evidenced_routes.insert(route_key(&job.agent_model));
        } else if !protected.is_empty() {
            blockers.push(format!(
                "(t) job {}@{} host 保護違規（docker API）：{}",
                job.job.job,
                job.job.attempt,
                protected.join(", ")
            ));
        } else {
            // 訊息沿用 R84 之前的字面（T0 blocker 證據腳本逐字比對）；證據缺漏、摘要不符等都走這裡。
            blockers.push(format!(
                "(t) job {}@{} egress evidence is not Clean or does not match",
                job.job.job, job.job.attempt
            ));
        }
    }
    if !required.is_subset(&evidenced_routes) {
        blockers.push("(q) F-EGR9 missing Clean trial harness evidence".into());
    }
    let mut container = trial_sampler::container_egress_verdict(
        connection,
        (window[0], window[1]),
        &events,
        &proxy_events,
        &provider_hosts,
        &daemon_hosts,
        23013,
        &windows,
    )?;
    if container.is_empty() {
        container.push(EgressVerdict::Clean);
    }
    let container_history: Vec<&EgressVerdictRecord> = history
        .iter()
        .filter(|r| r.job.is_none() && r.recorded_unix >= installed && r.recorded_unix <= now)
        .collect();
    let container_verdicts =
        || container.iter().chain(container_history.iter().map(|r| &r.verdict));
    disclosures.extend(disclosed_lines("容器層", container_verdicts()));
    let protected = host_protection_targets(container_verdicts());
    if !shape_ok
        || summary.container != container
        || container.iter().any(egress_blocks)
        || history_blocks(&container_history)
    {
        if protected.is_empty() {
            blockers.push(
                "(t) F-EGR13 container egress evidence is not Clean or does not match".into(),
            );
        } else {
            blockers.push(format!(
                "(t) F-EGR13 容器層 host 保護違規（docker API）：{}",
                protected.join(", ")
            ));
        }
    }
    Ok(blockers)
}

/// 報表內認證過的並行視窗（與 (j) 同一份 `report.parallel_windows`），以毫秒表示；(q) 的重疊必須落在其中。
pub(super) fn certified_windows_ms(windows: &[ParallelWindowView]) -> Vec<[u64; 2]> {
    windows
        .iter()
        .filter(|window| window.certified)
        .map(|window| {
            [
                window.start_unix.saturating_mul(1000),
                window.end_unix.saturating_mul(1000),
            ]
        })
        .collect()
}

/// finalize (q) 與 evidence-draft 共用的必要路由集合。
pub(super) fn required_routes(
    freeze: &MeasurementFreezeRecord,
    jobs: &[TrialJob],
) -> BTreeSet<(String, String)> {
    let mut required = BTreeSet::from([
        ("pi".to_owned(), "gemini-4-argon".to_owned()),
        ("claude".to_owned(), "claude-haiku-5-5".to_owned()),
    ]);
    if matches!(
        freeze.route_version,
        RouteVersionKind::Full | RouteVersionKind::FullWithCodex
    ) {
        required.insert(("copilot".into(), "mai-code-1.1-flash".into()));
    }
    // m5-owner-69／I-CX3：FullWithCodex 的 builder 含 codex:gpt-6-luna，必須有其組合證據。
    if freeze.route_version == RouteVersionKind::FullWithCodex {
        required.insert(("codex".into(), "gpt-6-luna".into()));
    }
    // owner 10-27: reviewer-only Sonnet also requires acceptance when dispatched.
    for job in jobs {
        if !matches!(job.agent_model.harness.as_str(), "codex" | "local") {
            required.insert(route_key(&job.agent_model));
        }
    }
    required
}

pub(super) fn route_key(model: &AgentModel) -> (String, String) {
    (model.harness.clone(), model.model.clone())
}

/// 兩個 job 的視窗以正長度重疊，且整段重疊都落在某個認證過的並行視窗內（毫秒）。
pub(super) fn overlap_in_certified_window(
    left: &RouteIsolationEvidence,
    right: &RouteIsolationEvidence,
    certified_ms: &[[u64; 2]],
) -> bool {
    let start = left.window_ms[0].max(right.window_ms[0]);
    let end = left.window_ms[1].min(right.window_ms[1]);
    start < end
        && certified_ms
            .iter()
            .any(|window| window[0] <= start && end <= window[1])
}

/// 兩個 job 是不同的 job、不同 UID，且在認證並行視窗內時間重疊（F-ISO8，m5-owner R63）。
pub(super) fn isolated_overlap(
    left: &RouteIsolationEvidence,
    right: &RouteIsolationEvidence,
    certified_ms: &[[u64; 2]],
) -> bool {
    left.job != right.job
        && left.before.uid != right.before.uid
        && overlap_in_certified_window(left, right, certified_ms)
}

/// F-ISO8（R63 放寬）：每一條必要路由，至少有一個 job 在某個認證過的並行視窗內，
/// 與另一個不同 UID 的 job 時間重疊即算數；不再要求全部路由在同一瞬間同時 active。
/// `certified_ms` 為認證過的並行視窗（毫秒）；沒有認證視窗時任何路由都不成立。
pub(super) fn concurrent_routes(
    routes: &[RouteIsolationEvidence],
    required: &BTreeSet<(String, String)>,
    certified_ms: &[[u64; 2]],
) -> bool {
    required.iter().all(|key| {
        routes.iter().any(|route| {
            route_key(&route.agent_model) == *key
                && routes
                    .iter()
                    .any(|other| isolated_overlap(route, other, certified_ms))
        })
    })
}

/// R84（M5 出關整合修正包 P8a）：判定是否擋定稿鎖 (t)。`Clean` 與只需揭露的 `Violation`（不含 docker API
/// 目標）不擋；host 保護違規、`JudgmentProxyBypass` 與證據缺漏（`NoHostEvidence`／`NoSamples`）照舊擋。
pub(crate) fn egress_blocks(verdict: &EgressVerdict) -> bool {
    *verdict != EgressVerdict::Clean && !disclosed_egress(verdict)
}

/// R84：一組歷史判定（同一 job 的全部 session，或容器層）是否擋定稿。歷史仍具黏著性，後來的 `Clean`
/// 不得洗除：host 保護違規與 `JudgmentProxyBypass` 一律擋；`egress_suspect` 為真、這組歷史卻沒有任何可揭露的
/// `Violation` 能解釋它，無法分類，fail-closed。可揭露的歷史 `Violation` 只揭露。
pub(crate) fn history_blocks(records: &[&EgressVerdictRecord]) -> bool {
    let explained = records
        .iter()
        .any(|record| disclosed_egress(&record.verdict));
    records.iter().any(|record| {
        host_protection_violation(&record.verdict)
            || matches!(record.verdict, EgressVerdict::JudgmentProxyBypass { .. })
            || (record.egress_suspect && !explained)
    })
}

/// R84：一個非 `Clean` 外連判定的說明行（`主體：內容`）；`Clean` → None。定稿揭露、evidence-draft 與正式入口
/// `trial egress-verdict` 共用，揭露與阻擋分開標示。
pub(crate) fn egress_finding_line(subject: &str, verdict: &EgressVerdict) -> Option<String> {
    fn list(values: &[String]) -> String {
        if values.is_empty() {
            "-".to_owned()
        } else {
            values.join(",")
        }
    }
    Some(match verdict {
        EgressVerdict::Clean => return None,
        EgressVerdict::Violation {
            remote_addrs,
            hosts,
            ..
        } if host_protection_violation(verdict) => format!(
            "{subject}：host 保護違規（docker API）remote_addrs={} hosts={}",
            list(remote_addrs),
            list(hosts)
        ),
        EgressVerdict::Violation {
            remote_addrs,
            hosts,
            ..
        } => format!(
            "{subject}：外連 remote_addrs={} hosts={}",
            list(remote_addrs),
            list(hosts)
        ),
        EgressVerdict::NoSamples => format!("{subject}：缺取樣器樣本（NoSamples）"),
        EgressVerdict::NoHostEvidence => format!("{subject}：缺 host 外連紀錄（NoHostEvidence）"),
        EgressVerdict::JudgmentProxyBypass { local_addrs, hosts } => format!(
            "{subject}：JEV 代理繞過（JudgmentProxyBypass）local_addrs={} hosts={}",
            list(local_addrs),
            list(hosts)
        ),
    })
}

/// R84：可揭露判定（不含 host 保護目標的 `Violation`）的說明行，同一主體內去重、保留出現順序。
fn disclosed_lines<'a>(
    subject: &str,
    verdicts: impl Iterator<Item = &'a EgressVerdict>,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in verdicts
        .filter(|verdict| disclosed_egress(verdict))
        .filter_map(|verdict| egress_finding_line(subject, verdict))
    {
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    lines
}

/// R84：判定中屬 docker API（host 保護）目標的遠端位址，去重、保留出現順序。
fn host_protection_targets<'a>(verdicts: impl Iterator<Item = &'a EgressVerdict>) -> Vec<String> {
    let mut targets: Vec<String> = Vec::new();
    for verdict in verdicts {
        if let EgressVerdict::Violation { remote_addrs, .. } = verdict {
            for addr in remote_addrs.iter().filter(|addr| docker_api_target(addr)) {
                if !targets.contains(addr) {
                    targets.push(addr.clone());
                }
            }
        }
    }
    targets
}

/// R84：定稿報表的外連揭露段。模型外連只記錄、揭露；docker API 等 host 保護違規由定稿鎖 (t) 阻擋，
/// 不會出現在成功的定稿裡。
pub(crate) fn render_egress_disclosure_text(lines: &[String]) -> String {
    let mut text = String::from(
        "外連揭露（owner R84：模型外連只記錄、揭露，不擋定稿；host 保護違規仍由定稿鎖 (t) 阻擋）：",
    );
    if lines.is_empty() {
        text.push_str("無");
    }
    for line in lines {
        text.push_str("\n- ");
        text.push_str(line);
    }
    text
}

pub(super) fn regular_event_directory(dir: &Path) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir())
        && fs::read_dir(dir).is_ok_and(|mut entries| {
            entries.all(|entry| {
                entry.is_ok_and(|entry| {
                    entry.path().extension().map_or(true, |ext| ext != "jsonl")
                        || entry.file_type().is_ok_and(|kind| kind.is_file())
                })
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(harness: &str, job: &str, uid: u32, window_s: [u64; 2]) -> RouteIsolationEvidence {
        let job = JobRef {
            job: job.into(),
            attempt: 1,
        };
        let probe = |checkpoint| IsolationProbeRecord {
            job: job.clone(),
            checkpoint,
            uid,
            attempts: 4,
            denied: 4,
            leaked: Vec::new(),
            residue_found: 0,
        };
        RouteIsolationEvidence {
            agent_model: AgentModel {
                harness: harness.into(),
                model: format!("{harness}-model"),
            },
            job: job.clone(),
            window_ms: [window_s[0] * 1000, window_s[1] * 1000],
            before: probe(JobCheckpointKind::BeforeAgent),
            after: probe(JobCheckpointKind::AgentExited),
        }
    }

    fn required() -> BTreeSet<(String, String)> {
        ["a", "b", "c", "d"]
            .into_iter()
            .map(|harness| (harness.to_owned(), format!("{harness}-model")))
            .collect()
    }

    /// 四條路由只在相鄰兩條之間重疊，沒有任何瞬間四條同時 active。
    fn chained_routes() -> Vec<RouteIsolationEvidence> {
        vec![
            route("a", "j-a", 1, [0, 100]),
            route("b", "j-b", 2, [50, 150]),
            route("c", "j-c", 3, [140, 250]),
            route("d", "j-d", 4, [240, 300]),
        ]
    }

    /// F-ISO8（R63）：四條路由分散重疊、重疊都在認證視窗內 → 通過。
    #[test]
    fn m5_exit_c02_scattered_overlaps_within_certified_window_pass() {
        assert!(concurrent_routes(
            &chained_routes(),
            &required(),
            &[[0, 300_000]]
        ));
        // 兩個認證視窗合起來涵蓋所有重疊也算（每個重疊各自落在某個視窗內）。
        assert!(concurrent_routes(
            &chained_routes(),
            &required(),
            &[[0, 160_000], [200_000, 300_000]]
        ));
    }

    /// 有一條路由從未和不同 UID 的 job 重疊 → 擋下（含：只和相同 UID 重疊）。
    #[test]
    fn m5_exit_c02_route_without_distinct_uid_overlap_is_blocked() {
        let mut routes = chained_routes();
        routes[3] = route("d", "j-d", 4, [260, 300]);
        assert!(!concurrent_routes(&routes, &required(), &[[0, 300_000]]));
        let mut same_uid = chained_routes();
        same_uid[3] = route("d", "j-d", 3, [240, 300]);
        assert!(!concurrent_routes(&same_uid, &required(), &[[0, 300_000]]));
        // 缺某路由的 job 本身也擋下。
        let missing: Vec<_> = chained_routes().into_iter().take(3).collect();
        assert!(!concurrent_routes(&missing, &required(), &[[0, 300_000]]));
    }

    /// 重疊發生在認證視窗外（或根本沒有認證視窗）→ 擋下。
    #[test]
    fn m5_exit_c02_overlap_outside_certified_window_is_blocked() {
        assert!(!concurrent_routes(
            &chained_routes(),
            &required(),
            &[[0, 120_000]]
        ));
        // 重疊只部分落在視窗內仍不算（整段重疊須在視窗內）。
        assert!(!concurrent_routes(
            &chained_routes(),
            &required(),
            &[[0, 245_000]]
        ));
        assert!(!concurrent_routes(&chained_routes(), &required(), &[]));
    }
}
