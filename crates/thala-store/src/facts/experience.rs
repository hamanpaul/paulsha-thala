//! 同一個 issue 較早的 claim 留下的經驗，以及附給 job 的內容與使用回報。
use super::*;
use thala_domain::evidence::FindingDisposition;
use thala_domain::experience::{ExperienceKind, ExperienceRecord, ExperienceUsageKind};
use thala_domain::job::BuilderBlockerRecord;

/// 先前的目標只取開頭，其餘篇幅留給 builder 的說明。
const GOAL_CHARS: usize = 150;

const EARLIER: &str = "(SELECT o.claim_id FROM claims o JOIN claims c ON c.claim_id = ?1
    AND o.repo = c.repo AND o.issue_ref = c.issue_ref AND o.created_seq < c.created_seq)";

/// 同 repo、同 issue 較早送出的 claim 留下的全部經驗，還沒有挑選。沒有填 issue 的 claim 不會有。
/// `scrub` 遮蔽文字中的憑證，在截短之前執行，避免留下前半段。
pub fn load_issue_experience(
    conn: &Connection,
    claim: &ClaimId,
    scrub: impl Fn(&str) -> String,
) -> Result<Vec<ExperienceRecord>, StoreError> {
    let mut records = Vec::new();
    let mut push = |kind, claim: &ClaimId, source: &str, text: String, seq| {
        records.push(ExperienceRecord {
            kind,
            claim: claim.clone(),
            source: source.to_owned(),
            text: scrub(&text),
            seq,
        });
    };

    // 同一筆意見只看最後一次處置。
    let mut dispositions = BTreeMap::new();
    for decision in query_earlier(
        conn,
        claim,
        &format!(
            "SELECT decision_id, claim_id, kind, content_json, created_seq FROM decisions
         WHERE claim_id IN {EARLIER} AND kind IN ('reject', 'finding_disposition_override')
         ORDER BY created_seq, decision_id"
        ),
        read_decision,
    )? {
        let owner = decision.claim.clone().unwrap_or_else(|| claim.clone());
        if let DecisionKind::ConflictResolutionRejected { reason, .. } = &decision.kind {
            let text = format!("駁回衝突解法：{}", reason.as_str());
            push(
                ExperienceKind::Ruling,
                &owner,
                decision.id.as_ref(),
                text,
                decision.seq,
            );
        } else if let Some((evidence, finding, _)) = decision.kind.finding_disposition() {
            dispositions.insert(
                (evidence.clone(), finding.to_owned()),
                (owner, decision.clone()),
            );
        }
    }
    let mut dismissed = BTreeSet::new();
    for ((evidence, finding), (owner, decision)) in dispositions {
        let note = match &decision.kind {
            DecisionKind::FindingRuling(ruling) => Some(&ruling.note),
            DecisionKind::FindingDispositionOverride {
                disposition: FindingDisposition::Dismissed { reason },
                ..
            } => Some(reason),
            _ => None,
        };
        if let Some(note) = note {
            let text = format!("{}（原意見：{finding}）", note.as_str());
            push(
                ExperienceKind::Ruling,
                &owner,
                decision.id.as_ref(),
                text,
                decision.seq,
            );
        }
        if let Some((_, _, FindingDisposition::Dismissed { .. })) =
            decision.kind.finding_disposition()
        {
            dismissed.insert((evidence, finding));
        }
    }

    for (owner, id, findings, seq) in query_earlier(
        conn,
        claim,
        &format!(
            "SELECT claim_id, evidence_id, findings_json, created_seq FROM evidence
         WHERE claim_id IN {EARLIER} AND accepted = 1
           AND producer_kind = 'reviewer' AND verdict = 'fail'"
        ),
        |row| {
            let findings: Vec<thala_domain::evidence::Finding> = decode(&text_column(row, 2)?)?;
            Ok((
                owner(row)?,
                row.get::<_, String>(1)?,
                findings,
                seq(row.get(3)?)?,
            ))
        },
    )? {
        for finding in findings {
            if !matches!(finding.disposition, FindingDisposition::Dismissed { .. })
                && !dismissed.contains(&(EvidenceId::from(id.as_str()), finding.id.clone()))
            {
                push(ExperienceKind::Finding, &owner, &id, finding.id, seq);
            }
        }
    }

    for (owner, job, blocker, seq) in query_earlier(
        conn,
        claim,
        &format!(
            "SELECT j.claim_id, j.job_id || '@' || j.attempt,
                json_extract(r.payload_json, '$.blocker'), r.result_seq
         FROM jobs j JOIN job_results r ON r.job_id = j.job_id AND r.attempt = j.attempt
         WHERE j.claim_id IN {EARLIER} AND j.persona = 'builder' AND r.outcome = 'completed'
           AND r.acceptance = 'applied' AND json_type(r.payload_json, '$.blocker') = 'object'"
        ),
        |row| {
            let blocker: BuilderBlockerRecord = decode(&text_column(row, 2)?)?;
            Ok((
                owner(row)?,
                row.get::<_, String>(1)?,
                blocker,
                seq(row.get(3)?)?,
            ))
        },
    )? {
        let text = format!(
            "{}（對應的意見：{}）",
            blocker.reason.as_str(),
            blocker.finding
        );
        push(ExperienceKind::Blocker, &owner, &job, text, seq);
    }

    for (owner, reason, commit, goal, summary, seq) in query_earlier(
        conn,
        claim,
        &format!(
            "SELECT c.claim_id, json_extract(c.closure_json, '$.reason'),
                json_extract(c.closure_json, '$.done.merge_commit'),
                json_extract(s.content_json, '$.goal'),
                (SELECT json_extract(r.payload_json, '$.summary')
                 FROM jobs j JOIN job_results r ON r.job_id = j.job_id AND r.attempt = j.attempt
                 WHERE j.claim_id = c.claim_id AND j.persona = 'builder'
                   AND r.outcome = 'completed' AND r.acceptance = 'applied'
                   AND json_type(r.payload_json, '$.summary') = 'text'
                 ORDER BY r.result_seq DESC LIMIT 1),
                c.closure_seq
         FROM claims c JOIN specs s ON s.spec_id = c.spec_id AND s.version = c.spec_version
         WHERE c.claim_id IN {EARLIER} AND c.closure_kind IS NOT NULL"
        ),
        |row| {
            Ok((
                owner(row)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                row.get::<_, Option<String>>(4)?,
                seq(row.get(5)?)?,
            ))
        },
    )? {
        if let Some(reason) = reason {
            push(
                ExperienceKind::Withdrawn,
                &owner,
                owner.as_ref(),
                reason,
                seq,
            );
        } else if let Some(commit) = commit {
            let goal: String = scrub(&goal).chars().take(GOAL_CHARS).collect();
            let text = format!(
                "目標：{goal}\n做法：{}",
                summary.as_deref().unwrap_or("沒有說明")
            );
            push(ExperienceKind::Merged, &owner, &commit, text, seq);
        }
    }
    Ok(records)
}

