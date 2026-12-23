//! 依事實序號重建每日彙整。
use super::*;
use thala_domain::next_step::ProduceReason;
use thala_domain::projection::{
    DailyApiSpendView, DailyPolicyChangeView, DailyReassignmentView, DailySplitView,
    DailySummaryView, DailyUsageView,
};
use thala_domain::resource::FallbackTrace;
use thala_domain::scheduling::{SchedulingEventKind, SelectionReasonKind};

/// 目前最後配置的事實序號。
pub fn load_current_facts_seq(conn: &Connection) -> Result<Seq, StoreError> {
    let next: u64 = conn.query_row("SELECT next FROM sequence WHERE name = 'facts'", [], |r| {
        r.get(0)
    })?;
    Ok(Seq(next - 1))
}

/// 按終態時間與截止序號彙整已完成的 agent attempt。
pub fn load_daily_summary(
    conn: &Connection,
    start_unix: i64,
    end_unix: i64,
    as_of_seq: Seq,
) -> Result<DailySummaryView, StoreError> {
    let cutoff = i64::try_from(as_of_seq.0).map_err(|e| StoreError::InvalidData(e.to_string()))?;
    let mut usage = BTreeMap::<(String, String), DailyUsageView>::new();
    let mut spend = BTreeMap::<String, DailyApiSpendView>::new();
    let mut reassignments = DailyReassignmentView {
        after_failure: 0,
        slots_full: 0,
        reselected: 0,
        reason_unknown_attempts: 0,
    };
    let mut stmt = conn.prepare("SELECT u.agent_harness,u.agent_model,u.source,u.input_tokens,u.output_tokens,u.cache_read_tokens,u.cache_write_tokens,u.settled_units,u.overrun_units,u.cost_micros,a.profile,t.trace_json FROM job_usage u JOIN job_result_clock c ON c.job_id=u.job_id AND c.attempt=u.attempt LEFT JOIN job_api_reservations a ON a.job_id=u.job_id AND a.attempt=u.attempt LEFT JOIN job_selection_traces t ON t.job_id=u.job_id AND t.attempt=u.attempt WHERE c.terminal_unix>=?1 AND c.terminal_unix<?2 AND u.recorded_seq<=?3 AND NOT (u.agent_harness='local' AND u.agent_model='gate')")?;
    let mut rows = stmt.query(params![start_unix, end_unix, cutoff])?;
    while let Some(row) = rows.next()? {
        let harness: String = row.get(0)?;
        let model: String = row.get(1)?;
        let source: String = row.get(2)?;
        let entry = usage
            .entry((harness.clone(), model.clone()))
            .or_insert(DailyUsageView {
                harness,
                model,
                attempts: 0,
                unobserved_attempts: 0,
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
            });
        entry.attempts += 1;
        if source == "unobservable" {
            entry.unobserved_attempts += 1;
        } else {
            for (target, index) in [
                (&mut entry.input_tokens, 3),
                (&mut entry.output_tokens, 4),
                (&mut entry.cache_read_tokens, 5),
                (&mut entry.cache_write_tokens, 6),
            ] {
                *target = Some(target.unwrap_or(0) + row.get::<_, u64>(index)?);
            }
        }
        if let Some(profile) = row.get::<_, Option<String>>(10)? {
            let entry = spend.entry(profile.clone()).or_insert(DailyApiSpendView {
                profile,
                attempts: 0,
                settled_kilo_tokens: 0,
                overrun_kilo_tokens: 0,
                cost_micros: Some(0),
                cost_unknown_attempts: 0,
            });
            entry.attempts += 1;
            entry.settled_kilo_tokens += row.get::<_, u64>(7)?;
            entry.overrun_kilo_tokens += row.get::<_, u64>(8)?;
            let cost: Option<u64> = row.get(9)?;
            if cost.is_none() {
                entry.cost_unknown_attempts += 1;
            }
            entry.cost_micros = entry.cost_micros.zip(cost).map(|(a, b)| a + b);
        }
        let trace: Option<String> = row.get(11)?;
        let trace: Option<FallbackTrace> = trace.map(|s| serde_json::from_str(&s)).transpose()?;
        match trace.as_ref().and_then(|t| t.reason.as_ref()) {
            Some(ProduceReason::Reassign) => reassignments.after_failure += 1,
            None => reassignments.reason_unknown_attempts += 1,
            _ => {}
        }
        if trace.and_then(|t| t.scheduling).is_some_and(|s| {
            s.reasons.iter().any(|r| {
                matches!(
                    r.kind,
                    SelectionReasonKind::SubscriptionSlotsFull
                        | SelectionReasonKind::ProviderCapacityFull
                )
            })
        }) {
            reassignments.slots_full += 1;
        }
    }
    reassignments.reselected = conn.query_row("SELECT count(*) FROM scheduling_events WHERE kind='reselected' AND recorded_unix>=?1 AND recorded_unix<?2 AND recorded_seq<=?3", params![start_unix,end_unix,cutoff], |r| r.get(0))?;
    let splits = conn.query_row("SELECT count(*),count(DISTINCT parent_claim_id) FROM child_claim_spawns WHERE recorded_unix>=?1 AND recorded_unix<?2 AND recorded_seq<=?3", params![start_unix,end_unix,cutoff], |r| Ok(DailySplitView { child_claims: r.get(0)?, parent_claims: r.get(1)? }))?;
    let mut policy_at_start = None;
    let mut policy_changes = Vec::new();
    let mut stmt = conn.prepare("SELECT e.kind,v.revision,e.policy_digest,e.profile,e.recorded_seq,e.recorded_unix FROM scheduling_events e JOIN scheduling_policy_versions v ON v.policy_digest=e.policy_digest WHERE e.kind IN ('policy_activated','policy_deactivated') AND e.recorded_unix<?2 AND e.recorded_seq<=?3 ORDER BY e.recorded_seq")?;
    let mut rows = stmt.query(params![start_unix, end_unix, cutoff])?;
    while let Some(row) = rows.next()? {
        let kind: SchedulingEventKind =
            serde_json::from_value(serde_json::Value::String(row.get(0)?))?;
        let event = DailyPolicyChangeView {
            kind,
            revision: row.get(1)?,
            policy_digest: serde_json::from_value(serde_json::Value::String(row.get(2)?))?,
            profile: serde_json::from_value(serde_json::Value::String(row.get(3)?))?,
            recorded_seq: Seq(row.get(4)?),
            recorded_unix: row.get(5)?,
        };
        if i128::from(event.recorded_unix) < i128::from(start_unix) {
            policy_at_start = if kind == SchedulingEventKind::PolicyActivated {
                Some(event)
            } else {
                None
            };
        } else {
            policy_changes.push(event);
        }
    }
    Ok(DailySummaryView {
        start_unix,
        end_unix,
        as_of_seq,
        usage: usage.into_values().collect(),
        api_spend: spend.into_values().collect(),
        reassignments,
        splits,
        policy_at_start,
        policy_changes,
    })
}
