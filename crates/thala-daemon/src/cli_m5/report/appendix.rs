//! §7.3 第 5 點附錄量測（F-RPT10）：provider 限流、暫停、錯誤換訂閱、憑證失效與主機 load，只量測、不判定。
//! 每個來源各自讀取；讀不到者該列寫「無資料」，不得當 0。store 來源取自組報表的同一份唯讀快照。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use rusqlite::Connection;
use thala_domain::ids::ClaimId;
use thala_domain::job::{FailureClass, JobOutcome, JobRef};
use thala_domain::measurement::{CohortReportView, MeasurementFreezeRecord};
use thala_domain::resource::AvailabilityDecision;
use thala_domain::trial::{ProviderKind, SuspensionCauseKind};
use thala_store::facts;

/// 定稿 out 目錄內 host `m5 watch` 追加的取樣檔（§9.8）。
const WATCH_JSONL: &str = "watch.jsonl";

/// 暫停原因的固定列序（`SuspensionCauseKind` 無排序）。
const CAUSES: [SuspensionCauseKind; 4] = [
    SuspensionCauseKind::EnvelopeTrialUsage,
    SuspensionCauseKind::ExternalExhaustion,
    SuspensionCauseKind::ProviderThrottle,
    SuspensionCauseKind::Manual,
];

/// 單一 provider 的限流計數。
#[derive(Default)]
struct ThrottleTally {
    events: u32,
    retry_after_secs: u64,
    without_retry_after: u32,
}

/// 凍結名下的暫停時段合計；進行中的時段算到報表時刻。
struct SuspensionTally {
    total_secs: u64,
    spans: u32,
    open: u32,
    per_cause: Vec<(SuspensionCauseKind, u64)>,
}

/// watch.jsonl 的 load 取樣：每列頂層 `loadavg` 原值，其餘列（無此欄或無法解析）只計數。
struct LoadSamples {
    values: Vec<String>,
    other_lines: u32,
}

/// 附錄各列的量測值；`None`／`Err` 表示該來源讀不到。
pub(super) struct SideMetrics {
    throttles: Option<BTreeMap<ProviderKind, ThrottleTally>>,
    suspensions: Option<SuspensionTally>,
    quota_skips: Option<u32>,
    refreshed_grants: Option<u32>,
    auth_failures: Option<u32>,
    gate_scopes: Vec<serde_json::Value>,
    lane_results: Vec<serde_json::Value>,
    load: Result<LoadSamples, &'static str>,
}

/// 讀取各來源並填入 `throttle_events`、`suspended_secs_total`（讀不到時兩欄保持 0，附錄寫無資料）。cohort 期間＝
/// 凍結安裝之後；job 類來源取 cohort claim（含子 claim）的全部 attempt。`out` 為定稿目錄（`--cohort` 為 None）。
pub(super) fn populate(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    installed_unix: u64,
    now: u64,
    out: Option<&Path>,
    report: &mut CohortReportView,
) -> SideMetrics {
    let claims: BTreeSet<&ClaimId> = report
        .items
        .iter()
        .flat_map(|item| item.claims.iter().chain(&item.child_claims))
        .collect();
    let JobMetrics {
        jobs,
        auth_failures,
        gate_scopes,
    } = job_metrics(connection, &claims);
    let metrics = SideMetrics {
        throttles: throttles(connection, installed_unix),
        suspensions: suspensions(connection, freeze, now),
        quota_skips: jobs
            .as_deref()
            .and_then(|jobs| quota_skips(connection, jobs)),
        refreshed_grants: jobs
            .as_deref()
            .and_then(|jobs| refreshed_grants(connection, jobs)),
        auth_failures,
        gate_scopes,
        lane_results: facts::load_lane_root_results(connection, now)
            .unwrap_or_else(|_| vec![serde_json::json!({"error":"lane results unavailable"})]),
        load: match out {
            Some(out) => load_samples(&out.join(WATCH_JSONL)),
            None => Err("--cohort 不讀 watch.jsonl"),
        },
    };
    if let Some(throttles) = &metrics.throttles {
        report.throttle_events = throttles
            .values()
            .fold(0_u32, |sum, tally| sum.saturating_add(tally.events));
    }
    if let Some(suspensions) = &metrics.suspensions {
        report.suspended_secs_total = suspensions.total_secs;
    }
    metrics
}

struct JobMetrics {
    jobs: Option<Vec<JobRef>>,
    auth_failures: Option<u32>,
    gate_scopes: Vec<serde_json::Value>,
}

