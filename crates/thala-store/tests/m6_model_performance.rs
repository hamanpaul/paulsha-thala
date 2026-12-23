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

#[test]
fn progress_counts_all_results_and_only_accepted_outputs() {
    let conn = common::seeded();
    conn.execute_batch(r#"
      UPDATE jobs SET state='launched' WHERE job_id='job-1';
      INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq)
      SELECT id,1,claim_id,id,role,'alpha','a',shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,id,'launched',created_seq FROM jobs, (SELECT 'p1' id,'planner' role UNION ALL SELECT 'p2','planner' UNION ALL SELECT 'p3','planner' UNION ALL SELECT 'r1','reviewer' UNION ALL SELECT 'r2','reviewer' UNION ALL SELECT 'r3','reviewer') WHERE job_id='job-1';
      INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq)
      SELECT id,1,claim_id,id,'builder',agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,id,'launched',created_seq FROM jobs, (SELECT 'b2' id UNION ALL SELECT 'b3' UNION ALL SELECT 'b4' UNION ALL SELECT 'b5') WHERE job_id='job-1';
      INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance,terminal_exit) VALUES
      ('job-1',1,10,'{}','completed','applied',0),('b2',1,11,'{}','completed','applied',0),('b4',1,13,'{}','completed','history_only',0),
      ('p1',1,14,'{}','completed','applied',0),('p2',1,15,'{}','completed','history_only',0),
      ('r1',1,17,'{}','completed','applied',0),('r2',1,18,'{}','completed','applied',0),('r3',1,19,'{}','completed','applied',0);
      INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance,terminal_exit,failure_class) VALUES ('b3',1,12,'{}','failed','history_only',1,'unknown'),('p3',1,16,'{}','failed','history_only',1,'timeout');
      UPDATE candidates SET accepted_seq=20,accepted_job_id='job-1',accepted_attempt=1,acceptance_json='{}' WHERE candidate_id='cand-1';
      INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,review_round,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,findings_json,provenance_json,accepted,created_seq,accepted_seq) VALUES
      ('r1-e','claim-1','plan','plan-1','reviewer',1,'r1',1,'[]','{}','pass','[]','{}',1,21,22),
      ('r2-e','claim-1','candidate','cand-1','reviewer',1,'r2',1,'[]','{}','pass','[]','{}',0,23,NULL);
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
        (1, 3, 0)
    );
    assert_eq!(
        (
            alpha.reviewer_progress.numerator,
            alpha.reviewer_progress.denominator,
            alpha.reviewer_progress.missing
        ),
        (1, 3, 0)
    );
    let builder = &summary.models[1];
    assert_eq!(
        (
            builder.builder_progress.numerator,
            builder.builder_progress.denominator,
            builder.builder_progress.missing
        ),
        (1, 4, 1)
    );
}

