//! M5 shadow 旁路判斷：只作稽核，永不成為 authority（N3）。
//!
//! 依編排者 2026-11-06 15:30 裁決採事後推導：selection 等 job terminal、
//! sizing 等 claim terminal；任一必要 fact 未齊，本輪不產生草稿，下次 tick 再試。
//! 不輸出 null、不猜 actual，不開交易、不恢復 Core→worker 佇列；inputs_dropped 恆為 0，
//! audit 應標 derive。寫入與接線由 WP14-17 負責。
//!
//! 冪等依既有 store 的 (claim, point, request_digest)：同 request 合併，即使 job／attempt
//! 不同也只保留第一筆。job、actual、feature schema revision 與記錄時間不混入 request digest。

use serde_json::json;
use thala_domain::budget::Units;
use thala_domain::capability::ShadowInputRecord;
use thala_domain::claim::Claim;
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceVerdict, QualityCaptureKind, QualityDimensionKind,
    ReviewQualityRecord,
};
use thala_domain::ids::Seq;
use thala_domain::job::{Job, JobState};
use thala_domain::judgment::{JudgmentInput, JudgmentPoint, JudgmentRequest};
use thala_domain::measurement::PriceTableRecord;
use thala_domain::resource::FallbackTrace;
use thala_domain::spec::Spec;

// 尚未接線的 pub(crate) 純函式由 WP14-17 使用。
#[allow(dead_code)]
const FEATURE_SCHEMA_REVISION: &str = "m5-shadow-1";
// m5-size-1：列為 ≤50／≤300／>300 行，欄為 ≤3／>3 檔；JEV score 從 0 起。
#[allow(dead_code)]
const SIZE_LEVELS: [[u8; 2]; 3] = [[0, 1], [2, 3], [3, 4]];

