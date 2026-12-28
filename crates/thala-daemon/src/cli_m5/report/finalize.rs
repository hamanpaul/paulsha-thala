//! §7.2 定稿鎖的報表外事實（F-RPT6 主體、F-FRZ5、F-ISS3、F-RPT14、F-BYP7）。WP1 `finalize_blockers` 判報表內
//! 可判的各項；本模組補 `--out` 目錄內的凍結檔 (e)、價格表與 issues 登記 (l)、所在 checkout 的 HEAD (n)、
//! F-RC1 子集結果 (r)、witness 清單的稽核類 (s) 與對照臂原始檔 (u)，以及真並行隔離／外連 evidence (q)(t)。只讀，不寫。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::ids::ClaimId;
use thala_domain::intervention::{JobCheckpointKind, WitnessVerdict};
use thala_domain::job::JobRef;
use thala_domain::measurement::{
    finalize_blockers, freeze_digest, CohortReportView, MeasurementFreezeRecord,
    MeasurementInputRecord, ParallelWindowView, PriceTableRecord, RegisteredIssueRecord,
};
use thala_domain::trial::{
    disclosed_egress, docker_api_target, egress_history_blocks, egress_verdict_blocks,
    host_protection_violation, isolation_verdict, EgressVerdict, EgressVerdictRecord,
    IsolationProbeRecord, IsolationVerdict,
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
    let services = crate::config::container_default_service_uids();
    let attribution = EgressServiceRecord {
        service_uids: &services,
        judgment_uid: crate::config::CONTAINER_JUDGMENT_UID.0,
    };
    lock_blockers_and_disclosures(
        out_dir,
        freeze,
        report,
        now,
        connection,
        host_egress,
        &attribution,
    )
    .0
}

/// 外連歸因設定：服務帳號 UID 集合與判斷服務 UID（正式路徑取自 `DaemonConfig`，與 egress 摘要同源）。
pub struct EgressServiceRecord<'a> {
    pub service_uids: &'a std::collections::BTreeSet<u32>,
    pub judgment_uid: u32,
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
    attribution: &EgressServiceRecord<'_>,
) -> (Vec<String>, Vec<String>) {
    fill_rc_subset(out_dir, report);
    let mut blockers = finalize_blockers(report, freeze, now);
    blockers.extend(withdrawal_blocker(report));
    blockers.extend(external_blockers(out_dir, freeze, report));
    let mut disclosures = Vec::new();
    // All WP8 facts used for (q)(t) share one read-only snapshot.
    match connection.unchecked_transaction() {
        Ok(tx) => match trial_evidence_blockers(
            out_dir,
            freeze,
            now,
            &tx,
            host_egress,
            &report.parallel_windows,
            &mut disclosures,
            attribution,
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
        let private_dir = std::path::PathBuf::from(format!("{}.private-raw", out_dir.display()));
        let source = if sample.review.is_some() {
            &private_dir
        } else {
            &raw_dir
        };
        if let Err(error) = verify_control_raw(sample, source) {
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
    /// job 所屬 claim 的根 claim（並行視窗以根 claim 計；P8b 的 (q) 重疊判定用）。
    pub(super) root_claim: ClaimId,
}

impl TrialJob {
    pub(super) fn egress_window(&self) -> Option<(&JobRef, (u64, u64))> {
        self.window_ms.map(|[start, end]| (&self.job, (start, end)))
    }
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
        "SELECT j.job_id, j.attempt, j.agent_harness, j.agent_model, j.launched_unix, r.terminal_unix,
                c.root_claim_id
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
            root_claim: ClaimId::from(row.get::<_, String>(6)?),
        })
    })?;
    rows.map(|row| row.map_err(StoreError::from)).collect()
}

