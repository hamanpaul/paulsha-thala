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
fn only_the_first_accepted_review_per_stage_decodes_findings() {
    let conn = common::seeded();
    conn.execute_batch(
        "UPDATE jobs SET state='launched' WHERE job_id='job-1';
         INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance,terminal_exit)
           VALUES('job-1',1,6,'{}','completed','applied',0);
         UPDATE candidates SET accepted_seq=7,accepted_job_id='job-1',accepted_attempt=1,
           acceptance_json='{}' WHERE candidate_id='cand-1';",
    )
    .unwrap();
    let review = |id: &str, findings: &str| {
        conn.execute(
            "INSERT INTO evidence(
                evidence_id,claim_id,subject_kind,subject_id,producer_kind,review_round,
                origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,
                findings_json,provenance_json,accepted,created_seq,accepted_seq
             ) VALUES(?1,'claim-1','candidate','cand-1','reviewer',1,'job-1',1,
                      '[]','{}','fail',?2,'{}',1,9,10)",
            [id, findings],
        )
        .unwrap();
    };
    // 同序號以 evidence_id 決定第一筆，與插入順序無關。
    review("review-c", "[");
    review("review-b", "[{},{}]");
    let summary = thala_store::facts::load_model_performance(&conn).unwrap();
    assert_eq!(summary.models[0].review_findings.numerator, 2);
    review("review-a", "[");
    assert!(thala_store::facts::load_model_performance(&conn).is_err());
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
      SELECT id,1,claim_id,id,'reviewer','review','model',shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,id,'launched',created_seq FROM jobs, (SELECT 'r1' id UNION ALL SELECT 'r2' UNION ALL SELECT 'r3' UNION ALL SELECT 'r4') WHERE job_id='job-1';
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
      ('pair','claim-1','candidate_pair','c4','c5','reviewer',1,'r4',1,'[]','{}','preferred','c4','[{}]','{}',1,28,53);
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
        (4, 4)
    );
}

#[test]
fn operation_candidate_is_unattributed_even_with_gate_evidence() {
    let conn = common::seeded();
    conn.execute_batch(r#"
      UPDATE jobs SET state='launched' WHERE job_id='job-1';
      INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance,terminal_exit) VALUES('job-1',1,6,'{}','completed','applied',0);
      INSERT INTO git_operations(operation_id,claim_id,kind,requested_seq) VALUES('op','claim-1','archive',7);
      UPDATE candidates SET accepted_seq=8,accepted_operation_id='op',acceptance_json='{}' WHERE candidate_id='cand-1';
      UPDATE evidence SET accepted=1,accepted_seq=9 WHERE evidence_id='ev-1';
    "#).unwrap();
    let summary = thala_store::facts::load_model_performance(&conn).unwrap();
    assert_eq!(summary.unattributed_candidates, 1);
    let model = &summary.models[0];
    assert_eq!(
        (
            model.first_gate_pass.numerator,
            model.first_gate_pass.denominator,
            model.first_gate_pass.missing
        ),
        (0, 0, 0)
    );
    assert_eq!(
        (
            model.builder_progress.numerator,
            model.builder_progress.denominator
        ),
        (0, 1)
    );
}

