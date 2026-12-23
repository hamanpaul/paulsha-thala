//! 模型表現統計的唯讀快照。
mod common;

#[test]
fn no_started_attempts_produces_empty_models() {
    let conn = common::seeded();
    let expected: u64 = conn
        .query_row(
            "SELECT next - 1 FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let summary = thala_store::facts::load_model_performance(&conn).unwrap();
    assert_eq!(summary.as_of_seq.0, expected);
    assert!(summary.models.is_empty());
    assert_eq!(summary.unattributed_candidates, 0);
}

#[test]
fn started_attempt_without_result_is_missing() {
    let conn = common::seeded();
    conn.execute("UPDATE jobs SET state='launched' WHERE job_id='job-1'", [])
        .unwrap();
    let summary = thala_store::facts::load_model_performance(&conn).unwrap();
    assert_eq!(summary.models.len(), 1);
    let model = &summary.models[0];
    assert_eq!((&*model.harness, &*model.model), ("codex", "model-x"));
    assert_eq!(
        (
            model.builder_progress.numerator,
            model.builder_progress.denominator,
            model.builder_progress.missing
        ),
        (0, 0, 1)
    );
    assert_eq!(
        (
            model.first_gate_pass.numerator,
            model.first_gate_pass.denominator,
            model.first_gate_pass.missing
        ),
        (0, 0, 0)
    );
}

#[test]
fn accepted_candidate_counts_gate_and_review_findings() {
    let conn = common::seeded();
    conn.execute_batch(r#"
        UPDATE jobs SET state='launched' WHERE job_id='job-1';
        UPDATE jobs SET state='terminal' WHERE job_id='job-1';
        INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance,terminal_exit)
          VALUES('job-1',1,6,'{}','completed','applied',0);
        UPDATE candidates SET accepted_seq=7,accepted_job_id='job-1',accepted_attempt=1,acceptance_json='{}' WHERE candidate_id='cand-1';
        UPDATE evidence SET accepted=1,accepted_seq=8 WHERE evidence_id='ev-1';
        INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,review_round,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,findings_json,provenance_json,accepted,created_seq,accepted_seq)
          VALUES('review-1','claim-1','candidate','cand-1','reviewer',1,'job-1',1,'[]','{}','fail','[{},{},{}]','{}',1,9,10);
    "#).unwrap();
    let summary = thala_store::facts::load_model_performance(&conn).unwrap();
    let model = &summary.models[0];
    assert_eq!(
        (
            model.builder_progress.numerator,
            model.builder_progress.denominator,
            model.builder_progress.missing
        ),
        (1, 1, 0)
    );
    assert_eq!(
        (
            model.first_gate_pass.numerator,
            model.first_gate_pass.denominator,
            model.first_gate_pass.missing
        ),
        (1, 1, 0)
    );
    assert_eq!(
        (
            model.review_findings.numerator,
            model.review_findings.denominator,
            model.review_findings.missing
        ),
        (3, 1, 0)
    );
}

#[test]
fn first_accepted_gate_and_review_per_stage_use_sequence_and_ship_source() {
    let conn = common::seeded();
    conn.execute_batch(r#"
        UPDATE jobs SET state='launched' WHERE job_id='job-1';
        INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance,terminal_exit)
          VALUES('job-1',1,6,'{}','completed','applied',0);
        UPDATE candidates SET accepted_seq=7,accepted_job_id='job-1',accepted_attempt=1,acceptance_json='{}' WHERE candidate_id='cand-1';
        INSERT INTO ship_candidates(ship_candidate_id,claim_id,source_candidate_id,repo,target_branch,expected_target_commit,strategy,result_tree,created_seq)
          VALUES('ship-1','claim-1','cand-1','org/repo','main','target','merge_commit','tree',8);
        INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,gate_identity,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,provenance_json,accepted,created_seq,accepted_seq)
          VALUES('gate-later','claim-1','ship_candidate','ship-1','gate','gate-1','job-1',1,'[]','{}','pass','{}',1,9,30);
        INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,gate_identity,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,provenance_json,accepted,created_seq,accepted_seq)
          VALUES('gate-first','claim-1','candidate','cand-1','gate','gate-1','job-1',1,'[]','{}','fail','{}',1,10,20);
        INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,review_round,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,findings_json,provenance_json,accepted,created_seq,accepted_seq)
          VALUES('review-later','claim-1','candidate','cand-1','reviewer',2,'job-1',1,'[]','{}','fail','[{},{},{}]','{}',1,11,40);
        INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,review_round,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,findings_json,provenance_json,accepted,created_seq,accepted_seq)
          VALUES('review-first','claim-1','ship_candidate','ship-1','reviewer',1,'job-1',1,'[]','{}','fail','[{}]','{}',1,12,15);
    "#).unwrap();
    let summary = thala_store::facts::load_model_performance(&conn).unwrap();
    let model = &summary.models[0];
    assert_eq!(
        (
            model.first_gate_pass.numerator,
            model.first_gate_pass.denominator,
            model.first_gate_pass.missing
        ),
        (0, 1, 0)
    );
    assert_eq!(
        (
            model.review_findings.numerator,
            model.review_findings.denominator,
            model.review_findings.missing
        ),
        (1, 1, 0)
    );
}

#[test]
fn roles_count_results_outputs_and_missing_separately() {
    let conn = common::seeded();
    conn.execute_batch(r#"
      UPDATE jobs SET state='launched' WHERE job_id='job-1';
      INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq)
      SELECT 'planner',1,claim_id,'plan','planner','alpha','a',shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,'rp','launched',created_seq FROM jobs WHERE job_id='job-1';
      INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq)
      SELECT 'review',1,claim_id,'review','reviewer','alpha','a',shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,'rr','launched',created_seq FROM jobs WHERE job_id='job-1';
      INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq)
      SELECT 'local',1,claim_id,'gate','reviewer','local','gate',shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,'rg','launched',created_seq FROM jobs WHERE job_id='job-1';
      INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance) VALUES('planner',1,20,'{}','completed','applied');
      INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance) VALUES('review',1,21,'{}','completed','history_only');
      INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,review_round,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,provenance_json,accepted,created_seq,accepted_seq)
      VALUES('plan-review','claim-1','plan','plan-1','reviewer',1,'review',1,'[]','{}','pass','{}',1,22,23);
    "#).unwrap();
    let summary = thala_store::facts::load_model_performance(&conn).unwrap();
    assert_eq!(summary.models.len(), 2);
    let alpha = &summary.models[0];
    assert_eq!((&*alpha.harness, &*alpha.model), ("alpha", "a"));
    assert_eq!(
        (
            alpha.planner_progress.numerator,
            alpha.planner_progress.denominator,
            alpha.planner_progress.missing
        ),
        (1, 1, 0)
    );
    assert_eq!(
        (
            alpha.reviewer_progress.numerator,
            alpha.reviewer_progress.denominator,
            alpha.reviewer_progress.missing
        ),
        (1, 1, 0)
    );
    assert_eq!(
        (&*summary.models[1].harness, &*summary.models[1].model),
        ("codex", "model-x")
    );
}