fn owner(row: &Row<'_>) -> Result<ClaimId, StoreError> {
    Ok(ClaimId::from(row.get::<_, String>(0)?))
}

fn query_earlier<T>(
    conn: &Connection,
    claim: &ClaimId,
    sql: &str,
    read: impl Fn(&Row<'_>) -> Result<T, StoreError>,
) -> Result<Vec<T>, StoreError> {
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query([claim.as_ref()])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        items.push(read(row)?);
    }
    Ok(items)
}

/// 附給 job 的內容。沒有這份紀錄時回傳 `None`。
pub fn load_memory_bundle(
    conn: &Connection,
    digest: &Digest,
) -> Result<Option<Vec<ExperienceRecord>>, StoreError> {
    conn.query_row(
        "SELECT body_json FROM memory_bundles WHERE digest = ?1",
        [digest.to_string()],
        |row| row.get::<_, String>(0),
    )
    .optional()?
    .map(|body| decode(&body))
    .transpose()
}

/// agent 回報的使用情形，鍵是第幾筆。
pub fn load_memory_usage(
    conn: &Connection,
    job: &JobRef,
) -> Result<BTreeMap<u32, ExperienceUsageKind>, StoreError> {
    let mut statement =
        conn.prepare("SELECT item, usage FROM memory_usage WHERE job_id = ?1 AND attempt = ?2")?;
    let mut rows = statement.query(params![job.job.as_ref(), job.attempt])?;
    let mut usage = BTreeMap::new();
    while let Some(row) = rows.next()? {
        usage.insert(row.get(0)?, decode_quoted(&text_column(row, 1)?)?);
    }
    Ok(usage)
}