/// 草稿和定稿只需範圍內的揭露、阻擋和可疑標記。仍依原序解碼每一列，包括範圍外的紀錄。
pub(super) fn report_history(
    connection: &Connection,
    jobs: &[TrialJob],
    installed: u64,
    now: u64,
) -> Result<Vec<EgressVerdictRecord>, StoreError> {
    #[derive(Clone, Default)]
    struct Seen {
        suspect: bool,
        bypass: bool,
        violation: Option<usize>,
    }
    let mut records: Vec<EgressVerdictRecord> = Vec::new();
    // trial_jobs 依 job_id、attempt 排序。最後一格留給容器，只有容器需要過濾時間。
    let mut seen = vec![Seen::default(); jobs.len() + 1];
    facts::visit_egress_verdicts(connection, None, |row| {
        if !row.egress_suspect
            && matches!(
                row.verdict,
                EgressVerdict::Clean | EgressVerdict::NoSamples | EgressVerdict::NoHostEvidence
            )
        {
            return;
        }
        let index = match &row.job {
            Some(job) => match jobs.binary_search_by(|j| j.job.cmp(job)) {
                Ok(i) => i,
                Err(_) => return,
            },
            None if (installed..=now).contains(&row.recorded_unix) => jobs.len(),
            None => return,
        };
        let prior = &mut seen[index];
        // 歷史訊息只列是否有代理繞過或無法解釋的 suspect。只有 Violation 會列出位址和主機。
        match &row.verdict {
            EgressVerdict::Violation { .. } => {
                if prior.violation.is_some_and(|last| {
                    records[last].egress_suspect == row.egress_suspect
                        && records[last].verdict == row.verdict
                }) {
                    return;
                }
                prior.violation = Some(records.len());
            }
            EgressVerdict::JudgmentProxyBypass { .. } => {
                if prior.bypass {
                    return;
                }
                prior.bypass = true;
            }
            EgressVerdict::Clean | EgressVerdict::NoSamples | EgressVerdict::NoHostEvidence => {
                if prior.suspect {
                    return;
                }
                prior.suspect = true;
            }
        }
        records.push(row);
    })?;
    Ok(records)
}