// 每個 claim 的 job 和結果各讀一次。兩個資料來源可以各自損壞，失敗時只撤回相依的欄位。
fn job_metrics(connection: &Connection, claims: &BTreeSet<&ClaimId>) -> JobMetrics {
    let mut jobs = Some(Vec::new());
    let mut auth_failures = Some(0u32);
    let mut gate_scopes = Vec::new();
    let local = thala_domain::authorization::AgentModel::local_gate();
    for claim in claims {
        let mut gates = BTreeSet::new();
        if facts::visit_jobs(connection, claim, &mut |job| {
            if job.agent_model == local {
                gates.insert(job.r#ref.clone());
            }
            if let Some(jobs) = &mut jobs {
                jobs.push(job.r#ref);
            }
        })
        .is_err()
        {
            jobs = None;
            gates.clear();
        }
        let start = gate_scopes.len();
        let loaded =
            facts::visit_job_results(connection, claim, &mut |result| match result.outcome {
                JobOutcome::Failed(FailureClass::Auth) => {
                    if let Some(n) = &mut auth_failures {
                        *n = n.saturating_add(1);
                    }
                }
                JobOutcome::Completed { payload } if gates.contains(&result.binding.job) => {
                    if let Some(scope) = payload.get("gate_scope") {
                        gate_scopes.push(serde_json::json!({
                            "claim": claim,
                            "job": result.binding.job,
                            "scope": scope,
                        }));
                    }
                }
                _ => {}
            });
        if loaded.is_err() {
            auth_failures = None;
            gate_scopes.truncate(start);
        }
    }
    JobMetrics {
        jobs,
        auth_failures,
        gate_scopes,
    }
}

fn throttles(
    connection: &Connection,
    installed_unix: u64,
) -> Option<BTreeMap<ProviderKind, ThrottleTally>> {
    let mut tallies = BTreeMap::<_, ThrottleTally>::new();
    for event in facts::load_provider_throttle_events(connection).ok()? {
        if event.observed_unix < installed_unix {
            continue;
        }
        let tally = tallies.entry(event.provider).or_default();
        tally.events = tally.events.saturating_add(1);
        match event.retry_after_secs {
            Some(secs) => {
                tally.retry_after_secs = tally.retry_after_secs.saturating_add(secs.into())
            }
            None => tally.without_retry_after = tally.without_retry_after.saturating_add(1),
        }
    }
    Some(tallies)
}

fn suspensions(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    now: u64,
) -> Option<SuspensionTally> {
    let spans = facts::load_suspension_spans(connection, &freeze.freeze_digest).ok()?;
    let mut tally = SuspensionTally {
        total_secs: 0,
        spans: count(spans.len()),
        open: count(spans.iter().filter(|span| span.3.is_none()).count()),
        per_cause: Vec::new(),
    };
    for cause in CAUSES {
        let secs = spans
            .iter()
            .filter(|(_, kind, _, _)| *kind == cause)
            .map(|(_, _, started, ended)| ended.unwrap_or(now).saturating_sub(*started))
            .fold(0_u64, u64::saturating_add);
        if spans.iter().any(|(_, kind, _, _)| *kind == cause) {
            tally.total_secs = tally.total_secs.saturating_add(secs);
            tally.per_cause.push((cause, secs));
        }
    }
    Some(tally)
}

/// 錯誤換訂閱（D-12）：selection trace 中以 quota 判定跳過的訂閱（週額度低於門檻、5 小時額度用盡）。trace 不記實際
/// 額度，無法區分誤判與正確判定，故全數列出；waiting 與 doctor 不可用不是換訂閱。
fn quota_skips(connection: &Connection, jobs: &[JobRef]) -> Option<u32> {
    let mut skips = 0_usize;
    for job in jobs {
        let Some(trace) = facts::load_job_selection_trace(connection, job).ok()? else {
            continue;
        };
        skips += trace
            .skipped
            .iter()
            .filter(|skip| {
                matches!(
                    skip.decision,
                    AvailabilityDecision::SkipToNext | AvailabilityDecision::TemporarilyUnavailable
                )
            })
            .count();
    }
    Some(count(skips))
}

/// doctor `CredentialRefreshedInAttempt` 的持久來源：授予紀錄 `refreshed_in_attempt=true`。
fn refreshed_grants(connection: &Connection, jobs: &[JobRef]) -> Option<u32> {
    let grants = facts::load_credential_grants(connection, None).ok()?;
    if grants.is_empty() {
        return Some(0);
    }
    let jobs: BTreeSet<&JobRef> = jobs.iter().collect();
    Some(count(
        grants
            .iter()
            .filter(|grant| grant.refreshed_in_attempt == Some(true) && jobs.contains(&grant.job))
            .count(),
    ))
}

fn load_samples(path: &Path) -> Result<LoadSamples, &'static str> {
    const UNREADABLE: &str = "watch.jsonl 讀不到";
    let mut input = BufReader::new(fs::File::open(path).map_err(|_| UNREADABLE)?);
    let mut line = String::new();
    let mut samples = LoadSamples {
        values: Vec::new(),
        other_lines: 0,
    };
    // 每列只留下 loadavg。任一列不是 UTF-8 時仍讀到檔尾，整份取樣視為讀取失敗。
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) if line.trim().is_empty() => continue,
            Ok(_) => {}
            Err(error) => {
                if error.kind() == io::ErrorKind::InvalidData {
                    let _ = io::copy(&mut input, &mut io::sink());
                }
                return Err(UNREADABLE);
            }
        }
        match serde_json::from_str::<serde_json::Value>(&line)
            .ok()
            .and_then(|mut value| value.get_mut("loadavg").map(serde_json::Value::take))
        {
            Some(serde_json::Value::String(value)) => samples.values.push(single_line(value)),
            Some(serde_json::Value::Null) | None => samples.other_lines += 1,
            Some(other) => samples.values.push(other.to_string()),
        }
    }
    if samples.values.is_empty() {
        return Err("watch.jsonl 無 loadavg 取樣");
    }
    Ok(samples)
}

