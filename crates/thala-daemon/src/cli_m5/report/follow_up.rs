//! §6.5：report 只登記讀回請求，交給 forge worker 服務，再讀取快照判定。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;
use thala_domain::intervention::{
    follow_up_issue_verdict, FollowUpFetchKind, FollowUpIssueVerdict, InterventionKind,
    InterventionSourceKind,
};
use thala_domain::measurement::{CohortReportView, MeasurementFreezeRecord};
use thala_store::facts::{
    load_follow_up_issue_checks, load_forge_refresh_requests, load_intervention_follow_ups,
    load_intervention_retractions, load_interventions,
};

use crate::cli::CliError;
use crate::config::ForgeAccessRecord;

/// 寫入例外只限讀回請求；等待期間不持有交易，讓唯讀連線能看見 worker 的 commit。
pub(super) fn refresh(
    connection: &Connection,
    database: &Path,
    wait_secs: u64,
    mut clock: impl FnMut() -> Duration,
    mut sleep: impl FnMut(Duration),
) -> Result<(), CliError> {
    let mut follow_ups = load_intervention_follow_ups(connection).map_err(|_| CliError::Store)?;
    follow_ups.sort_by(|left, right| left.intervention.cmp(&right.intervention));
    if follow_ups.is_empty() {
        return Ok(());
    }
    {
        let writer = thala_store::connection::open_checked(
            database,
            &crate::cli::current_schema_range(),
            true,
        )
        .map_err(|_| CliError::Store)?;
        for record in &follow_ups {
            thala_store::write::request_follow_up_issue_refresh(&writer, &record.issue)
                .map_err(|_| CliError::Store)?;
        }
    }
    let keys: BTreeSet<_> = follow_ups
        .iter()
        .map(|record| format!("issue:{}#{}", record.issue.repo, record.issue.issue))
        .collect();
    let mut waiting: BTreeSet<_> = load_forge_refresh_requests(connection, true)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .filter(|request| keys.contains(&request.key.0))
        .map(|request| (request.key.0, request.requested_seq))
        .collect();
    let started = clock();
    let limit = Duration::from_secs(wait_secs);
    while !waiting.is_empty() {
        let pending: BTreeSet<_> = load_forge_refresh_requests(connection, true)
            .map_err(|_| CliError::Store)?
            .into_iter()
            .map(|request| (request.key.0, request.requested_seq))
            .collect();
        waiting.retain(|request| pending.contains(request));
        if waiting.is_empty() {
            break;
        }
        let elapsed = clock().saturating_sub(started);
        if elapsed >= limit {
            break;
        }
        sleep((limit - elapsed).min(Duration::from_secs(1)));
    }
    Ok(())
}