#[test]
fn accepted_evidence_is_grouped_by_candidate_gate_and_review_stage() {
    let conn = common::seeded();
    conn.execute_batch(r#"
      UPDATE jobs SET state='launched' WHERE job_id='job-1';
      INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq)
      SELECT id,1,claim_id,id,'builder',CASE WHEN id='b6' THEN 'other' ELSE agent_harness END,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,id,'launched',created_seq FROM jobs, (SELECT 'b2' id UNION ALL SELECT 'b3' UNION ALL SELECT 'b4' UNION ALL SELECT 'b5' UNION ALL SELECT 'b6') WHERE job_id='job-1';
      INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq)
      SELECT id,1,claim_id,id,'reviewer','review','model',shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,id,'launched',created_seq FROM jobs, (SELECT 'r1' id UNION ALL SELECT 'r2' UNION ALL SELECT 'r3') WHERE job_id='job-1';
      INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance,terminal_exit)
      SELECT job_id,1,10,'{}','completed','applied',0 FROM jobs WHERE state='launched';
      UPDATE candidates SET accepted_seq=11,accepted_job_id='job-1',accepted_attempt=1,acceptance_json='{}' WHERE candidate_id='cand-1';
      INSERT INTO candidates(candidate_id,claim_id,kind,tree_id,base_commit,work_diff_id,spec_version,lineage_json,created_seq,accepted_seq,accepted_job_id,accepted_attempt,acceptance_json)
      SELECT 'c'||substr(job_id,2),claim_id,'git',job_id,'base','diff',1,'{}',12,13,job_id,1,'{}' FROM jobs WHERE job_id IN ('b2','b3','b4','b5','b6');
      INSERT INTO ship_candidates(ship_candidate_id,claim_id,source_candidate_id,repo,target_branch,expected_target_commit,strategy,result_tree,created_seq) VALUES('ship','claim-1','cand-1','org/repo','main','target','merge_commit','tree',14);
      INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,gate_identity,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,provenance_json,accepted,created_seq,accepted_seq) VALUES
      ('g1-later','claim-1','candidate','cand-1','gate','g','job-1',1,'[]','{}','fail','{}',1,15,30),
      ('g1-first','claim-1','ship_candidate','ship','gate','g','job-1',1,'[]','{}','pass','{}',1,16,20),
      ('g2-later','claim-1','candidate','c2','gate','g','job-1',1,'[]','{}','pass','{}',1,17,40),
      ('g2-first','claim-1','candidate','c2','gate','g','job-1',1,'[]','{}','fail','{}',1,18,35),
      ('g3a','claim-1','candidate','c3','gate','g1','job-1',1,'[]','{}','pass','{}',1,19,41),
      ('g3b','claim-1','candidate','c3','gate','g2','job-1',1,'[]','{}','fail','{}',1,20,42),
      ('g4','claim-1','candidate','c4','gate','g','job-1',1,'[]','{}','pass','{}',0,21,NULL),
      ('g6','claim-1','candidate','c6','gate','g','job-1',1,'[]','{}','pass','{}',1,22,43);
      INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,review_round,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,findings_json,provenance_json,accepted,created_seq,accepted_seq) VALUES
      ('rejected','claim-1','candidate','cand-1','reviewer',1,'r1',1,'[]','{}','fail','[{},{},{},{}]','{}',0,23,NULL),
      ('review-later2','claim-1','candidate','cand-1','reviewer',2,'r1',1,'[]','{}','fail','[{},{},{}]','{}',1,24,60),
      ('review-first2','claim-1','candidate','cand-1','reviewer',1,'r1',1,'[]','{}','fail','[{}]','{}',1,25,50),
      ('review-stage2','claim-1','ship_candidate','ship','reviewer',1,'r2',1,'[]','{}','fail','[{},{}]','{}',1,26,51),
      ('review-empty','claim-1','candidate','c2','reviewer',1,'r3',1,'[]','{}','pass','[]','{}',1,27,52);
      INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,subject_right_id,producer_kind,review_round,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,winner_candidate_id,findings_json,provenance_json,accepted,created_seq,accepted_seq) VALUES
      ('pair','claim-1','candidate_pair','c4','c5','reviewer',1,'r3',1,'[]','{}','preferred','c4','[{}]','{}',1,28,53);
    "#).unwrap();
    let summary = thala_store::facts::load_model_performance(&conn).unwrap();
    let builder = &summary.models[0];
    assert_eq!((&*builder.harness, &*builder.model), ("codex", "model-x"));
    assert_eq!(
        (
            builder.first_gate_pass.numerator,
            builder.first_gate_pass.denominator,
            builder.first_gate_pass.missing
        ),
        (1, 3, 2)
    );
    assert_eq!(
        (
            builder.review_findings.numerator,
            builder.review_findings.denominator,
            builder.review_findings.missing
        ),
        (3, 2, 3)
    );
    let other = &summary.models[1];
    assert_eq!(
        (
            other.first_gate_pass.numerator,
            other.first_gate_pass.denominator,
            other.first_gate_pass.missing
        ),
        (1, 1, 0)
    );
    let reviewer = &summary.models[2];
    assert_eq!(
        (
            reviewer.reviewer_progress.numerator,
            reviewer.reviewer_progress.denominator
        ),
        (3, 3)
    );
}