/// 附錄「量測附帶明細」小節；接在 `render::render_markdown` 的輸出之後（同樣以 `\n` 相接、結尾不帶換行）。
pub(super) fn append(mut text: String, metrics: &SideMetrics) -> String {
    text.push_str("\n### lane 逐根結果（含作廢凍結）\n");
    for result in &metrics.lane_results {
        text.push_str(&format!("- {result}\n"));
    }
    for line in lines(metrics) {
        text.push('\n');
        text.push_str(&line);
    }
    text
}

fn lines(metrics: &SideMetrics) -> Vec<String> {
    let mut lines = vec![
        String::new(),
        "### 量測附帶明細（只量測、不判定）".to_owned(),
        String::new(),
    ];
    for scope in &metrics.gate_scopes {
        lines.push(format!("- CargoTest 範圍：{scope}"));
    }
    match &metrics.throttles {
        None => lines.push("- provider 限流：無資料（讀取失敗）".to_owned()),
        Some(throttles) => {
            let total = throttles
                .values()
                .fold(0_u32, |sum, tally| sum.saturating_add(tally.events));
            lines.push(format!("- provider 限流：{total} 次"));
            lines.extend(throttles.iter().map(|(provider, tally)| {
                format!(
                    "  - {}：{} 次，retry_after 累計 {} 秒，未附 retry_after {} 次",
                    tag(provider),
                    tally.events,
                    tally.retry_after_secs,
                    tally.without_retry_after
                )
            }));
        }
    }
    match &metrics.suspensions {
        None => lines.push("- 暫停總秒數：無資料（讀取失敗）".to_owned()),
        Some(tally) => {
            lines.push(format!(
                "- 暫停總秒數：{}（{} 段，進行中 {} 段）",
                tally.total_secs, tally.spans, tally.open
            ));
            lines.extend(
                tally
                    .per_cause
                    .iter()
                    .map(|(cause, secs)| format!("  - {}：{secs} 秒", tag(cause))),
            );
        }
    }
    lines.push(format!(
        "- 錯誤換訂閱（job_selection_traces 中依 quota 判定的 skip）：{}",
        times(metrics.quota_skips)
    ));
    lines.push(format!(
        "- 憑證失效：attempt 內憑證更新 {}；登入失效 {}",
        times(metrics.refreshed_grants),
        times(metrics.auth_failures)
    ));
    match &metrics.load {
        Err(reason) => lines.push(format!("- 主機 load 取樣：無資料（{reason}）")),
        Ok(samples) => {
            lines.push(format!(
                "- 主機 load 取樣：{} 筆（watch.jsonl；無 loadavg 或無法解析的列 {}）",
                samples.values.len(),
                samples.other_lines
            ));
            lines.extend(samples.values.iter().map(|value| format!("  - {value}")));
        }
    }
    lines
}

fn times(value: Option<u32>) -> String {
    value.map_or_else(|| "無資料".to_owned(), |value| format!("{value} 次"))
}

