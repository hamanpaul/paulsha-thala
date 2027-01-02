//! 工作流程使用情形的唯讀統計。
use super::performance::empty_metric;
use super::*;
use thala_domain::projection::{
    FollowUpClaimsView, PerformanceMetricView, SameIssueStatsView, WorkflowClaimView,
    WorkflowIssueView, WorkflowStatsView, WorkflowUsageView,
};
use thala_domain::workflow::{default_workflow, TaskClass, WorkflowKind};

/// 連續這麼多張 claim 都用同一種流程時提示。
const SAME_WORKFLOW_RUN: usize = 20;
/// 同一個 issue 有這麼多張一般 claim 時，建議評估拆分流程。
const SPLIT_HINT_CLAIMS: u64 = 3;

const KINDS: [WorkflowKind; 6] = [
    WorkflowKind::SatisfyUntilDone,
    WorkflowKind::ClassifyChildren,
    WorkflowKind::MultiProducerIntegrate,
    WorkflowKind::GenerateSelect,
    WorkflowKind::CompareTournament,
    WorkflowKind::CrossValidation,
];

/// 每列一張 claim。任務類型取目前的 spec 版本。
/// 首次審查取各審查 stage 第一筆已接受的 evidence，plan 審查與兩兩比較不算。
/// 重工是同一個 build stage 第二次以後的有效產出，當機或逾時的重試不算。
/// 介入是回答受阻問題、裁定審查意見與修訂 spec（採納時由 Core 代記），加上登記的介入。
/// 最終核准、擇優與子 claim 授權是流程本來就有的步驟，不算。
const CLAIMS_SQL: &str = "
WITH reviews AS (
    SELECT claim_id, MIN(verdict = 'pass') AS passed FROM (
        SELECT e.claim_id, e.verdict, ROW_NUMBER() OVER (
            PARTITION BY e.claim_id, j.stage_id ORDER BY e.accepted_seq, e.evidence_id) AS rn
        FROM evidence e JOIN jobs j ON j.job_id = e.origin_job_id AND j.attempt = e.origin_attempt
        WHERE e.accepted = 1 AND e.producer_kind = 'reviewer'
          AND e.subject_kind IN ('candidate', 'ship_candidate'))
    WHERE rn = 1 GROUP BY claim_id
), builds AS (
    SELECT claim_id, SUM(n - 1) AS rework FROM (
        SELECT claim_id, stage_id, COUNT(*) AS n FROM jobs j
        WHERE persona = 'builder' AND EXISTS (
            SELECT 1 FROM job_results r WHERE r.job_id = j.job_id AND r.attempt = j.attempt
              AND r.outcome = 'completed' AND r.acceptance = 'applied')
        GROUP BY claim_id, stage_id)
    GROUP BY claim_id
), rulings AS (
    SELECT decision_id, claim_id FROM decisions
    WHERE kind = 'spec_adopted' OR (origin IN ('main_agent_cli', 'manual_recovery')
      AND kind IN ('blocked_resolved', 'finding_disposition_override'))
), steps AS (
    SELECT claim_id, COUNT(*) AS n FROM (
        SELECT claim_id FROM rulings
        UNION ALL
        SELECT claim_id FROM interventions i
        WHERE kind NOT IN
          ('submission', 'final_approval', 'spec_question_answer', 'unqualified_reapproval')
          AND NOT EXISTS (SELECT 1 FROM rulings d WHERE d.decision_id = i.decision_id)
          AND NOT EXISTS (SELECT 1 FROM intervention_retractions r
                          WHERE r.intervention_id = i.intervention_id))
    WHERE claim_id IS NOT NULL GROUP BY claim_id
), tokens AS (
    SELECT j.claim_id, SUM(u.input_tokens + u.output_tokens + u.cache_read_tokens
                           + u.cache_write_tokens) AS n
    FROM job_usage u JOIN jobs j ON j.job_id = u.job_id AND j.attempt = u.attempt
    WHERE u.source <> 'unobservable' GROUP BY j.claim_id
), ends AS (
    SELECT claim_id, MAX(at) AS at FROM (
        SELECT d.claim_id, k.decided_unix AS at FROM decisions d
          JOIN decision_clock k ON k.decision_id = d.decision_id
        UNION ALL
        SELECT j.claim_id, k.terminal_unix FROM jobs j
          JOIN job_result_clock k ON k.job_id = j.job_id AND k.attempt = j.attempt)
    GROUP BY claim_id
), reasons AS (
    SELECT claim_id, json_extract(detail, '$.workflow_reason') AS reason, MIN(recorded_seq)
    FROM interventions WHERE kind = 'submission' AND json_valid(detail)
      AND json_extract(detail, '$.workflow_reason') IS NOT NULL
    GROUP BY claim_id
)
SELECT c.claim_id, c.repo, c.issue_ref, c.parent_claim_id IS NOT NULL, w.kind,
       json_extract(s.content_json, '$.jev_fields.task_class'), c.closure_kind, k.submitted_unix,
       reviews.passed, COALESCE(builds.rework, 0), COALESCE(steps.n, 0), tokens.n, ends.at,
       reasons.reason,
       EXISTS (SELECT 1 FROM claims p WHERE p.repo = c.repo AND p.issue_ref = c.issue_ref
               AND p.created_seq < c.created_seq),
       EXISTS (SELECT 1 FROM jobs j WHERE j.claim_id = c.claim_id
               AND json_extract(j.input_manifest_json, '$.memory_bundle') IS NOT NULL)