#[test]
fn d9_metrics_do_not_change_selection() {
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::{BudgetId, NonEmptyString};
    use thala_domain::next_step::{derive_next_step, Derivation, NextAction};
    use thala_domain::ports::DeterministicFallback;
    use thala_domain::resource::SubscriptionAvailability;
    use thala_domain::scheduling::{
        ProfileNameKind, SchedulingPolicyRecord, SchedulingSelectionFacts,
    };
    use thala_testkit::builders::{
        facts_git_for_test, write_claim_facts_fixture, ClaimFactsBuilder,
    };
    let a = AgentModel {
        harness: "claude".into(),
        model: "claude-sonnet-5-5".into(),
    };
    let b = AgentModel {
        harness: "codex".into(),
        model: "gpt-6.1-terra".into(),
    };
    let mut outcomes = Vec::new();
    let mut metrics = Vec::new();
    for scenario in 0..3 {
        let conn = thala_store::connection::open_in_memory().unwrap();
        let mut seed = ClaimFactsBuilder::development_m3().build();
        seed.authorization.allowed_agent_models = vec![a.clone(), b.clone()];
        write_claim_facts_fixture(&conn, &seed).unwrap();
        let budget = Budget::new(
            BudgetId::from("performance-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(seed.claim.id.clone()),
            Units(100),
        )
        .unwrap();
        thala_store::write::insert_budget(&conn, &budget).unwrap();
        let policy =
            SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
        thala_store::write::record_scheduling_policy_version(&conn, &policy, 1).unwrap();
        thala_store::write::activate_scheduling_policy(
            &conn,
            &policy.revision,
            ProfileNameKind::Balanced,
            None,
            &NonEmptyString::new("測試").unwrap(),
            2,
        )
        .unwrap();
        if scenario != 0 {
            conn.execute_batch(r#"
              INSERT INTO claims(claim_id,root_claim_id,parent_claim_id,issue_ref,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq)
              SELECT 'other-claim','other-claim',NULL,NULL,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq FROM claims LIMIT 1;
              INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq) VALUES
              ('metric-a',1,'other-claim','build','builder','claude','claude-sonnet-5-5','bash','d','d','{}','d','ra','launched',1),
              ('metric-b',1,'other-claim','build','builder','codex','gpt-6.1-terra','bash','d','d','{}','d','rb','launched',1);
              INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance,terminal_exit) VALUES('metric-a',1,1,'{}','completed','applied',0),('metric-b',1,2,'{}','completed','applied',0);
            "#).unwrap();
            let winner = if scenario == 1 {
                "metric-a"
            } else {
                "metric-b"
            };
            conn.execute("INSERT INTO candidates(candidate_id,claim_id,kind,tree_id,base_commit,work_diff_id,spec_version,lineage_json,created_seq,accepted_seq,accepted_job_id,accepted_attempt,acceptance_json) VALUES('metric-c','other-claim','git','tree','base','diff',1,'{}',3,4,?1,1,'{}')", [winner]).unwrap();
        }
        metrics.push(thala_store::facts::load_model_performance(&conn).unwrap());
        let mut facts = thala_store::facts::load_claim_facts(&conn, &seed.claim.id).unwrap();
        let activation = thala_store::facts::load_active_scheduling_policy(&conn)
            .unwrap()
            .unwrap();
        let supported = activation
            .version
            .policy
            .models
            .iter()
            .map(|m| m.agent_model.clone())
            .collect();
        facts.scheduling = Some(SchedulingSelectionFacts::new(activation, supported, vec![]));
        facts.resources.workspace_capacity = 8;
        facts.resources.api_budget_remaining = Units(100);
        facts.resources.running_jobs_global = 0;
        facts.resources.running_jobs_per_subscription.clear();
        facts.resources.subscriptions = [&a, &b]
            .iter()
            .map(|model| SubscriptionAvailability {
                subscription: model.harness.clone(),
                agent_model: (*model).clone(),
                weekly_remaining_pct: Some(80),
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: None,
                credential_ok: true,
                cli_present: true,
                weekly_reset_unix: None,
                five_hour_reset_unix: None,
                observed_unix: Some(100),
                valid_until_unix: None,
                weekly_observed_unix: None,
                five_hour_observed_unix: None,
            })
            .collect();
        let Derivation::Continue(step) =
            derive_next_step(&facts, &facts_git_for_test(&facts), &DeterministicFallback)
        else {
            panic!("claim 已結束")
        };
        let selected = step
            .actions()
            .iter()
            .find_map(|action| match action {
                NextAction::ReadyJob(job) => Some(job.agent_model.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("應選出 builder: {step:?}"));
        let trace = step
            .selection_traces
            .values()
            .find(|trace| trace.candidates.contains(&a) && trace.candidates.contains(&b))
            .expect("兩個模型均應列入候選");
        assert_eq!(trace.selected.as_ref(), Some(&selected));
        outcomes.push((selected, step.selection_traces));
    }
    assert_ne!(metrics[1], metrics[2]);
    assert_eq!(outcomes[0], outcomes[1]);
    assert_eq!(outcomes[1], outcomes[2]);
}
