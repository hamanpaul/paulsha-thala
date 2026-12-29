//! §5.10、§7.2 (o)(p)：owner 簽註（F-RPT13）。簽核一律批次（m5-owner-51）：`--cohort` 只列缺口並標
//! `pending_batch`、照常退出 0，`--finalize` 才以 (o)(p) 阻擋。只讀簽註檔與 git 歷史，不寫、不代簽。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;
use thala_domain::intervention::{not_counted_intervention_kinds, InterventionSourceKind};
use thala_domain::measurement::{
    CohortIssueEventKind, CohortItemKey, CohortOutcomeKind, CohortReportView,
    MeasurementFreezeRecord, OwnerSignoffRecord, RouteVersionKind, SignoffSubjectKind,
};
use thala_domain::trial::SuspensionCauseKind;
use thala_git::cli::GitCli;
use thala_store::facts::{
    load_intervention_retractions, load_interventions, load_suspension_spans,
};

use crate::cli::CliError;
use crate::cli_m5::trial_preflight::trial_branch_is_fresh;

/// 試跑中缺簽只記待簽，於下一批一起簽（m5-owner-51）。
const PENDING_BATCH: &str = "pending_batch";
/// commit 作者對不到 owner 身分的列；身分值只用於比對，不寫入缺口。
const AUTHOR_UNVERIFIED: &str = "author_unverified";
/// 單一 git 子程序的期限；逾時即該次驗證全部不成立。
const GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// 一筆需要 owner 簽註的對象：主題、`subject_ref`、CLI 已帶入的 `signoff_id`。
type SignoffDemand = (SignoffSubjectKind, String, Option<String>);

/// 讀 `signoffs.json`（`OwnerSignoffRecord` 陣列）：拒絕 symlink 與非一般檔、未知欄位、重複的
/// `signoff_id` 與非 YYYY-MM-DD 的 `signed_date`。
pub(super) fn load_signoffs(path: &Path) -> Result<Vec<OwnerSignoffRecord>, CliError> {
    let invalid = || CliError::Input("REFUSED：簽註檔無法讀取或格式不符");
    if !fs::symlink_metadata(path).map_err(|_| invalid())?.is_file() {
        return Err(invalid());
    }
    let bytes = fs::read(path).map_err(|_| invalid())?;
    let records: Vec<OwnerSignoffRecord> = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let mut ids = BTreeSet::new();
    for record in &records {
        if !ids.insert(record.signoff_id.as_str()) || !valid_date(&record.signed_date) {
            return Err(invalid());
        }
    }
    Ok(records)
}

/// §5.10 第 1、3 點：回傳（可用於對應的列, `author_unverified:<signoff_id>` 缺口）。身分清單為 None 或空時
/// 每列都未驗證、但照常對應（fail-closed：缺口非空即阻擋定稿）；已設定身分時，不是 owner commit 加入的列
/// 不得用於對應。
pub(super) fn verify_authors(
    path: &Path,
    records: &[OwnerSignoffRecord],
    owner_identities: Option<&[String]>,
) -> (Vec<OwnerSignoffRecord>, Vec<String>) {
    let owners: BTreeSet<&str> = owner_identities
        .unwrap_or_default()
        .iter()
        .map(|identity| identity.trim())
        .filter(|identity| !identity.is_empty())
        .collect();
    let verified = if owners.is_empty() {
        Vec::new()
    } else {
        owner_added_rows(path, &owners).unwrap_or_default()
    };
    let mut gaps: Vec<String> = records
        .iter()
        .filter(|record| !verified.contains(record))
        .map(|record| format!("{AUTHOR_UNVERIFIED}:{}", record.signoff_id))
        .collect();
    gaps.sort_unstable();
    gaps.dedup();
    let usable = if owners.is_empty() {
        records.to_vec()
    } else {
        records
            .iter()
            .filter(|record| verified.contains(record))
            .cloned()
            .collect()
    };
    (usable, gaps)
}

/// 不是由 owner 身分 commit 加入的列，依字典序回傳 `author_unverified:<signoff_id>`。只認 HEAD 版本仍含、
/// 且某個 owner 作者的非 merge commit 相對其父 commit 新增的完全相同列；檔案不在 git、git 讀不到或內容
/// 無法解析 → 未驗證。
pub fn author_gaps(
    path: &Path,
    records: &[OwnerSignoffRecord],
    owner_identities: Option<&[String]>,
) -> Vec<String> {
    verify_authors(path, records, owner_identities).1
}