FROM claims c
JOIN workflows w ON w.workflow_identity = c.workflow_identity
JOIN specs s ON s.spec_id = c.spec_id AND s.version = c.spec_version
JOIN claim_clock k ON k.claim_id = c.claim_id
LEFT JOIN reviews ON reviews.claim_id = c.claim_id
LEFT JOIN builds ON builds.claim_id = c.claim_id
LEFT JOIN steps ON steps.claim_id = c.claim_id
LEFT JOIN tokens ON tokens.claim_id = c.claim_id
LEFT JOIN ends ON ends.claim_id = c.claim_id
LEFT JOIN reasons ON reasons.claim_id = c.claim_id
WHERE (?1 IS NULL OR c.repo = ?1)
  AND (?2 IS NULL OR k.submitted_unix >= ?2) AND (?3 IS NULL OR k.submitted_unix < ?3)
ORDER BY c.created_seq, c.claim_id";

const USAGE_SQL: &str = "
SELECT u.usage, COUNT(*) FROM memory_usage u
JOIN jobs j ON j.job_id = u.job_id AND j.attempt = u.attempt
JOIN claims c ON c.claim_id = j.claim_id
JOIN claim_clock k ON k.claim_id = c.claim_id
WHERE (?1 IS NULL OR c.repo = ?1)
  AND (?2 IS NULL OR k.submitted_unix >= ?2) AND (?3 IS NULL OR k.submitted_unix < ?3)
GROUP BY u.usage";

fn count_first_review(metric: &mut PerformanceMetricView, passed: Option<bool>) {
    match passed {
        Some(passed) => {
            metric.denominator += 1;
            metric.numerator += u64::from(passed);
        }
        None => metric.missing += 1,
    }
}

fn median(mut values: Vec<u64>) -> Option<u64> {
    values.sort_unstable();
    let middle = values.len() / 2;
    match values.len() {
        0 => None,
        n if n % 2 == 1 => Some(values[middle]),
        _ => Some((values[middle - 1] + values[middle]) / 2),
    }
}

