//! §7.2 定稿鎖的報表外事實（F-RPT6 主體、F-FRZ5、F-ISS3、F-RPT14、F-BYP7）。WP1 `finalize_blockers` 判報表內
//! 可判的各項；本模組補 `--out` 目錄內的凍結檔 (e)、價格表與 issues 登記 (l)、所在 checkout 的 HEAD (n)、
//! F-RC1 子集結果 (r)、witness 清單的稽核類 (s) 與對照臂原始檔 (u)。(q)(t) 由 WP6-21 補。只讀，不寫。

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::Deserialize;
use thala_domain::digest::Digest;
use thala_domain::intervention::WitnessVerdict;
use thala_domain::measurement::{
    finalize_blockers, freeze_digest, CohortReportView, MeasurementFreezeRecord, PriceTableRecord,
    RegisteredIssueRecord,
};
use thala_git::cli::GitCli;

use super::signoffs::withdrawal_blocker;
use super::usage::verify_control_raw;
use crate::cli::CliError;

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
) -> Vec<String> {
    fill_rc_subset(out_dir, report);
    let mut blockers = finalize_blockers(report, freeze, now);
    blockers.extend(withdrawal_blocker(report));
    blockers.extend(external_blockers(out_dir, freeze, report));
    blockers.sort_by_key(|blocker| letter(blocker));
    blockers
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