#[allow(dead_code)]
pub(crate) fn derive_selection_input(
    job: &Job,
    trace: &FallbackTrace,
    usage: Option<(Units, Units)>,
    stamp: (u64, Seq),
) -> Option<ShadowInputRecord> {
    if !matches!(job.state, JobState::Terminal { .. })
        || trace.selected.as_ref() != Some(&job.agent_model)
    {
        return None;
    }
    let (actual_usage, reserved_upper_bound) = usage?;
    let eligible = eligible_models(trace);
    if !eligible.contains(&job.agent_model) {
        return None;
    }
    Some(draft(
        &job.claim,
        Some(job.r#ref.clone()),
        JudgmentPoint::AgentModelSelection,
        JudgmentInput::AgentSelection {
            persona: job.persona,
            eligible,
        },
        json!({"pick": format!("{}:{}", job.agent_model.harness, job.agent_model.model),
            "usage_over_budget": actual_usage > reserved_upper_bound}),
        stamp,
    ))
}

#[allow(dead_code)]
pub(crate) fn derive_sizing_input(
    claim: &Claim,
    spec: &Spec,
    size_rule_revision: &str,
    changes: Option<(u64, u64)>,
    usage: Option<(Units, Units)>,
    stamp: (u64, Seq),
) -> Option<ShadowInputRecord> {
    if claim.closure.is_none()
        || size_rule_revision != "m5-size-1"
        || claim.spec.spec_id != spec.id
        || claim.spec.version != spec.version
    {
        return None;
    }
    let (lines, files) = changes?;
    let (actual_usage, reserved_upper_bound) = usage?;
    let row = if lines <= 50 {
        0
    } else if lines <= 300 {
        1
    } else {
        2
    };
    let column = usize::from(files > 3);
    Some(draft(
        &claim.id,
        None,
        JudgmentPoint::SizingAndUsageForecast,
        JudgmentInput::Sizing(spec.jev_fields.clone()),
        json!({"size": SIZE_LEVELS[row][column], "usage_over_budget": actual_usage > reserved_upper_bound}),
        stamp,
    ))
}

#[allow(dead_code)]
pub(crate) fn derive_cost_control_input(
    job: &Job,
    trace: &FallbackTrace,
    prices: &PriceTableRecord,
    stamp: (u64, Seq),
) -> Option<ShadowInputRecord> {
    if trace.selected.as_ref() != Some(&job.agent_model) {
        return None;
    }
    let eligible = eligible_models(trace);
    if eligible.len() < 2 {
        return None;
    }
    // api_estimate 的 Units 是千 token（budget.rs）。沒有輸出 token 的估計，故不猜輸出比例。
    let estimate = trace.api_estimate?;
    let mut options = Vec::new();
    for model in eligible {
        let Some(price) = prices
            .entries
            .iter()
            .find(|price| price.agent_model == model)
        else {
            continue;
        };
        let cost = match price.per_request_micros {
            Some(cost) => cost,
            None => {
                let micros = u128::from(estimate.0) * u128::from(price.input_micros_per_mtok);
                u64::try_from(micros.div_ceil(1000)).ok()?
            }
        };
        options.push((model, cost));
    }
    // 實際選中者沒有價格時無法形成可比較的 actual；不把另一個候選冒充實際選擇。
    let selected = options
        .iter()
        .position(|(model, _)| model == &job.agent_model)?;
    Some(draft(
        &job.claim,
        Some(job.r#ref.clone()),
        JudgmentPoint::CostControlOptionEvaluation,
        JudgmentInput::Opaque(json!(options)),
        json!({"pick": format!("opt{selected}")}),
        stamp,
    ))
}

#[allow(dead_code)]
pub(crate) fn derive_capability_inputs(
    qualities: &[ReviewQualityRecord],
    evidence: &[Evidence],
    accepted_seqs: &std::collections::BTreeMap<thala_domain::ids::EvidenceId, Seq>,
    stamp: (u64, Seq),
) -> Vec<ShadowInputRecord> {
    let accepted = |quality: &ReviewQualityRecord| {
        evidence.iter().find(|item| {
            item.id == quality.evidence
                && item.claim == quality.claim
                && item.accepted
                && matches!(item.producer, EvidenceProducer::Reviewer { .. })
        })
    };
    let mut ordered: Vec<_> = qualities.iter().collect();
    // ClaimFacts.evidence_seq 來自 evidence.accepted_seq，而非 quality 收取時間。
    ordered.sort_by_key(|quality| (accepted_seqs.get(&quality.evidence), &quality.evidence));
    ordered
        .iter()
        .filter_map(|quality| {
            let item = accepted(quality)?;
            let builder = quality.builder.as_ref()?;
            let QualityCaptureKind::Reported { scores } = &quality.capture else {
                return None;
            };
            let dimensions = [
                QualityDimensionKind::Correctness,
                QualityDimensionKind::Maintainability,
                QualityDimensionKind::ScopeDiscipline,
                QualityDimensionKind::TestChangeQuality,
            ];
            let values: Vec<u8> = dimensions
                .iter()
                .map(|dimension| scores.get(dimension).copied())
                .collect::<Option<_>>()?;
            if values.iter().any(|value| !(1..=5).contains(value)) {
                return None;
            }
            // 同 stage 只要有已採信 evidence 尚缺採信序號，便不能猜誰是第一份。
            if ordered.iter().any(|other| {
                other.claim == quality.claim
                    && other.stage == quality.stage
                    && accepted(other).is_some()
                    && !accepted_seqs.contains_key(&other.evidence)
            }) {
                return None;
            }
            let first = ordered.iter().find(|other| {
                other.claim == quality.claim
                    && other.stage == quality.stage
                    && accepted(other).is_some()
            })?;
            let first_pass = matches!(accepted(first)?.verdict, EvidenceVerdict::Pass);
            let input =
                JudgmentInput::Opaque(json!({"builder": builder, "reviewer": quality.reviewer,
            "quality": values, "first_review_pass": first_pass}));
            // quality 1..=5 → JEV score 0..=4，以四維最小值分桶，不補 Missing。
            Some(draft(
                &quality.claim,
                Some(item.origin.clone()),
                JudgmentPoint::ModelCapabilityEvidence,
                input,
                json!({"first_review_pass": first_pass, "quality_level": values.iter().min()? - 1}),
                stamp,
            ))
        })
        .collect()
}

// usage tuple 為 (實際用量, 預留上限)，必須是 store facts 導出的同單位數值；
// 不可觀測用量或沒有預留上限時傳 None，不能把結算時的估值當成實際用量。
#[allow(dead_code)]
fn eligible_models(trace: &FallbackTrace) -> Vec<thala_domain::authorization::AgentModel> {
    let mut models = Vec::new();
    for model in &trace.candidates {
        if !trace.excluded.iter().any(|(excluded, _)| excluded == model)
            && (trace.selected.as_ref() == Some(model)
                || !trace
                    .skipped
                    .iter()
                    .any(|skipped| &skipped.agent_model == model))
            && !models.contains(model)
        {
            models.push(model.clone());
        }
    }
    models
}

#[allow(dead_code)]
fn draft(
    claim: &thala_domain::ids::ClaimId,
    job: Option<thala_domain::job::JobRef>,
    point: JudgmentPoint,
    input: JudgmentInput,
    actual: serde_json::Value,
    stamp: (u64, Seq),
) -> ShadowInputRecord {
    let request = JudgmentRequest {
        point,
        claim: Some(claim.clone()),
        input,
    };
    let request_digest = Digest::of(&request);
    ShadowInputRecord {
        // store record_shadow_input 會原子指派 shadow-<seq> 與正式 recorded_seq。
        id: format!("shadow-{request_digest}"),
        claim: claim.clone(),
        job,
        request,
        request_digest,
        actual,
        feature_schema_revision: FEATURE_SCHEMA_REVISION.into(),
        recorded_unix: stamp.0,
        recorded_seq: stamp.1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::authorization::AgentModel;
    use thala_domain::closure::Closure;
    use thala_domain::ids::{DecisionId, JobId};
    use thala_domain::judgment_provider::outbound_payload_for;
    use thala_domain::measurement::PriceRecord;
    use thala_testkit::builders::ClaimFactsBuilder;

    fn facts() -> thala_domain::facts::ClaimFacts {
        ClaimFactsBuilder::development_m3()
            .accepted_candidate("tree-shadow", "base")
            .build()
    }

    fn trace(job: &Job) -> FallbackTrace {
        FallbackTrace {
            candidates: vec![
                job.agent_model.clone(),
                AgentModel {
                    harness: "pi".into(),
                    model: "other".into(),
                },
            ],
            excluded: vec![],
            reason: None,
            skipped: vec![],
            selected: Some(job.agent_model.clone()),
            entered_api: true,
            api_budget_remaining: Some(Units(100)),
            api_estimate: Some(Units(2)),
            refusal: None,
            tier: None,
            quota_gate_notes: Vec::new(),
            scheduling: None,
        }
    }

    fn prices(trace: &FallbackTrace) -> PriceTableRecord {
        PriceTableRecord {
            revision: "frozen".into(),
            effective_date: "2026-11-06".into(),
            currency: "USD".into(),
            entries: trace
                .candidates
                .iter()
                .enumerate()
                .map(|(index, model)| PriceRecord {
                    agent_model: model.clone(),
                    input_micros_per_mtok: 1_000_001 + index as u64,
                    output_micros_per_mtok: 9_000_000,
                    cache_read_micros_per_mtok: 0,
                    cache_write_micros_per_mtok: 0,
                    per_request_micros: None,
                })
                .collect(),
        }
    }

    fn assert_draft(record: &ShadowInputRecord) {
        assert_eq!(record.request_digest, Digest::of(&record.request));
        assert_eq!(record.request.claim.as_ref(), Some(&record.claim));
        assert_eq!(record.feature_schema_revision, FEATURE_SCHEMA_REVISION);
        assert_eq!((record.recorded_unix, record.recorded_seq), (100, Seq(7)));
        assert!(!record.id.is_empty());
        assert!(!serde_json::to_string(&record.actual)
            .unwrap()
            .contains("null"));
    }

    #[test]
    fn m5_wp14_derive_replay_is_idempotent() {
        let facts = facts();
        let job = &facts.jobs[0];
        let trace = trace(job);
        let one =
            derive_selection_input(job, &trace, Some((Units(3), Units(2))), (100, Seq(7))).unwrap();
        let two =
            derive_selection_input(job, &trace, Some((Units(3), Units(2))), (101, Seq(8))).unwrap();
        assert_eq!(one.request_digest, two.request_digest);
        assert_eq!(one.request, two.request);
        assert_draft(&one);
    }

    #[test]
    fn m5_wp14_derive_identical_request_merges() {
        let facts = facts();
        let job = &facts.jobs[0];
        let trace = trace(job);
        let mut other = job.clone();
        other.r#ref.job = JobId::from("another-job");
        other.r#ref.attempt += 1;
        let one =
            derive_selection_input(job, &trace, Some((Units(1), Units(2))), (100, Seq(7))).unwrap();
        let two = derive_selection_input(&other, &trace, Some((Units(3), Units(2))), (100, Seq(7)))
            .unwrap();
        assert_ne!(one.job, two.job);
        assert_ne!(one.actual, two.actual);
        assert_eq!(one.request_digest, two.request_digest);
    }

    #[test]
    fn m5_wp14_derive_distinct_input_distinct_digest() {
        let facts = facts();
        let job = &facts.jobs[0];
        let mut trace = trace(job);
        let one =
            derive_selection_input(job, &trace, Some((Units(1), Units(2))), (100, Seq(7))).unwrap();
        trace.candidates.pop();
        let two =
            derive_selection_input(job, &trace, Some((Units(1), Units(2))), (100, Seq(7))).unwrap();
        assert_ne!(one.request_digest, two.request_digest);
    }

    #[test]
    fn m5_wp14_derive_selection_terminal_and_complete_only() {
        let facts = facts();
        let mut job = facts.jobs[0].clone();
        let mut trace = trace(&job);
        let one = derive_selection_input(&job, &trace, Some((Units(3), Units(2))), (100, Seq(7)))
            .unwrap();
        assert_draft(&one);
        assert_eq!(
            one.actual,
            json!({"pick": format!("{}:{}", job.agent_model.harness, job.agent_model.model), "usage_over_budget": true})
        );
        assert!(derive_selection_input(&job, &trace, None, (100, Seq(7))).is_none());
        job.state = JobState::Ready;
        assert!(
            derive_selection_input(&job, &trace, Some((Units(3), Units(2))), (100, Seq(7)))
                .is_none()
        );
        job.state = JobState::Terminal { collected: true };
        trace.selected = None;
        assert!(
            derive_selection_input(&job, &trace, Some((Units(3), Units(2))), (100, Seq(7)))
                .is_none()
        );
    }

    #[test]
    fn m5_wp14_derive_sizing_terminal_and_boundaries() {
        let mut facts = facts();
        assert!(derive_sizing_input(
            &facts.claim,
            &facts.spec,
            "m5-size-1",
            Some((50, 3)),
            Some((Units(2), Units(2))),
            (100, Seq(7))
        )
        .is_none());
        facts.claim.closure = Some(Closure::Reject {
            reason: thala_domain::ids::NonEmptyString::new("fixture").unwrap(),
            decided_by: DecisionId::from("reject"),
        });
        for (lines, files, level) in [
            (50, 3, 0),
            (50, 4, 1),
            (51, 3, 2),
            (300, 3, 2),
            (300, 4, 3),
            (301, 3, 3),
            (301, 4, 4),
        ] {
            let record = derive_sizing_input(
                &facts.claim,
                &facts.spec,
                "m5-size-1",
                Some((lines, files)),
                Some((Units(2), Units(2))),
                (100, Seq(7)),
            )
            .unwrap();
            assert_draft(&record);
            assert_eq!(
                record.actual,
                json!({"size": level, "usage_over_budget": false})
            );
            assert_eq!(record.job, None);
        }
        assert!(derive_sizing_input(
            &facts.claim,
            &facts.spec,
            "unknown",
            Some((50, 3)),
            Some((Units(1), Units(2))),
            (100, Seq(7))
        )
        .is_none());
        assert!(derive_sizing_input(
            &facts.claim,
            &facts.spec,
            "m5-size-1",
            None,
            Some((Units(1), Units(2))),
            (100, Seq(7))
        )
        .is_none());
    }

    #[test]
    fn m5_wp14_derive_cost_control_priced_options_only() {
        let facts = facts();
        let job = &facts.jobs[0];
        let trace = trace(job);
        let mut prices = prices(&trace);
        let record = derive_cost_control_input(job, &trace, &prices, (100, Seq(7))).unwrap();
        assert_draft(&record);
        assert_eq!(record.actual, json!({"pick": "opt0"}));
        let JudgmentInput::Opaque(options) = &record.request.input else {
            panic!("cost options")
        };
        assert_eq!(options[0][1], 2001); // 2 千 token × 每百萬單價，向上取整。
        let priced = prices
            .entries
            .iter()
            .map(|p| p.agent_model.model.clone())
            .collect();
        assert!(outbound_payload_for(&record, &priced).is_ok());
        prices.entries.remove(1);
        let one = derive_cost_control_input(job, &trace, &prices, (100, Seq(7))).unwrap();
        let JudgmentInput::Opaque(options) = one.request.input else {
            panic!("cost options")
        };
        assert_eq!(options.as_array().unwrap().len(), 1);
        prices.entries.clear();
        assert!(derive_cost_control_input(job, &trace, &prices, (100, Seq(7))).is_none());
    }

    fn quality_fixture() -> (Vec<ReviewQualityRecord>, Vec<Evidence>) {
        let facts = facts();
        let mut evidence = facts.evidence[0].clone();
        evidence.producer = EvidenceProducer::Reviewer { round: 1 };
        evidence.accepted = true;
        let scores = [
            QualityDimensionKind::Correctness,
            QualityDimensionKind::Maintainability,
            QualityDimensionKind::ScopeDiscipline,
            QualityDimensionKind::TestChangeQuality,
        ]
        .into_iter()
        .zip([5, 4, 2, 3])
        .collect();
        let quality = ReviewQualityRecord {
            evidence: evidence.id.clone(),
            claim: evidence.claim.clone(),
            stage: "review".into(),
            reviewer: AgentModel {
                harness: "claude".into(),
                model: "reviewer".into(),
            },
            builder: Some(facts.jobs[0].agent_model.clone()),
            capture: QualityCaptureKind::Reported { scores },
            prompt_revision: "quality-1".into(),
            recorded_seq: Seq(2),
        };
        (vec![quality], vec![evidence])
    }

    fn capability_inputs(
        qualities: &[ReviewQualityRecord],
        evidence: &[Evidence],
        stamp: (u64, Seq),
    ) -> Vec<ShadowInputRecord> {
        let seqs = qualities
            .iter()
            .map(|quality| (quality.evidence.clone(), quality.recorded_seq))
            .collect();
        derive_capability_inputs(qualities, evidence, &seqs, stamp)
    }

    #[test]
    fn m5_wp14_derive_capability_acceptance_order_not_harvest_order() {
        let (mut qualities, mut evidence) = quality_fixture();
        let mut second = qualities[0].clone();
        second.evidence = "accepted-first".into();
        second.recorded_seq = Seq(10);
        let mut item = evidence[0].clone();
        item.id = second.evidence.clone();
        item.verdict = EvidenceVerdict::Fail { findings: vec![] };
        qualities.push(second);
        evidence.push(item);
        let mut seqs = std::collections::BTreeMap::from([
            (qualities[0].evidence.clone(), Seq(20)),
            (qualities[1].evidence.clone(), Seq(11)),
        ]);
        let records = derive_capability_inputs(&qualities, &evidence, &seqs, (100, Seq(7)));
        assert_eq!(records.len(), 2);
        assert!(records
            .iter()
            .all(|record| record.actual["first_review_pass"] == false));
        seqs.remove(&qualities[0].evidence);
        assert!(derive_capability_inputs(&qualities, &evidence, &seqs, (100, Seq(7))).is_empty());
    }

    #[test]
    fn m5_wp14_derive_capability_four_scores_and_first_verdict() {
        let (mut qualities, mut evidence) = quality_fixture();
        let records = capability_inputs(&qualities, &evidence, (100, Seq(7)));
        assert_eq!(records.len(), 1);
        assert_draft(&records[0]);
        assert_eq!(
            records[0].actual,
            json!({"first_review_pass": true, "quality_level": 1})
        );
        let mut second = qualities[0].clone();
        second.evidence = "second".into();
        second.recorded_seq = Seq(3);
        if let QualityCaptureKind::Reported { scores } = &mut second.capture {
            scores.insert(QualityDimensionKind::Correctness, 1);
        }
        let mut second_evidence = evidence[0].clone();
        second_evidence.id = second.evidence.clone();
        second_evidence.verdict = EvidenceVerdict::Fail { findings: vec![] };
        qualities.push(second);
        evidence.push(second_evidence);
        let records = capability_inputs(&qualities, &evidence, (100, Seq(7)));
        assert_eq!(records.len(), 2);
        assert_ne!(records[0].request_digest, records[1].request_digest);
        assert_eq!(
            records[1].actual,
            json!({"first_review_pass": true, "quality_level": 0})
        );
        qualities[0].capture = QualityCaptureKind::Missing {
            reason: thala_domain::evidence::QualityMissingReason::Absent,
        };
        assert_eq!(
            capability_inputs(&qualities, &evidence, (100, Seq(7))).len(),
            1
        );
        qualities[1].builder = None;
        assert!(capability_inputs(&qualities, &evidence, (100, Seq(7))).is_empty());
    }
}
