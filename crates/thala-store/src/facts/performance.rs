//! 模型表現的唯讀事實快照。
use super::*;
use thala_domain::projection::{
    ModelPerformanceView, PerformanceMetricView, PerformanceSummaryView,
};

pub(super) fn empty_metric() -> PerformanceMetricView {
    PerformanceMetricView {
        numerator: 0,
        denominator: 0,
        missing: 0,
    }
}

/// 在同一讀取交易內統計所有已啟動模型。
pub fn load_model_performance(conn: &Connection) -> Result<PerformanceSummaryView, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let as_of_seq = load_current_facts_seq(&tx)?;
    let unattributed_candidates = tx.query_row("SELECT COUNT(*) FROM candidates WHERE accepted_seq IS NOT NULL AND accepted_job_id IS NULL", [], |r| r.get(0))?;
    let mut models = BTreeMap::<(String, String), ModelPerformanceView>::new();
    {
        let mut stmt = tx.prepare("SELECT j.agent_harness,j.agent_model,j.persona, r.has_result, r.planner_output, (j.job_id,j.attempt) IN (SELECT accepted_job_id,accepted_attempt FROM candidates WHERE accepted_seq IS NOT NULL AND accepted_job_id IS NOT NULL), (j.job_id,j.attempt) IN (SELECT origin_job_id,origin_attempt FROM evidence WHERE accepted=1) FROM jobs j LEFT JOIN (SELECT job_id,attempt,1 AS has_result,MAX(outcome='completed' AND acceptance='applied') AS planner_output FROM job_results GROUP BY job_id,attempt) r ON r.job_id=j.job_id AND r.attempt=j.attempt WHERE j.state<>'ready' AND NOT (j.agent_harness=?1 AND j.agent_model=?2)")?;
        let local = AgentModel::local_gate();
        let mut rows = stmt.query(params![local.harness, local.model])?;
        while let Some(row) = rows.next()? {
            let harness: String = row.get(0)?;
            let model: String = row.get(1)?;
            let persona: String = row.get(2)?;
            let has_result: Option<u64> = row.get(3)?;
            let entry = models
                .entry((harness, model))
                .or_insert_with_key(|(harness, model)| ModelPerformanceView {
                    harness: harness.clone(),
                    model: model.clone(),
                    planner_progress: empty_metric(),
                    builder_progress: empty_metric(),
                    reviewer_progress: empty_metric(),
                    first_gate_pass: empty_metric(),
                    review_findings: empty_metric(),
                });
            let (metric, produced) = match persona.as_str() {
                "planner" => (
                    &mut entry.planner_progress,
                    row.get::<_, Option<bool>>(4)?.unwrap_or(false),
                ),
                "builder" => (&mut entry.builder_progress, row.get(5)?),
                "reviewer" => (&mut entry.reviewer_progress, row.get(6)?),
                _ => continue,
            };
            if has_result.is_some() {
                metric.denominator += 1;
                if produced {
                    metric.numerator += 1;
                }
            } else {
                metric.missing += 1;
            }
        }
    }
    {
        // 依 candidate 和 gate 或審查 stage 取第一筆。排序只攜帶列號，
        // 選定後才讀取該筆審查的 findings，後續紀錄的 JSON 仍不參與統計。
        // 兩側 ID 都來自 TEXT 欄位。右側的一元 + 保留值，移除欄位的型別親和性，
        // 讓 SQLite 能為左側 CASE 的結果建立暫時索引，避免逐一掃描全部統計。
        let mut stmt = tx.prepare(
            "WITH relevant AS (
                SELECT CASE WHEN e.subject_kind='candidate' THEN e.subject_id
                            ELSE s.source_candidate_id END AS candidate_id,
                       e.producer_kind, e.gate_identity, e.verdict, e.accepted_seq,
                       j.stage_id, e.evidence_id, e.rowid AS evidence_row
                FROM evidence e
                LEFT JOIN ship_candidates s
                  ON e.subject_kind='ship_candidate' AND s.ship_candidate_id=e.subject_id
                JOIN jobs j ON j.job_id=e.origin_job_id AND j.attempt=e.origin_attempt
                WHERE e.accepted=1 AND e.subject_kind IN ('candidate','ship_candidate')
             ), ranked AS (
                SELECT *, ROW_NUMBER() OVER (
                    PARTITION BY candidate_id, producer_kind,
                                 CASE WHEN producer_kind='gate' THEN gate_identity ELSE stage_id END
                    ORDER BY accepted_seq, evidence_id
                ) AS rn FROM relevant
             ), grouped AS (
                SELECT candidate_id,
                       SUM(CASE WHEN producer_kind='gate' THEN 1 ELSE 0 END) AS gates,
                       SUM(CASE WHEN producer_kind='gate' AND verdict<>'pass' THEN 1 ELSE 0 END) AS failed,
                       SUM(CASE WHEN producer_kind='reviewer' THEN 1 ELSE 0 END) AS reviews,
                       SUM(CASE WHEN producer_kind='reviewer' THEN (
                           SELECT json_array_length(e.findings_json)
                           FROM evidence e WHERE e.rowid=ranked.evidence_row
                       ) ELSE 0 END) AS findings
                FROM ranked WHERE rn=1 GROUP BY candidate_id
             )
             SELECT j.agent_harness, j.agent_model, COALESCE(g.gates,0), COALESCE(g.failed,0),
                    COALESCE(g.reviews,0), COALESCE(g.findings,0)
             FROM candidates c
             JOIN jobs j ON j.job_id=c.accepted_job_id AND j.attempt=c.accepted_attempt
             LEFT JOIN grouped g ON g.candidate_id=+c.candidate_id
             WHERE c.accepted_seq IS NOT NULL AND j.state<>'ready' AND j.persona='builder'",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let key = (row.get::<_, String>(0)?, row.get::<_, String>(1)?);
            if let Some(entry) = models.get_mut(&key) {
                let gates: u64 = row.get(2)?;
                let failed: u64 = row.get(3)?;
                let reviews: u64 = row.get(4)?;
                let findings: u64 = row.get(5)?;
                if gates == 0 {
                    entry.first_gate_pass.missing += 1;
                } else {
                    entry.first_gate_pass.denominator += 1;
                    if failed == 0 {
                        entry.first_gate_pass.numerator += 1;
                    }
                }
                if reviews == 0 {
                    entry.review_findings.missing += 1;
                } else {
                    entry.review_findings.denominator += 1;
                    entry.review_findings.numerator += findings;
                }
            }
        }
    }
    tx.commit()?;
    Ok(PerformanceSummaryView {
        as_of_seq,
        unattributed_candidates,
        models: models.into_values().collect(),
    })
}