fn count(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// 取樣原值內的換行會拆壞清單。
fn single_line(text: String) -> String {
    if text.contains(['\r', '\n']) {
        text.replace(['\r', '\n'], " ")
    } else {
        text
    }
}

/// 與 JSON 同一拼法（serde snake_case）。
fn tag<T: serde::Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(text)) => text,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics(load: Result<LoadSamples, &'static str>) -> SideMetrics {
        SideMetrics {
            throttles: None,
            suspensions: None,
            quota_skips: None,
            refreshed_grants: Some(0),
            auth_failures: None,
            gate_scopes: Vec::new(),
            lane_results: Vec::new(),
            load,
        }
    }

    #[test]
    fn job_and_result_errors_affect_only_their_own_counts() {
        let c = Connection::open_in_memory().unwrap();
        let id = ClaimId::from("c");
        let claims = BTreeSet::from([&id]);
        // 結果仍能依 job_id、attempt、claim_id 讀取，job 的其他欄位則遺失。
        c.execute_batch("CREATE TABLE jobs(job_id,attempt,claim_id);
            INSERT INTO jobs VALUES('j',1,'c');
            CREATE TABLE job_results(job_id,attempt,binding_json,outcome,payload_json,failure_class,used_skills_json,result_seq,terminal_exit);").unwrap();
        let binding = serde_json::json!({
            "job":{"job":"j","attempt":1},
            "stage_contract_digest":"0".repeat(64),
            "input_manifest_digest":"1".repeat(64),
            "runtime_instance_id":"r",
            "resolved_agent_model":{"harness":"h","model":"m"}
        });
        c.execute(
            "INSERT INTO job_results VALUES('j',1,?1,'failed',NULL,'auth','[]',1,0)",
            [binding.to_string()],
        )
        .unwrap();
        let metrics = job_metrics(&c, &claims);
        assert!(metrics.jobs.is_none());
        assert_eq!(metrics.auth_failures, Some(1));
        assert!(metrics.gate_scopes.is_empty());
        c.execute_batch("UPDATE job_results SET used_skills_json='['")
            .unwrap();
        assert_eq!(job_metrics(&c, &claims).auth_failures, None);
    }

    #[test]
    fn m5_realrh_r39_report_renders_selected_packages_and_fallback() {
        let mut value = metrics(Err("not sampled"));
        value.gate_scopes.push(serde_json::json!({"job":{"job":"gate","attempt":1},"scope":{"packages":["thala-domain"],"fallback_reason":null}}));
        let rendered = lines(&value).join("\n");
        assert!(rendered.contains("CargoTest 範圍"));
        assert!(rendered.contains("thala-domain"));
        assert!(rendered.contains("fallback_reason"));
    }

    #[test]
    fn unreadable_sources_render_no_data_instead_of_zero() {
        let rows = lines(&metrics(Err("watch.jsonl 讀不到")));
        for expected in [
            "- provider 限流：無資料（讀取失敗）",
            "- 暫停總秒數：無資料（讀取失敗）",
            "- 錯誤換訂閱（job_selection_traces 中依 quota 判定的 skip）：無資料",
            "- 憑證失效：attempt 內憑證更新 0 次；登入失效 無資料",
            "- 主機 load 取樣：無資料（watch.jsonl 讀不到）",
        ] {
            assert!(
                rows.iter().any(|row| row == expected),
                "{expected}: {rows:?}"
            );
        }
    }

    #[test]
    fn watch_samples_keep_line_boundaries_and_reject_invalid_utf8_as_a_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(WATCH_JSONL);
        let mut input = format!(
            "\u{3000}\r\n{{\"runtime\":\"{}\",\"loadavg\":\"一\\r\\n二\"}}\r\n",
            "x".repeat(20_000)
        );
        input.push_str("not json\n{\"loadavg\":null}\n{\"loadavg\":0,\"loadavg\":false}");
        fs::write(&path, &input).unwrap();
        let samples = load_samples(&path).unwrap();
        assert_eq!(samples.values, ["一  二", "false"]);
        assert_eq!(samples.other_lines, 2);

        let mut bytes = input.into_bytes();
        bytes.extend_from_slice(b"\n\xff\n{\"loadavg\":1}\n");
        fs::write(&path, bytes).unwrap();
        assert_eq!(load_samples(&path).err(), Some("watch.jsonl 讀不到"));
    }

    #[test]
    fn finalize_lists_loadavg_samples_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(WATCH_JSONL);
        assert_eq!(load_samples(&path).err(), Some("watch.jsonl 讀不到"));
        fs::write(&path, "\n{\"disk_free\":1}\n").unwrap();
        assert_eq!(
            load_samples(&path).err(),
            Some("watch.jsonl 無 loadavg 取樣")
        );
        fs::write(
            &path,
            "{\"loadavg\":\"0.52 0.58 0.59 1/389 12345\"}\nnot json\n{\"loadavg\":[11.2,10.9]}\n\n{\"loadavg\":null}\n",
        )
        .unwrap();
        let rows = lines(&metrics(load_samples(&path)));
        let start = rows
            .iter()
            .position(|row| row.starts_with("- 主機 load 取樣："))
            .unwrap();
        assert_eq!(
            rows[start..],
            [
                "- 主機 load 取樣：2 筆（watch.jsonl；無 loadavg 或無法解析的列 2）",
                "  - 0.52 0.58 0.59 1/389 12345",
                "  - [11.2,10.9]",
            ]
        );
    }
}
