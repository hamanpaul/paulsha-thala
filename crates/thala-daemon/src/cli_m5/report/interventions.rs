//! §6.5、§7.1：未歸屬 break-glass 只列不計、X3 照判、readiness 以事件計。

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use thala_domain::intervention::{
    break_glass_events, violates_direct_rescue, FollowUpIssueVerdict,
};
use thala_domain::measurement::{
    unattributed_break_glass, CohortReportView, MeasurementFreezeRecord,
};
use thala_store::facts::{
    load_intervention_follow_ups, load_intervention_retractions, load_interventions,
};

use crate::cli::CliError;

/// 依本次凍結的介入列填入未歸屬區、X3 違規與 readiness 事件數；follow-up 判定取自
/// `report.follow_up_issues`（須先跑 `follow_up::populate`）。claim=None 的列不進任何 item。
pub(super) fn populate(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    report: &mut CohortReportView,
) -> Result<(), CliError> {
    let rows: Vec<_> = load_interventions(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .filter(|record| record.freeze == Some(freeze.freeze_digest))
        .collect();
    let retracted: BTreeSet<_> = load_intervention_retractions(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .map(|record| record.intervention)
        .collect();
    let follow_ups = load_intervention_follow_ups(connection).map_err(|_| CliError::Store)?;
    let verdicts: BTreeMap<String, FollowUpIssueVerdict> = report
        .follow_up_issues
        .iter()
        .map(|(id, _, verdict, _)| (id.clone(), *verdict))
        .collect();
    let mut unattributed = unattributed_break_glass(&rows, &retracted, &follow_ups, &verdicts);
    unattributed.sort_by(|left, right| left.intervention.cmp(&right.intervention));
    report.unattributed_non_direct =
        u32::try_from(unattributed.iter().filter(|view| !view.direct).count())
            .map_err(|_| CliError::Store)?;
    report.unattributed_break_glass = unattributed;
    let mut violations: Vec<_> = rows
        .iter()
        .filter(|record| violates_direct_rescue(record, &retracted))
        .map(|record| record.id.clone())
        .collect();
    violations.sort_unstable();
    report.direct_rescue_violations = violations;
    report.break_glass_events = u32::try_from(
        break_glass_events(&rows, &retracted, freeze.break_glass_event_gap_secs).len(),
    )
    .map_err(|_| CliError::Store)?;
    Ok(())
}

/// readiness 失敗＝事件數達凍結閾值；JSON 由讀者以 `break_glass_events` 與閾值判讀。
pub(super) fn readiness_line(report: &CohortReportView, threshold: u32) -> Option<String> {
    (report.break_glass_events >= threshold).then(|| {
        format!(
            "self-host readiness: FAIL events={} threshold={threshold}",
            report.break_glass_events
        )
    })
}