/// (q)(t) 的試跑證據。`disclosures` 收 R84 的外連揭露行（只記錄、揭露，不擋定稿）。
#[allow(clippy::too_many_arguments)]
fn trial_evidence_blockers(
    out: &Path,
    freeze: &MeasurementFreezeRecord,
    now: u64,
    connection: &Connection,
    host_dir: Option<&Path>,
    parallel_windows: &[ParallelWindowView],
    disclosures: &mut Vec<String>,
    attribution: &EgressServiceRecord<'_>,
) -> Result<Vec<String>, StoreError> {
    let Some((active, installed)) = facts::load_active_measurement_freeze(connection)? else {
        return Ok(evidence_unavailable());
    };
    if active.freeze_digest != freeze.freeze_digest {
        return Ok(evidence_unavailable());
    }
    let jobs = trial_jobs(connection, freeze, installed, now)?;
    let certified = CertifiedWindows::for_freeze(parallel_windows, freeze, &jobs);
    let probes = facts::load_isolation_probes(connection)?;
    let resolutions = facts::load_egress_resolutions(connection, None)?;
    let proxy_evidence = facts::load_judgment_proxy_evidence(connection)?;
    let history = report_history(connection, &jobs, installed, now)?;
    let history = trial_sampler::EgressHistory::new(&history);
    let mut blockers = Vec::new();
    let input = match thala_domain::measurement::measurement_input(&active) {
        Ok(input) => input,
        Err(error) => return Ok(vec![format!("(q) {error}")]),
    };
    if jobs.iter().any(|j| {
        j.agent_model.harness != "local" && !input.required_routes.contains(&j.agent_model)
    }) {
        blockers.push("(q) 正式 job 超出凍結名單".into());
    }
    let required = required_routes(input, &jobs);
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
            && concurrent_routes(&uid.routes, &required, &certified)
    });
    if !isolation_ok {
        blockers.push("(q) F-ISO8 missing or inconsistent trial harness evidence".into());
    }
    // Files are only summaries. Recompute all verdicts using WP8's parser and facts, then compare.
    let window = trial_egress_window(connection, freeze, installed, &jobs)?;
    let events = host_dir
        .filter(|dir| regular_event_directory(dir))
        .and_then(|dir| trial_sampler::load_host_events_chained(dir, window, connection).ok());
    let summary = read_json::<EgressSummary>(&out.join("egress/summary.json"));
    let (Some(events), Some(summary)) = (events, summary) else {
        blockers.push("(q) F-EGR9 missing trial harness evidence".into());
        blockers.push("(t) host egress or summary missing or invalid".into());
        return Ok(blockers);
    };
    let end = window[1];
    // 同一 job 有多筆摘要仍判為無效，不能只取最後一筆。
    let mut rows = BTreeMap::new();
    for row in &summary.jobs {
        rows.entry(&row.job)
            .and_modify(|r| *r = None)
            .or_insert(Some(row));
    }
    let matching_row = |job: &JobRef| rows.get(job).copied().flatten();
    let shape_ok = summary.freeze == freeze.freeze_digest
        && summary.window_ms == window
        && end <= now.saturating_mul(1000)
        && end > window[0]
        && summary.host_events_digest == Digest::of_slice(&events)
        && summary.jobs.len() == jobs.len()
        && jobs.iter().all(|job| matching_row(&job.job).is_some());
    if !shape_ok {
        blockers.push("(q) F-EGR9 summary does not match trial facts or host events".into());
        blockers.push("(t) egress summary does not match trial facts or host events".into());
    }
    let provider_hosts = trial_sampler::egress_provider_hosts();
    let daemon_hosts = trial_sampler::egress_daemon_hosts();
    let samples = trial_sampler::EgressSamples::load(
        connection,
        &events,
        attribution.judgment_uid,
        (window[0], window[1]),
        &proxy_evidence,
        jobs.iter().filter_map(TrialJob::egress_window),
    )?;
    let evidence = trial_sampler::EgressEvidence::new(
        &samples,
        &resolutions,
        events.into(),
        &proxy_evidence,
        &provider_hosts,
        attribution.service_uids,
    );
    // R84（M5 出關整合修正包 P8a）：(q) 的 F-EGR9 不再要求「無第三方外連」，改要求每條必要路由至少一個 job
    // 有完整、與摘要相符且不擋定稿的外連證據；模型外連只揭露。
    let mut evidenced_routes = BTreeSet::new();
    let mut windows = Vec::new();
    for job in &jobs {
        let result = if let Some([start, end]) = job.window_ms {
            windows.push((job.job.clone(), start, end));
            evidence
                .resolved_verdict(&job.job, &job.agent_model.harness, (start, end))
                .unwrap_or(EgressVerdict::NoHostEvidence)
        } else {
            EgressVerdict::NoHostEvidence
        };
        let subject = format!("job {}@{}", job.job.job, job.job.attempt);
        let job_history = history.records(Some(&job.job));
        let verdicts = || std::iter::once(&result).chain(job_history.iter().map(|r| &r.verdict));
        disclosures.extend(disclosed_lines(&subject, verdicts()));
        let protected = host_protection_targets(verdicts());
        let valid = shape_ok
            && !egress_verdict_blocks(&result)
            && !egress_history_blocks(job_history)
            && matching_row(&job.job).is_some_and(|row| {
                row.agent_model == job.agent_model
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
    let mut container = evidence.container_verdict(&daemon_hosts, &windows);
    if container.is_empty() {
        container.push(EgressVerdict::Clean);
    }
    let container_history = history.container(installed, now);
    let container_verdicts = || {
        container
            .iter()
            .chain(container_history.iter().map(|r| &r.verdict))
    };
    disclosures.extend(disclosed_lines("容器層", container_verdicts()));
    let protected = host_protection_targets(container_verdicts());
    if !shape_ok
        || summary.container != container
        || container.iter().any(egress_verdict_blocks)
        || egress_history_blocks(&container_history)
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

/// 一個可供 (q) 使用的認證並行視窗：保留 repo 與根 claim 集合（視窗識別），時段以毫秒表示。
struct CertifiedWindow {
    repo: String,
    claims: BTreeSet<ClaimId>,
    window_ms: [u64; 2],
}

/// (q) 的認證並行視窗（owner R63；M5 出關整合修正包 P8b）：只收凍結 `target_repo` 的 certified 視窗，
/// 並把視窗的 repo 與根 claim 集合保留到重疊判定——重疊的兩個 job 都必須是試跑 job、其根 claim 屬於
/// 該視窗。修正前只把 `certified` 化成純時段，其他 repo 的認證視窗可替目標 repo 背書（sol 審查 F1）。
pub(super) struct CertifiedWindows {
    target_repo: String,
    windows: Vec<CertifiedWindow>,
    job_roots: BTreeMap<JobRef, ClaimId>,
}

impl CertifiedWindows {
    // 若連單一 job 都碰不到任何認證視窗，該 job 不可能與別人形成合格的重疊。
    pub(super) fn intersects(&self, [start, end]: [u64; 2]) -> bool {
        start < end
            && self
                .windows
                .iter()
                .any(|window| window.window_ms[0] < end && start < window.window_ms[1])
    }

    /// finalize (q) 與 evidence-draft 共用的轉換入口：`windows` 為 `load_parallel_windows` 的結果
    /// （finalize 取 `report.parallel_windows`，與 (j) 同源），`jobs` 為 `trial_jobs` 的結果。
    pub(super) fn for_freeze(
        windows: &[ParallelWindowView],
        freeze: &MeasurementFreezeRecord,
        jobs: &[TrialJob],
    ) -> Self {
        Self::new(
            &freeze.target_repo,
            windows,
            jobs.iter()
                .map(|job| (job.job.clone(), job.root_claim.clone()))
                .collect(),
        )
    }

    pub(super) fn new(
        target_repo: &str,
        windows: &[ParallelWindowView],
        job_roots: BTreeMap<JobRef, ClaimId>,
    ) -> Self {
        Self {
            target_repo: target_repo.to_owned(),
            windows: windows
                .iter()
                .filter(|window| window.certified && window.repo == target_repo)
                .map(|window| CertifiedWindow {
                    repo: window.repo.clone(),
                    claims: window.claims.clone(),
                    window_ms: [
                        window.start_unix.saturating_mul(1000),
                        window.end_unix.saturating_mul(1000),
                    ],
                })
                .collect(),
            job_roots,
        }
    }

    /// evidence-draft 的提示用：不限時段（等同沒有認證視窗的約束），但仍只認目標 repo 的試跑 job。
    /// finalize 不使用。
    pub(super) fn without_time_limit(&self) -> Self {
        Self {
            target_repo: self.target_repo.clone(),
            windows: vec![CertifiedWindow {
                repo: self.target_repo.clone(),
                claims: self.job_roots.values().cloned().collect(),
                window_ms: [0, u64::MAX],
            }],
            job_roots: self.job_roots.clone(),
        }
    }

    /// 重疊 `[start, end)`（毫秒）整段落在某個目標 repo 的認證視窗內，且兩個 job 的根 claim 都屬於該視窗。
    fn covers(
        &self,
        left: &RouteIsolationEvidence,
        right: &RouteIsolationEvidence,
        [start, end]: [u64; 2],
    ) -> bool {
        let (Some(left_root), Some(right_root)) = (
            self.job_roots.get(&left.job),
            self.job_roots.get(&right.job),
        ) else {
            return false;
        };
        self.windows.iter().any(|window| {
            window.repo == self.target_repo
                && window.window_ms[0] <= start
                && end <= window.window_ms[1]
                && window.claims.contains(left_root)
                && window.claims.contains(right_root)
        })
    }
}

/// finalize (q) 與 evidence-draft 共用的必要路由集合。
pub(super) fn required_routes(
    input: &MeasurementInputRecord,
    jobs: &[TrialJob],
) -> BTreeSet<(String, String)> {
    let mut required: BTreeSet<_> = input.required_routes.iter().map(route_key).collect();
    for job in jobs {
        if job.agent_model.harness != "local" {
            required.insert(route_key(&job.agent_model));
        }
    }
    required
}

pub(super) fn route_key(model: &AgentModel) -> (String, String) {
    (model.harness.clone(), model.model.clone())
}

impl RouteIsolationEvidence {
    pub(super) fn matches_route(&self, key: &(String, String)) -> bool {
        self.agent_model.harness == key.0 && self.agent_model.model == key.1
    }
}

/// 兩個 job 的視窗以正長度重疊，且整段重疊都落在某個目標 repo 的認證並行視窗內（毫秒），兩個 job 的
/// 根 claim 都屬於該視窗（P8b）。
pub(super) fn overlap_in_certified_window(
    left: &RouteIsolationEvidence,
    right: &RouteIsolationEvidence,
    certified: &CertifiedWindows,
) -> bool {
    let start = left.window_ms[0].max(right.window_ms[0]);
    let end = left.window_ms[1].min(right.window_ms[1]);
    start < end && certified.covers(left, right, [start, end])
}

/// 兩個 job 是不同的 job、不同 UID，且在認證並行視窗內時間重疊（F-ISO8，m5-owner R63）。
pub(super) fn isolated_overlap(
    left: &RouteIsolationEvidence,
    right: &RouteIsolationEvidence,
    certified: &CertifiedWindows,
) -> bool {
    left.job != right.job
        && left.before.uid != right.before.uid
        && overlap_in_certified_window(left, right, certified)
}

/// F-ISO8（R63 放寬）：每一條必要路由，至少有一個 job 在某個認證過的並行視窗內，
/// 與另一個不同 UID 的 job 時間重疊即算數；不再要求全部路由在同一瞬間同時 active。
/// `certified` 只含凍結 target repo 的認證視窗（P8b）；沒有認證視窗時任何路由都不成立。
pub(super) fn concurrent_routes(
    routes: &[RouteIsolationEvidence],
    required: &BTreeSet<(String, String)>,
    certified: &CertifiedWindows,
) -> bool {
    required.iter().all(|key| {
        routes.iter().any(|route| {
            route.matches_route(key)
                && certified.intersects(route.window_ms)
                && routes
                    .iter()
                    .any(|other| isolated_overlap(route, other, certified))
        })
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

/// R84（P10a，sol 審查 D）：一組歷史判定的阻擋說明（不擋則 None）與揭露行，分類規則與定稿鎖 (t) 相同
/// （`egress_history_blocks`、`disclosed_egress`）；evidence-draft 據此列出歷史阻擋與揭露。
pub(super) fn history_findings(
    subject: &str,
    records: &[&EgressVerdictRecord],
) -> (Option<String>, Vec<String>) {
    let verdicts = || records.iter().map(|record| &record.verdict);
    let blocking = egress_history_blocks(records).then(|| {
        let targets = host_protection_targets(verdicts());
        let bypass = records
            .iter()
            .any(|record| matches!(record.verdict, EgressVerdict::JudgmentProxyBypass { .. }));
        let mut reasons = Vec::new();
        if !targets.is_empty() {
            reasons.push(format!("host 保護違規（docker API）{}", targets.join(",")));
        }
        if bypass {
            reasons.push("JEV 代理繞過（JudgmentProxyBypass）".to_owned());
        }
        if reasons.is_empty() {
            reasons.push("egress_suspect 無法以可揭露的 Violation 解釋".to_owned());
        }
        format!("{subject}：歷史判定含擋出關項目：{}", reasons.join("；"))
    });
    (blocking, disclosed_lines(subject, verdicts()))
}

// 所有內容只保存一份，依第一次出現的位置輸出。避免每列都掃過先前所有的行。
#[derive(Default)]
pub(in crate::cli_m5) struct DistinctLines(BTreeMap<String, usize>);

impl DistinctLines {
    pub(in crate::cli_m5) fn push(&mut self, line: String) {
        let next = self.0.len();
        self.0.entry(line).or_insert(next);
    }

    pub(in crate::cli_m5) fn into_lines(self) -> Vec<String> {
        let mut lines = vec![String::new(); self.0.len()];
        for (line, index) in self.0 {
            lines[index] = line;
        }
        lines
    }
}

/// R84：可揭露判定（不含 host 保護目標的 `Violation`）的說明行，同一主體內去重、保留出現順序。
fn disclosed_lines<'a>(
    subject: &str,
    verdicts: impl Iterator<Item = &'a EgressVerdict>,
) -> Vec<String> {
    let mut lines = DistinctLines::default();
    for line in verdicts
        .filter(|verdict| disclosed_egress(verdict))
        .filter_map(|verdict| egress_finding_line(subject, verdict))
    {
        lines.push(line);
    }
    lines.into_lines()
}

/// R84：判定中屬 docker API（host 保護）目標的遠端位址，去重、保留出現順序。
fn host_protection_targets<'a>(verdicts: impl Iterator<Item = &'a EgressVerdict>) -> Vec<String> {
    let mut targets = Vec::new();
    let mut seen = BTreeSet::new();
    for verdict in verdicts {
        if let EgressVerdict::Violation { remote_addrs, .. } = verdict {
            for addr in remote_addrs.iter().filter(|addr| docker_api_target(addr)) {
                if seen.insert(addr) {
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
        text.push('無');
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

    #[test]
    fn report_history_matches_full_history_for_each_attempt_and_the_container() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE egress_verdicts(verdict_id INTEGER PRIMARY KEY, session, job_id,
             attempt, egress_suspect, verdict_json, recorded_unix, recorded_seq)",
        )
        .unwrap();
        let job = |attempt| TrialJob {
            job: JobRef {
                job: "trial".into(),
                attempt,
            },
            agent_model: AgentModel {
                harness: "local".into(),
                model: "fixture".into(),
            },
            window_ms: None,
            root_claim: "root".into(),
        };
        let jobs = [job(1), job(3)];
        let violation = |addr: &str| EgressVerdict::Violation {
            job: None,
            remote_addrs: vec![addr.into()],
            hosts: vec![],
        };
        let docker = violation("192.0.2.9:2376");
        let model = violation("192.0.2.1:443");
        let insert = |attempt: Option<u32>, t, suspect: bool, verdict: &EgressVerdict| {
            db.execute(
                "INSERT INTO egress_verdicts VALUES(NULL,?1,?2,?3,?4,?5,?6,?6)",
                rusqlite::params![
                    format!("s-{t}"),
                    attempt.map(|_| "trial"),
                    attempt,
                    suspect,
                    serde_json::to_string(verdict).unwrap(),
                    t
                ],
            )
            .unwrap();
        };
        insert(None, 1, true, &docker);
        insert(Some(1), 1, true, &EgressVerdict::Clean);
        insert(Some(2), 2, true, &docker);
        insert(Some(3), 3, false, &EgressVerdict::NoSamples);
        insert(None, 4, false, &model);
        insert(Some(1), 5, true, &EgressVerdict::Clean);
        insert(Some(3), 6, true, &docker);
        insert(None, 7, false, &model);
        insert(None, 8, true, &model);
        insert(Some(1), 9, false, &model);
        insert(None, 10, true, &docker);
        for t in 11..14 {
            insert(
                Some(3),
                t,
                t % 2 == 0,
                &EgressVerdict::JudgmentProxyBypass {
                    local_addrs: vec![format!("192.0.2.3:{t}")],
                    hosts: vec![],
                },
            );
            insert(Some(1), t, true, &EgressVerdict::NoHostEvidence);
            insert(Some(1), t, false, &model);
        }
        let all = facts::load_egress_verdicts(&db, None).unwrap();
        let filtered = report_history(&db, &jobs, 4, 8).unwrap();
        assert_eq!(
            filtered.iter().map(|r| r.recorded_unix).collect::<Vec<_>>(),
            [1, 4, 6, 8, 9, 11]
        );
        let full = trial_sampler::EgressHistory::new(&all);
        let compact = trial_sampler::EgressHistory::new(&filtered);
        for j in &jobs {
            assert_eq!(
                history_findings("job", full.records(Some(&j.job))),
                history_findings("job", compact.records(Some(&j.job))),
            );
        }
        assert_eq!(
            history_findings("容器層", &full.container(4, 8)),
            history_findings("容器層", &compact.container(4, 8)),
        );
        db.execute_batch(
            r#"INSERT INTO egress_verdicts VALUES(NULL,'bad','other',1,0,'"invalid"',0,0)"#,
        )
        .unwrap();
        assert!(matches!(
            report_history(&db, &jobs, 4, 8),
            Err(StoreError::Json(_))
        ));
    }

    #[test]
    fn egress_lines_and_docker_targets_keep_first_occurrence_order() {
        let violation = |addrs: &[&str]| EgressVerdict::Violation {
            job: None,
            remote_addrs: addrs.iter().map(|s| s.to_string()).collect(),
            hosts: Vec::new(),
        };
        let last = violation(&["192.0.2.9:443"]);
        let first = violation(&["192.0.2.1:443"]);
        let records = [
            EgressVerdict::Clean,
            last.clone(),
            violation(&["192.0.2.9:2376", "192.0.2.9:2376", "192.0.2.1:443"]),
            first.clone(),
            last,
            EgressVerdict::NoHostEvidence,
            violation(&["192.0.2.1:2375", "192.0.2.9:2376"]),
            first,
        ];
        assert_eq!(
            disclosed_lines("容器層", records.iter()),
            [
                "容器層：外連 remote_addrs=192.0.2.9:443 hosts=-",
                "容器層：外連 remote_addrs=192.0.2.1:443 hosts=-",
            ],
        );
        assert_eq!(
            host_protection_targets(records.iter()),
            ["192.0.2.9:2376", "192.0.2.1:2375"]
        );
    }

    #[test]
    fn f_f10_report_routes_include_unused_frozen_models_and_actual_codex() {
        let input = thala_testkit::m5_input::anthropic_trial("claude-haiku-5-5");
        let no_jobs = required_routes(&input, &[]);
        assert_eq!(no_jobs.len(), 5);
        let job = TrialJob {
            job: JobRef {
                job: "f10-codex".into(),
                attempt: 1,
            },
            agent_model: AgentModel {
                harness: "codex".into(),
                model: "fixture-extra".into(),
            },
            window_ms: None,
            root_claim: "f10-root".into(),
        };
        let required = required_routes(&input, std::slice::from_ref(&job));
        assert_eq!(required.len(), 6);
        assert!(required.contains(&route_key(&job.agent_model)));
        assert!(!input.required_routes.contains(&job.agent_model));
        let mut changed = input;
        let old = changed.required_routes[0].clone();
        changed.required_routes[0].model = "next-data-model".into();
        assert!(!required_routes(&changed, &[]).contains(&route_key(&old)));
    }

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

    /// 一個並行視窗（時段以毫秒給、須為整秒）。
    fn window(
        repo: &str,
        claims: &[&str],
        window_ms: [u64; 2],
        certified: bool,
    ) -> ParallelWindowView {
        ParallelWindowView {
            repo: repo.into(),
            start_unix: window_ms[0] / 1000,
            end_unix: window_ms[1] / 1000,
            claims: claims.iter().map(|claim| ClaimId::from(*claim)).collect(),
            min_concurrent_claims: 3,
            gap_tolerance_secs: 300,
            isolation_violations: 0,
            certified,
        }
    }

    fn job_roots() -> BTreeMap<JobRef, ClaimId> {
        ["j-a", "j-b", "j-c", "j-d"]
            .into_iter()
            .map(|job| {
                (
                    JobRef {
                        job: job.into(),
                        attempt: 1,
                    },
                    ClaimId::from("root"),
                )
            })
            .collect()
    }

    /// 目標 repo（owner/repo）的認證視窗，claims 含四個路由 job 的根 claim。
    fn certified(windows_ms: &[[u64; 2]]) -> CertifiedWindows {
        let windows: Vec<_> = windows_ms
            .iter()
            .map(|window_ms| window("owner/repo", &["root"], *window_ms, true))
            .collect();
        CertifiedWindows::new("owner/repo", &windows, job_roots())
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

    #[test]
    fn q_accepts_routes_across_rotating_window() {
        let routes = chained_routes();
        let roots = routes
            .iter()
            .enumerate()
            .map(|(index, route)| (route.job.clone(), ClaimId::from(format!("root-{index}"))))
            .collect();
        let windows = [window(
            "owner/repo",
            &["root-0", "root-1", "root-2", "root-3"],
            [0, 300_000],
            true,
        )];
        let certified = CertifiedWindows::new("owner/repo", &windows, roots);
        assert!(concurrent_routes(&routes, &required(), &certified));
    }

    #[test]
    fn q_rejects_overlap_outside_certified_window() {
        assert!(!concurrent_routes(
            &chained_routes(),
            &required(),
            &certified(&[[0, 100_000]])
        ));
    }

    /// F-ISO8（R63）：四條路由分散重疊、重疊都在認證視窗內 → 通過。
    #[test]
    fn m5_exit_c02_scattered_overlaps_within_certified_window_pass() {
        assert!(concurrent_routes(
            &chained_routes(),
            &required(),
            &certified(&[[0, 300_000]])
        ));
        // 兩個認證視窗合起來涵蓋所有重疊也算（每個重疊各自落在某個視窗內）。
        assert!(concurrent_routes(
            &chained_routes(),
            &required(),
            &certified(&[[0, 160_000], [200_000, 300_000]])
        ));
    }

    /// 有一條路由從未和不同 UID 的 job 重疊 → 擋下（含：只和相同 UID 重疊）。
    #[test]
    fn m5_exit_c02_route_without_distinct_uid_overlap_is_blocked() {
        let mut routes = chained_routes();
        routes[3] = route("d", "j-d", 4, [260, 300]);
        assert!(!concurrent_routes(
            &routes,
            &required(),
            &certified(&[[0, 300_000]])
        ));
        let mut same_uid = chained_routes();
        same_uid[3] = route("d", "j-d", 3, [240, 300]);
        assert!(!concurrent_routes(
            &same_uid,
            &required(),
            &certified(&[[0, 300_000]])
        ));
        // 缺某路由的 job 本身也擋下。
        let missing: Vec<_> = chained_routes().into_iter().take(3).collect();
        assert!(!concurrent_routes(
            &missing,
            &required(),
            &certified(&[[0, 300_000]])
        ));
    }

    /// 重疊發生在認證視窗外（或根本沒有認證視窗）→ 擋下。
    #[test]
    fn m5_exit_c02_overlap_outside_certified_window_is_blocked() {
        assert!(!concurrent_routes(
            &chained_routes(),
            &required(),
            &certified(&[[0, 120_000]])
        ));
        // 重疊只部分落在視窗內仍不算（整段重疊須在視窗內）。
        assert!(!concurrent_routes(
            &chained_routes(),
            &required(),
            &certified(&[[0, 245_000]])
        ));
        assert!(!concurrent_routes(
            &chained_routes(),
            &required(),
            &certified(&[])
        ));
    }

    /// M5 出關整合修正包 P8b（R63）：認證視窗限凍結 target repo，且重疊的兩個 job 的根 claim 須屬於該視窗。
    #[test]
    fn m5_exit_p8b_r63_only_target_repo_windows_with_trial_claims_count() {
        let routes = chained_routes();
        let all = [0, 300_000];
        let target =
            |claims: &[&str], certified: bool| window("owner/repo", claims, all, certified);
        let check = |windows: &[ParallelWindowView], roots: BTreeMap<JobRef, ClaimId>| {
            concurrent_routes(
                &routes,
                &required(),
                &CertifiedWindows::new("owner/repo", windows, roots),
            )
        };
        assert!(check(&[target(&["root"], true)], job_roots()), "基準：通過");
        // 只有其他 repo 的認證視窗（sol 審查 F1）。
        assert!(!check(
            &[window("other/repo", &["root"], all, true)],
            job_roots()
        ));
        // 目標 repo 視窗未認證、其他 repo 同時段視窗已認證。
        assert!(!check(
            &[
                target(&["root"], false),
                window("other/repo", &["root"], all, true)
            ],
            job_roots()
        ));
        // 目標 repo 的認證視窗不含試跑 job 的根 claim。
        assert!(!check(&[target(&["unrelated"], true)], job_roots()));
        // 路由 job 不是試跑 job（查不到根 claim）。
        let mut partial = job_roots();
        partial.remove(&JobRef {
            job: "j-d".into(),
            attempt: 1,
        });
        assert!(!check(&[target(&["root"], true)], partial));
        // evidence-draft 的不限時段提示仍只認目標 repo 的試跑 job。
        let loose = CertifiedWindows::new(
            "owner/repo",
            &[window("other/repo", &["root"], all, true)],
            job_roots(),
        )
        .without_time_limit();
        assert!(concurrent_routes(&routes, &required(), &loose));
    }
}