/// HEAD 版本中由 owner 作者 commit 加入的列；git 子程序失敗 → None（呼叫端視為全部未驗證）。
fn owner_added_rows(path: &Path, owners: &BTreeSet<&str>) -> Option<Vec<OwnerSignoffRecord>> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = format!("./{}", path.file_name()?.to_str()?);
    let git = GitCli::open(directory).ok()?;
    let head = rows_at(&git, "HEAD", &name)?.unwrap_or_default();
    let log = git_text(
        &git,
        &[
            "log",
            "--no-merges",
            "--format=%H%x09%ae",
            "HEAD",
            "--",
            &name,
        ],
    )?;
    let mut added = Vec::new();
    for line in log.lines() {
        let (commit, author) = line.split_once('\t')?;
        if !owners.contains(author) {
            continue;
        }
        // 刪檔或內容無法解析的 commit 不算加入任何列。
        let Some(rows) = rows_at(&git, commit, &name)? else {
            continue;
        };
        let parents = git_text(&git, &["rev-list", "--parents", "-n", "1", commit])?;
        let parent_rows = match parents.split_whitespace().nth(1) {
            // 父版本無法解析時分不出本 commit 新增了哪些列 → 整個 commit 不算。
            Some(parent) => match version_at(&git, parent, &name)? {
                None => Vec::new(),
                Some(bytes) => match serde_json::from_slice::<Vec<OwnerSignoffRecord>>(&bytes) {
                    Ok(rows) => rows,
                    Err(_) => continue,
                },
            },
            None => Vec::new(),
        };
        added.extend(rows.into_iter().filter(|row| !parent_rows.contains(row)));
    }
    Some(head.into_iter().filter(|row| added.contains(row)).collect())
}

/// `rev` 版本的簽註列：外層 None＝git 失敗；內層 None＝檔案不存在或內容無法解析。
fn rows_at(git: &GitCli, rev: &str, name: &str) -> Option<Option<Vec<OwnerSignoffRecord>>> {
    Some(
        version_at(git, rev, name)?
            .and_then(|bytes| serde_json::from_slice::<Vec<OwnerSignoffRecord>>(&bytes).ok()),
    )
}

/// `rev` 版本的檔案內容：外層 None＝git 失敗；內層 None＝該版本沒有這個檔。
fn version_at(git: &GitCli, rev: &str, name: &str) -> Option<Option<Vec<u8>>> {
    if git_text(git, &["ls-tree", "--name-only", rev, "--", name])?.is_empty() {
        return Some(None);
    }
    let blob = format!("{rev}:{name}");
    let output = git
        .run_with_timeout(
            ["--no-replace-objects", "cat-file", "blob", blob.as_str()],
            GIT_TIMEOUT,
        )
        .ok()?;
    Some(Some(output.stdout))
}

/// 不套 replace ref（主 agent 可寫 checkout 的 refs，不得藉此改寫作者）；路徑一律照字面比對。
fn git_text(git: &GitCli, args: &[&str]) -> Option<String> {
    let output = git
        .run_with_timeout(
            ["--no-replace-objects", "--literal-pathspecs"]
                .into_iter()
                .chain(args.iter().copied()),
            GIT_TIMEOUT,
        )
        .ok()?;
    String::from_utf8(output.stdout).ok()
}

/// 填入 `report.signoff_gaps`；`report` 的 items、lanes、issue_events 須先由 assemble 填好。
pub(super) fn populate(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    usable: &[OwnerSignoffRecord],
    author_gaps: &[String],
    report: &mut CohortReportView,
) -> Result<(), CliError> {
    let demands = demands(connection, freeze, report, usable)?;
    report.signoff_gaps = signoff_gaps(&demands, usable, author_gaps);
    Ok(())
}