/// 判定只用同一份報表唯讀交易內的快照；暫時故障不覆蓋最近一次 HTTP 回應。
pub(super) fn populate(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    access: Option<&ForgeAccessRecord>,
    now: u64,
    report: &mut CohortReportView,
) -> Result<(), CliError> {
    let follow_ups: BTreeMap<_, _> = load_intervention_follow_ups(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .map(|record| (record.intervention.clone(), record))
        .collect();
    let checks = load_follow_up_issue_checks(connection).map_err(|_| CliError::Store)?;
    let retracted: BTreeSet<_> = load_intervention_retractions(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .map(|record| record.intervention)
        .collect();
    let pending: BTreeSet<_> = load_forge_refresh_requests(connection, true)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .map(|request| request.key.0)
        .collect();
    let mut interventions: Vec<_> = load_interventions(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .filter(|record| {
            record.freeze == Some(freeze.freeze_digest)
                && record.kind == InterventionKind::BreakGlass
        })
        .collect();
    interventions.sort_by(|left, right| left.id.cmp(&right.id));
    for intervention in interventions {
        let record = follow_ups.get(&intervention.id);
        let verdict = follow_up_issue_verdict(
            record,
            &intervention,
            &checks,
            &freeze.follow_up_issue_authors,
            freeze.follow_up_check_max_age_secs,
            now,
        );
        let is_retracted = intervention.source == InterventionSourceKind::DetectedByWitness
            && retracted.contains(&intervention.id);
        if verdict != FollowUpIssueVerdict::Verified && !is_retracted {
            report
                .break_glass_without_follow_up
                .push(intervention.id.clone());
        }
        let mut notes = Vec::new();
        if let Some(record) = record {
            if let Some(check) = checks
                .iter()
                .filter(|check| {
                    check.issue == record.issue
                        && check.fetch != FollowUpFetchKind::ForgeUnavailable
                })
                .max_by_key(|check| check.recorded_seq)
            {
                notes.push(format!("check_id={}", check.check_id));
            }
            if pending.contains(&format!(
                "issue:{}#{}",
                record.issue.repo, record.issue.issue
            )) {
                notes.push("pending".to_owned());
                if let Some(access) = access {
                    if let Some(doctor) =
                        crate::github::forge_doctor_from_store(connection, access, now)
                    {
                        notes.push(format!("{:?}: {}", doctor.kind, doctor.detail));
                    }
                    notes.push("憑證狀態未由 report 檢查（report 不持有 token）".to_owned());
                }
            }
        }
        if is_retracted {
            notes.push("owner 已沖銷 witness 自動列".to_owned());
        }
        report.follow_up_issues.push((
            intervention.id,
            record.map(|record| record.issue.clone()),
            verdict,
            (!notes.is_empty()).then(|| notes.join("；")),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::time::Duration;

    use thala_domain::forge::{ForgeObjectKey, ForgeResponseKind};
    use thala_domain::ids::{NonEmptyString, Seq};
    use thala_domain::intervention::{
        InterventionActionKind, InterventionKind, InterventionRecord, InterventionSourceKind,
    };
    use thala_domain::measurement::{CohortItemKey, TAXONOMY_REVISION};
    use thala_store::{facts, write};

    fn fixture() -> (
        tempfile::TempDir,
        thala_store::connection::StoreConnectionReceipt,
        CohortItemKey,
    ) {
        let root = tempfile::tempdir().unwrap();
        let store = thala_store::connection::open_path(&root.path().join("state.db")).unwrap();
        let record = write::record_intervention(
            &store,
            &InterventionRecord {
                id: String::new(),
                claim: None,
                freeze: None,
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind: InterventionKind::BreakGlass,
                source: InterventionSourceKind::MainAgentDeclared,
                actions: BTreeSet::from([InterventionActionKind::CliOnly]),
                detail: NonEmptyString::new("wait fixture").unwrap(),
                decision: None,
                op_id: None,
                signoff: None,
                detection_key: None,
                occurred_unix: 100,
                recorded_unix: 100,
                recorded_seq: Seq(0),
            },
            None,
        )
        .unwrap();
        let issue = CohortItemKey {
            repo: "owner/repo".into(),
            issue: "42".into(),
        };
        write::record_intervention_follow_up(&store, &record.id, &issue, 101).unwrap();
        (root, store, issue)
    }

    #[test]
    fn m5_report_follow_up_waits_for_worker_with_injected_clock() {
        let (root, store, _) = fixture();
        let path = root.path().join("state.db");
        let read = thala_store::connection::open_read_only(&path).unwrap();
        let elapsed = Cell::new(Duration::ZERO);
        super::refresh(
            &read,
            &path,
            2,
            || elapsed.get(),
            |duration| {
                elapsed.set(elapsed.get() + duration);
                let request = facts::load_forge_refresh_requests(&store, true)
                    .unwrap()
                    .pop()
                    .unwrap();
                write::reserve_forge_api_request(&store, 102, 100, 3_600).unwrap();
                write::record_forge_issue_response(
                    &store,
                    &ForgeObjectKey("issue:owner/repo#42".into()),
                    request.requested_seq,
                    0,
                    102,
                    100,
                    3_600,
                    &ForgeResponseKind::NotFound,
                    None,
                    None,
                )
                .unwrap();
                // Another object's pending work must not extend report's wait.
                write::request_follow_up_issue_refresh(
                    &store,
                    &CohortItemKey {
                        repo: "owner/repo".into(),
                        issue: "99".into(),
                    },
                )
                .unwrap();
            },
        )
        .unwrap();
        assert_eq!(elapsed.get(), Duration::from_secs(1));
        assert_eq!(facts::load_follow_up_issue_checks(&read).unwrap().len(), 1);
    }

    #[test]
    fn m5_report_follow_up_timeout_only_leaves_request_pending() {
        let (root, store, _) = fixture();
        let path = root.path().join("state.db");
        let read = thala_store::connection::open_read_only(&path).unwrap();
        let elapsed = Cell::new(Duration::ZERO);
        for wait_secs in [0, 2] {
            elapsed.set(Duration::ZERO);
            super::refresh(
                &read,
                &path,
                wait_secs,
                || elapsed.get(),
                |duration| {
                    elapsed.set(elapsed.get() + duration);
                },
            )
            .unwrap();
            assert_eq!(elapsed.get(), Duration::from_secs(wait_secs));
            assert_eq!(
                facts::load_forge_refresh_requests(&store, false)
                    .unwrap()
                    .len(),
                1
            );
            assert_eq!(
                facts::load_forge_refresh_requests(&store, true)
                    .unwrap()
                    .len(),
                1
            );
            assert!(facts::load_follow_up_issue_checks(&store)
                .unwrap()
                .is_empty());
        }
    }
}