/// 統計期間內送件的 claim，期間以送件時間計，含 `start_unix`、不含 `end_unix`。
pub fn load_workflow_stats(
    conn: &Connection,
    repo: Option<&str>,
    start_unix: Option<i64>,
    end_unix: Option<i64>,
) -> Result<WorkflowStatsView, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let as_of_seq = load_current_facts_seq(&tx)?;
    let mut usage = BTreeMap::from(KINDS.map(|kind| {
        let view = WorkflowUsageView {
            workflow: kind,
            claims: 0,
            by_task_class: 0,
            by_reason: 0,
            from_split: 0,
            unrecorded: 0,
            missed: 0,
            closed: 0,
            first_review_pass: empty_metric(),
            rework: 0,
            interventions: 0,
            median_tokens: None,
            median_elapsed_secs: None,
        };
        (kind, (view, Vec::new(), Vec::new()))
    }));
    let follow_ups = FollowUpClaimsView {
        closed: 0,
        first_review_pass: empty_metric(),
        rework: 0,
    };
    let mut same_issue = SameIssueStatsView {
        with_experience: follow_ups.clone(),
        without_experience: follow_ups,
        usage: BTreeMap::new(),
    };
    let mut issues = BTreeMap::<(String, String), (WorkflowIssueView, u64)>::new();
    let mut claims = Vec::new();
    {
        let mut stmt = tx.prepare(CLAIMS_SQL)?;
        let mut rows = stmt.query(params![repo, start_unix, end_unix])?;
        while let Some(row) = rows.next()? {
            let workflow: WorkflowKind = decode_name(row.get(4)?)?;
            let task_class: Option<TaskClass> = row
                .get::<_, Option<String>>(5)?
                .map(decode_name)
                .transpose()?;
            let closure: Option<String> = row.get(6)?;
            let submitted_unix: u64 = row.get(7)?;
            let claim = WorkflowClaimView {
                claim: row.get::<_, String>(0)?.into(),
                repo: row.get::<_, String>(1)?.into(),
                issue: row.get(2)?,
                workflow,
                task_class,
                from_split: row.get(3)?,
                reason: row.get(13)?,
                closure,
                submitted_unix,
            };
            if let Some((expected, ..)) = task_class
                .map(default_workflow)
                .filter(|expected| *expected != workflow)
                .and_then(|expected| usage.get_mut(&expected))
            {
                expected.missed += 1;
            }
            if let Some((entry, tokens, elapsed)) = usage.get_mut(&workflow) {
                entry.claims += 1;
                *if claim.from_split {
                    &mut entry.from_split
                } else if claim.reason.is_some() {
                    &mut entry.by_reason
                } else if task_class.map(default_workflow) == Some(workflow) {
                    &mut entry.by_task_class
                } else {
                    &mut entry.unrecorded
                } += 1;
                if claim.closure.is_some() {
                    entry.closed += 1;
                    let passed: Option<bool> = row.get(8)?;
                    count_first_review(&mut entry.first_review_pass, passed);
                    // 兩兩比較的兩個方案由同一個 stage 依序產出，第二個不是重工。
                    let alternative = u64::from(workflow == WorkflowKind::CompareTournament);
                    let rework = row.get::<_, u64>(9)?.saturating_sub(alternative);
                    entry.rework += rework;
                    if row.get(14)? && !claim.from_split {
                        let follow_ups = if row.get(15)? {
                            &mut same_issue.with_experience
                        } else {
                            &mut same_issue.without_experience
                        };
                        follow_ups.closed += 1;
                        follow_ups.rework += rework;
                        count_first_review(&mut follow_ups.first_review_pass, passed);
                    }
                    entry.interventions += row.get::<_, u64>(10)?;
                    tokens.extend(row.get::<_, Option<u64>>(11)?);
                    elapsed.extend(
                        row.get::<_, Option<u64>>(12)?
                            .map(|end| end.saturating_sub(submitted_unix)),
                    );
                }
            }
            if let Some(issue) = &claim.issue {
                let (view, normal) = issues
                    .entry((claim.repo.as_ref().to_owned(), issue.clone()))
                    .or_insert_with(|| {
                        let view = WorkflowIssueView {
                            repo: claim.repo.clone(),
                            issue: issue.clone(),
                            claims: 0,
                            workflows: BTreeMap::new(),
                            consider_split: false,
                        };
                        (view, 0)
                    });
                view.claims += 1;
                *view.workflows.entry(workflow).or_default() += 1;
                // 撤回後重送只算一張，子 claim 已經是拆分的結果。
                *normal += u64::from(
                    workflow == WorkflowKind::SatisfyUntilDone
                        && !claim.from_split
                        && claim.closure.as_deref() != Some("reject"),
                );
                view.consider_split = *normal >= SPLIT_HINT_CLAIMS;
            }
            claims.push(claim);
        }
        // 升級後、資料庫還沒更新前也能查，這時還沒有使用回報。
        let version: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version >= 9 {
            let mut stmt = tx.prepare(USAGE_SQL)?;
            let mut rows = stmt.query(params![repo, start_unix, end_unix])?;
            while let Some(row) = rows.next()? {
                same_issue
                    .usage
                    .insert(decode_name(row.get(0)?)?, row.get(1)?);
            }
        }
    }
    tx.commit()?;
    let recent: Vec<_> = claims
        .iter()
        .rev()
        .filter(|claim| !claim.from_split)
        .take(SAME_WORKFLOW_RUN)
        .map(|claim| claim.workflow)
        .collect();
    let same_workflow = recent
        .first()
        .filter(|first| {
            recent.len() == SAME_WORKFLOW_RUN && recent.iter().all(|kind| kind == *first)
        })
        .copied();
    Ok(WorkflowStatsView {
        as_of_seq,
        same_workflow,
        workflows: KINDS
            .iter()
            .filter_map(|kind| usage.remove(kind))
            .map(|(mut view, tokens, elapsed)| {
                view.median_tokens = median(tokens);
                view.median_elapsed_secs = median(elapsed);
                view
            })
            .collect(),
        same_issue,
        issues: issues.into_values().map(|(view, _)| view).collect(),
        claims,
    })
}

fn decode_name<T: DeserializeOwned>(name: String) -> Result<T, StoreError> {
    Ok(serde_json::from_value(serde_json::Value::String(name))?)
}