/// 本次凍結下需要 owner 簽註的對象（§7.2 (o)）。
fn demands(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    report: &CohortReportView,
    usable: &[OwnerSignoffRecord],
) -> Result<Vec<SignoffDemand>, CliError> {
    let mut demands: Vec<SignoffDemand> = Vec::new();
    for (lane, _) in &report.lanes {
        if lane.freeze == freeze.freeze_digest {
            demands.push((
                SignoffSubjectKind::LaneOpen,
                lane.lane_id.clone(),
                Some(lane.signoff.clone()),
            ));
        }
    }
    for event in &report.issue_events {
        if event.freeze == freeze.freeze_digest && event.kind == CohortIssueEventKind::Skip {
            demands.push((
                SignoffSubjectKind::IssueSkip,
                item_ref(&event.issue),
                event.signoff.clone(),
            ));
        }
    }
    for item in &report.items {
        if item.outcome == CohortOutcomeKind::Withdrawn {
            demands.push((SignoffSubjectKind::Withdrawal, item_ref(&item.item), None));
        }
    }
    for (span, cause, _, _) in
        load_suspension_spans(connection, &freeze.freeze_digest).map_err(|_| CliError::Store)?
    {
        if cause == SuspensionCauseKind::Manual {
            // load_suspension_spans 不帶 resume 的簽註參照，以同一唯讀交易補讀該欄。
            let signoff = connection
                .query_row(
                    "SELECT signoff FROM suspension_spans WHERE span_id = ?1",
                    [&span],
                    |row| row.get::<_, Option<String>>(0),
                )
                .map_err(|_| CliError::Store)?;
            demands.push((SignoffSubjectKind::ManualSuspension, span, signoff));
        }
    }
    let interventions: Vec<_> = load_interventions(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .filter(|record| record.freeze == Some(freeze.freeze_digest))
        .collect();
    let not_counted = not_counted_intervention_kinds();
    for record in &interventions {
        if record.source == InterventionSourceKind::ClassifiedFromOperatorAction
            && not_counted.contains(&record.kind)
        {
            demands.push((
                SignoffSubjectKind::NotCountedClassification,
                record.op_id.clone().unwrap_or_else(|| record.id.clone()),
                record.signoff.clone(),
            ));
        }
    }
    let ids: BTreeSet<&str> = interventions
        .iter()
        .map(|record| record.id.as_str())
        .collect();
    for retraction in load_intervention_retractions(connection).map_err(|_| CliError::Store)? {
        if ids.contains(retraction.intervention.as_str()) {
            demands.push((
                SignoffSubjectKind::WitnessRetraction,
                retraction.intervention,
                Some(retraction.signoff),
            ));
        }
    }
    if freeze.measurement_input.is_some() {
        demands.push((
            SignoffSubjectKind::MeasurementRoutes,
            freeze.freeze_digest.to_string(),
            None,
        ));
    }
    // 缺 scope 紀錄仍為 Note；已有本輪 scope 紀錄則逐實際 profile 核對。
    if usable
        .iter()
        .any(|record| record.subject == SignoffSubjectKind::CredentialScope)
    {
        for profile in freeze
            .envelope
            .per_harness
            .iter()
            .filter_map(|row| row.profile.as_ref())
            .collect::<BTreeSet<_>>()
        {
            demands.push((SignoffSubjectKind::CredentialScope, profile.clone(), None));
        }
    }
    // D-9：target 為專用新切 trial 分支時免簽註，既有分支才要求（與 trial_preflight 共用判定）。
    if !trial_branch_is_fresh(&freeze.trial_branch) {
        demands.push((
            SignoffSubjectKind::BranchProtection,
            freeze.trial_branch.clone(),
            None,
        ));
    }
    if freeze.route_version == RouteVersionKind::NoCopilot {
        demands.push((
            SignoffSubjectKind::CopilotRouteWaiver,
            "copilot".into(),
            None,
        ));
    }
    Ok(demands)
}

/// `<subject>:<ref>` 與 `author_unverified:<id>` 缺口，依字典序。CLI 已帶 `signoff_id` 者只驗該列存在且主題
/// 相符（不退回 subject_ref 對應：引用不存在或主題不符的簽註就是缺口），其餘以主題＋`subject_ref` 對應。
fn signoff_gaps(
    demands: &[SignoffDemand],
    usable: &[OwnerSignoffRecord],
    author_gaps: &[String],
) -> Vec<String> {
    let mut gaps: Vec<String> = demands
        .iter()
        .filter(|(subject, subject_ref, cited)| {
            !usable.iter().any(|record| {
                record.subject == *subject
                    && match cited {
                        Some(id) => record.signoff_id == *id,
                        None => record.subject_ref == *subject_ref,
                    }
            })
        })
        .map(|(subject, subject_ref, _)| format!("{}:{subject_ref}", subject_tag(*subject)))
        .chain(author_gaps.iter().cloned())
        .collect();
    gaps.sort_unstable();
    gaps.dedup();
    gaps
}

/// §7.2 (p)：Withdrawn item 缺 `Withdrawal` 簽註（含於 (o)，單列以利判讀）；與 domain
/// `finalize_blockers` 的 (o) 並列，由定稿執行（WP6-14）接上。
pub fn withdrawal_blocker(report: &CohortReportView) -> Option<String> {
    let prefix = format!("{}:", subject_tag(SignoffSubjectKind::Withdrawal));
    let missing: Vec<&str> = report
        .signoff_gaps
        .iter()
        .filter_map(|gap| gap.strip_prefix(prefix.as_str()))
        .collect();
    (!missing.is_empty()).then(|| format!("(p) withdrawn_without_signoff={}", missing.join(",")))
}

/// `--cohort` 的 blockers 列：缺簽待下一批簽核，不阻擋本次報表。
pub(super) fn pending_batch_line(report: &CohortReportView) -> Option<String> {
    (!report.signoff_gaps.is_empty()).then(|| {
        format!(
            "{PENDING_BATCH}：signoff_gaps {} 筆待下一批 owner 簽核（--cohort 不阻擋，--finalize 依 (o) 阻擋）",
            report.signoff_gaps.len()
        )
    })
}

/// 文字報表的缺口列。
pub(super) fn text_line(report: &CohortReportView) -> Option<String> {
    (!report.signoff_gaps.is_empty()).then(|| {
        format!(
            "signoff_gaps（{PENDING_BATCH}）：{}",
            report.signoff_gaps.join(",")
        )
    })
}

fn item_ref(key: &CohortItemKey) -> String {
    format!("{}#{}", key.repo, key.issue)
}

/// 與 `signoffs.json` 的 `subject` 同一拼法（serde snake_case）。
fn subject_tag(subject: SignoffSubjectKind) -> String {
    serde_json::to_value(subject)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let number = |start: usize, end: usize| {
        let part = &value[start..end];
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse::<u32>().ok())
            .flatten()
    };
    let (Some(year), Some(month), Some(day)) = (number(0, 4), number(5, 7), number(8, 10)) else {
        return false;
    };
    let leap_year = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap_year => 29,
        2 => 28,
        _ => return false,
    };
    year > 0 && (1..=days_in_month).contains(&day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, subject: SignoffSubjectKind, subject_ref: &str) -> OwnerSignoffRecord {
        serde_json::from_value(serde_json::json!({
            "signoff_id": id,
            "subject": subject,
            "subject_ref": subject_ref,
            "note": "owner batch",
            "signed_date": "2026-10-28"
        }))
        .unwrap()
    }

    #[test]
    fn m5_report_signoff_gaps_cited_id_never_falls_back_to_subject_ref() {
        let usable = [
            record("so-1", SignoffSubjectKind::LaneOpen, "planned"),
            record("so-2", SignoffSubjectKind::IssueSkip, "lane-9"),
            record("so-3", SignoffSubjectKind::ManualSuspension, "span-4"),
        ];
        let demands: Vec<SignoffDemand> = vec![
            (
                SignoffSubjectKind::LaneOpen,
                "lane-8".into(),
                Some("so-1".into()),
            ),
            (
                SignoffSubjectKind::LaneOpen,
                "lane-9".into(),
                Some("so-2".into()),
            ),
            (
                SignoffSubjectKind::ManualSuspension,
                "span-4".into(),
                Some("so-404".into()),
            ),
            (SignoffSubjectKind::ManualSuspension, "span-4".into(), None),
            (SignoffSubjectKind::Withdrawal, "owner/repo#12".into(), None),
        ];
        assert_eq!(
            signoff_gaps(&demands, &usable, &["author_unverified:so-1".into()]),
            [
                "author_unverified:so-1",
                "lane_open:lane-9",
                "manual_suspension:span-4",
                "withdrawal:owner/repo#12"
            ]
        );
        // 已設定身分而作者未驗證的列不在 usable：原本對得上的主題也變成缺口。
        assert_eq!(signoff_gaps(&demands[..1], &[], &[]), ["lane_open:lane-8"]);
    }

    #[test]
    fn m5_report_signoffs_reject_duplicate_id_bad_date_unknown_field_and_symlink() {
        let directory = tempfile::tempdir().unwrap();
        let write = |name: &str, value: serde_json::Value| {
            let path = directory.path().join(name);
            fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
            path
        };
        let row =
            serde_json::to_value(record("so-1", SignoffSubjectKind::Withdrawal, "x")).unwrap();
        let valid = write("valid.json", serde_json::json!([row]));
        assert_eq!(load_signoffs(&valid).unwrap().len(), 1);
        let duplicate = write("duplicate.json", serde_json::json!([row, row]));
        let mut bad_date = row.clone();
        bad_date["signed_date"] = serde_json::json!("2026-02-29");
        let bad_date = write("bad-date.json", serde_json::json!([bad_date]));
        let mut signed_sign = row.clone();
        signed_sign["signed_date"] = serde_json::json!("+026-10-28");
        let signed_sign = write("signed-sign.json", serde_json::json!([signed_sign]));
        let mut unknown = row.clone();
        unknown["author"] = serde_json::json!("x");
        let unknown = write("unknown.json", serde_json::json!([unknown]));
        for path in [&duplicate, &bad_date, &signed_sign, &unknown] {
            assert!(load_signoffs(path).is_err(), "{}", path.display());
        }
        assert!(valid_date("2024-02-29") && !valid_date("2026-13-01") && !valid_date("2026-1-01"));
        #[cfg(unix)]
        {
            let link = directory.path().join("link.json");
            std::os::unix::fs::symlink(&valid, &link).unwrap();
            assert!(load_signoffs(&link).is_err());
        }
    }
}
