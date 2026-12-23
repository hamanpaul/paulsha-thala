use thala_domain::ids::Seq;
use thala_store::{connection::open_in_memory, facts};

#[test]
fn empty_daily_summary_has_no_attempts_or_policy() {
    let conn = open_in_memory().unwrap();
    let seq = facts::load_current_facts_seq(&conn).unwrap();
    let view = facts::load_daily_summary(&conn, 100, 200, Seq(seq.0)).unwrap();
    assert!(view.usage.is_empty());
    assert!(view.api_spend.is_empty());
    assert!(view.policy_at_start.is_none());
}

mod common;

#[test]
fn attempt_boundaries_and_observability_are_stable_at_cutoff() {
    use common::m3::{dispatch_record, seeded_m3};
    use rusqlite::params;
    use thala_store::write::dispatch_job;
    let (conn, claim, budget) = seeded_m3(10);
    for (index, time, source, harness, model, seq) in [
        (0, 99, "harness_events", "codex", "model", 10),
        (1, 100, "harness_events", "codex", "model", 11),
        (2, 199, "unobservable", "codex", "model", 12),
        (3, 200, "harness_events", "codex", "model", 13),
        (4, 150, "unobservable", "pi", "other", 14),
        (5, 150, "unobservable", "local", "gate", 15),
    ] {
        let name = format!("daily-{index}");
        let job = dispatch_record(&claim, &budget, &name, 1);
        dispatch_job(&conn, &job, 20, 10).unwrap();
        conn.execute(
            "INSERT INTO job_result_clock(job_id,attempt,terminal_unix) VALUES (?1,1,?2)",
            params![name, time],
        )
        .unwrap();
        conn.execute("INSERT INTO job_usage(job_id,attempt,agent_harness,agent_model,source,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,settled_units,overrun_units,cost_micros,recorded_seq) VALUES (?1,1,?2,?3,?4,4,3,2,1,5,1,?6,?5)", params![name,harness,model,source,seq,if index == 1 { Some(7_i64) } else { None }]).unwrap();
        if index == 1 || index == 2 {
            let scheduling = if index == 1 {
                Some(
                    serde_json::json!({"policy": {"revision":"r1", "policy_digest":"0000000000000000000000000000000000000000000000000000000000000000", "profile":"fast", "activated_seq":1}, "reasons":[{"agent_model":null,"subscription":"codex","kind":"subscription_slots_full","detail":null},{"agent_model":null,"subscription":null,"kind":"provider_capacity_full","detail":null}], "order":[]}),
                )
            } else {
                None
            };
            let trace = serde_json::json!({"reason": if index == 1 { "reassign" } else { "initial" }, "skipped": [], "selected": null, "entered_api": false, "api_budget_remaining": null, "api_estimate": null, "refusal": null, "scheduling": scheduling});
            conn.execute(
                "INSERT INTO job_selection_traces(job_id,attempt,trace_json) VALUES (?1,1,?2)",
                params![name, trace.to_string()],
            )
            .unwrap();
        }
        if index == 1 || index == 2 {
            conn.execute("INSERT INTO job_api_reservations(job_id,attempt,budget_id,reservation_id,profile) VALUES (?1,1,?2,?3,'api')", params![name, budget.id.0, format!("api-{index}")]).unwrap();
        }
    }
    let all = facts::load_daily_summary(&conn, 100, 200, Seq(15)).unwrap();
    assert_eq!(all.usage.len(), 2);
    assert_eq!(
        (
            all.usage[0].attempts,
            all.usage[0].unobserved_attempts,
            all.usage[0].input_tokens
        ),
        (2, 1, Some(4))
    );
    assert_eq!(all.usage[1].input_tokens, None);
    assert_eq!(all.reassignments.reason_unknown_attempts, 1);
    assert_eq!(all.reassignments.after_failure, 1);
    assert_eq!(all.reassignments.slots_full, 1);
    assert_eq!(all.api_spend.len(), 1);
    assert_eq!(
        (
            all.api_spend[0].attempts,
            all.api_spend[0].settled_kilo_tokens,
            all.api_spend[0].overrun_kilo_tokens,
            all.api_spend[0].cost_micros,
            all.api_spend[0].cost_unknown_attempts
        ),
        (2, 10, 2, None, 1)
    );
    let before = facts::load_daily_summary(&conn, 100, 200, Seq(11)).unwrap();
    assert_eq!(before.usage.len(), 1);
    assert_eq!(before.usage[0].attempts, 1);
    assert_eq!(before.api_spend[0].cost_micros, Some(7));
    let later = dispatch_record(&claim, &budget, "daily-later", 1);
    dispatch_job(&conn, &later, 20, 10).unwrap();
    conn.execute(
        "INSERT INTO job_result_clock(job_id,attempt,terminal_unix) VALUES ('daily-later',1,120)",
        [],
    )
    .unwrap();
    conn.execute("INSERT INTO job_usage(job_id,attempt,agent_harness,agent_model,source,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,settled_units,overrun_units,cost_micros,recorded_seq) VALUES ('daily-later',1,'codex','model','harness_events',9,9,9,9,9,0,9,16)", []).unwrap();
    assert_eq!(
        before,
        facts::load_daily_summary(&conn, 100, 200, Seq(11)).unwrap()
    );
}

#[test]
fn policy_history_respects_boundaries_and_sequence() {
    use thala_domain::ids::NonEmptyString;
    use thala_domain::scheduling::{
        ProfileNameKind, SchedulingEventKind, SchedulingEventOutcome, SchedulingPolicyRecord,
    };
    use thala_store::write;
    let conn = open_in_memory().unwrap();
    let first =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    let mut second = first.clone();
    second.revision = "daily-second".into();
    write::record_scheduling_policy_version(&conn, &first, 10).unwrap();
    write::record_scheduling_policy_version(&conn, &second, 10).unwrap();
    let reason = NonEmptyString::new("測試").unwrap();
    let seq = |outcome| match outcome {
        SchedulingEventOutcome::Inserted(s) => s,
        _ => panic!("預期新增事件"),
    };
    let a = seq(write::activate_scheduling_policy(
        &conn,
        &first.revision,
        ProfileNameKind::Fast,
        None,
        &reason,
        90,
    )
    .unwrap());
    let b = seq(write::activate_scheduling_policy(
        &conn,
        &second.revision,
        ProfileNameKind::Balanced,
        Some(a),
        &reason,
        100,
    )
    .unwrap());
    let c = seq(write::deactivate_scheduling_policy(&conn, b, &reason, 199).unwrap());
    let view = facts::load_daily_summary(&conn, 100, 200, c).unwrap();
    assert_eq!(view.policy_at_start.unwrap().revision, first.revision);
    assert_eq!(view.policy_changes.len(), 2);
    assert_eq!(view.policy_changes[0].revision, second.revision);
    assert_eq!(
        view.policy_changes[1].kind,
        SchedulingEventKind::PolicyDeactivated
    );
    assert!(facts::load_daily_summary(&conn, 200, 300, c)
        .unwrap()
        .policy_at_start
        .is_none());
    let view = facts::load_daily_summary(&conn, 100, 200, b).unwrap();
    assert_eq!(view.policy_changes.len(), 1);
}

#[test]
fn harvested_job_appears_at_its_usage_sequence() {
    use common::m3::{dispatch_record, seeded_m3};
    use thala_domain::budget::{LedgerEntry, LedgerKind, SettlementKey, Units};
    use thala_domain::ids::LedgerEntryId;
    use thala_domain::job::{
        JobIsolation, JobOutcome, JobResult, JobResultBinding, RuntimeEnvelope,
    };
    use thala_store::write::{
        begin_launch, dispatch_job, harvest_job_result, launch_job, HarvestRecord,
    };
    let (conn, claim, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&claim, &budget, "daily-harvest", 1);
    dispatch_job(&conn, &dispatch, 8, 10).unwrap();
    begin_launch(&conn, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "daily-runtime".into(),
        pid: 201,
        process_start_time: 202,
        process_group_id: 203,
        nonce: "daily-nonce".into(),
    };
    launch_job(&conn, &dispatch.job.r#ref, &envelope, 12).unwrap();
    let before = facts::load_current_facts_seq(&conn).unwrap();
    let result = JobResult {
        binding: JobResultBinding {
            job: dispatch.job.r#ref.clone(),
            stage_contract_digest: dispatch.job.stage_contract_digest,
            input_manifest_digest: dispatch.job.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: dispatch.job.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"status":"ok"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: Some(0),
    };
    let settle = LedgerEntry {
        id: LedgerEntryId::from("daily-settle"),
        budget: budget.id.clone(),
        reservation: dispatch.job.reservation.clone(),
        kind: LedgerKind::Settle,
        amount: Units(2),
        job: Some(dispatch.job.r#ref.clone()),
        settlement_key: Some(SettlementKey::new("daily-harvest:1:terminal")),
        seq: Seq(0),
    };
    let release = LedgerEntry {
        id: LedgerEntryId::from("daily-release"),
        budget: budget.id,
        reservation: dispatch.job.reservation.clone(),
        kind: LedgerKind::Release,
        amount: Units(8),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    let record = HarvestRecord {
        job: dispatch.job.r#ref,
        result,
        isolation: JobIsolation::UidSeparated,
        candidate: None,
        evidence: None,
        settle: Some(settle),
        release: Some(release),
        quota: None,
        quality: None,
    };
    harvest_job_result(&conn, &record, 20).unwrap();
    let after = facts::load_current_facts_seq(&conn).unwrap();
    assert!(facts::load_daily_summary(&conn, 0, i64::MAX, before)
        .unwrap()
        .usage
        .is_empty());
    assert_eq!(
        facts::load_daily_summary(&conn, 0, i64::MAX, after)
            .unwrap()
            .usage[0]
            .attempts,
        1
    );
}

#[test]
fn reselected_and_split_events_obey_boundaries_and_cutoff() {
    use rusqlite::params;
    let conn = common::seeded();
    conn.execute("INSERT INTO budgets(budget_id,scope,claim_id,limit_units) VALUES ('b-2','claim','claim-2',100)", []).unwrap();
    for (i, parent, name, time) in [
        (1, "claim-1", "a", 100),
        (2, "claim-1", "b", 150),
        (3, "claim-2", "c", 199),
        (4, "claim-2", "d", 200),
    ] {
        let child = format!("{parent}+{name}");
        let decision = format!("decision-{i}");
        let budget = if parent == "claim-1" { "b-1" } else { "b-2" };
        conn.execute("INSERT INTO claims(claim_id,root_claim_id,parent_claim_id,child_name,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq) VALUES (?1,?2,?2,?3,'org/repo','main','spec-1',1,'wf-1',1,1)", params![child,parent,name]).unwrap();
        conn.execute("INSERT INTO decisions(decision_id,claim_id,kind,content_json,created_seq) VALUES (?1,?2,'child_claim_authorized','{}',1)", params![decision,parent]).unwrap();
        conn.execute("INSERT INTO budget_holds(entry_id,budget_id,reservation_id,child_claim_id,kind,amount,seq) VALUES (?1,?2,?3,?4,'hold',1,1)", params![format!("hold-entry-{i}"),budget,format!("hold:{child}"),child]).unwrap();
        conn.execute("INSERT INTO child_claim_spawns(child_claim_id,parent_claim_id,child_name,source,decision_id,child_authorization_digest,parent_authorization_version,budget_units,parent_reservation_id,intent_digest,recorded_unix,recorded_seq) VALUES (?1,?2,?3,'parent_allowance',?4,printf('%064d',0),1,1,?5,printf('%064d',0),?6,?7)",params![child,parent,name,decision,format!("hold:{child}"),time,10+i]).unwrap();
    }
    for (i, time) in [(1, 99), (2, 100), (3, 199), (4, 200)] {
        conn.execute("INSERT INTO scheduling_events(kind,input_digest,reason,detail_json,recorded_unix,recorded_seq) VALUES ('reselected',printf('%064d',?1),'test','{}',?2,?3)",params![i,time,20+i]).unwrap();
    }
    let all = facts::load_daily_summary(&conn, 100, 200, Seq(30)).unwrap();
    assert_eq!(
        (
            all.splits.child_claims,
            all.splits.parent_claims,
            all.reassignments.reselected
        ),
        (3, 2, 2)
    );
    let cutoff = facts::load_daily_summary(&conn, 100, 200, Seq(12)).unwrap();
    assert_eq!(
        (
            cutoff.splits.child_claims,
            cutoff.splits.parent_claims,
            cutoff.reassignments.reselected
        ),
        (2, 1, 0)
    );
    assert_eq!(
        facts::load_daily_summary(&conn, 100, 200, Seq(22))
            .unwrap()
            .reassignments
            .reselected,
        1
    );
}

#[test]
fn selection_reasons_and_subscription_cost_are_not_misclassified() {
    use common::m3::{dispatch_record, seeded_m3};
    use rusqlite::params;
    use thala_store::write::dispatch_job;
    let (conn, claim, budget) = seeded_m3(10);
    for (i, reason) in [
        (0, Some("reassign")),
        (1, Some("initial")),
        (2, Some("semantic_repair")),
        (3, None),
        (4, None),
        (5, Some("reassign")),
    ] {
        let name = format!("reason-{i}");
        dispatch_job(&conn, &dispatch_record(&claim, &budget, &name, 1), 20, 10).unwrap();
        if i != 4 {
            let reason = if i == 2 {
                serde_json::json!({"semantic_repair":{"failed_attempt":{"job":"earlier","attempt":1}}})
            } else {
                serde_json::json!(reason)
            };
            let mut trace = serde_json::json!({"reason":reason,"skipped":[],"selected":null,"entered_api":false,"api_budget_remaining":null,"api_estimate":null,"refusal":null});
            if i == 3 {
                trace.as_object_mut().unwrap().remove("reason");
            }
            conn.execute(
                "INSERT INTO job_selection_traces(job_id,attempt,trace_json) VALUES (?1,1,?2)",
                params![name, trace.to_string()],
            )
            .unwrap();
        }
        if i != 5 {
            conn.execute(
                "INSERT INTO job_result_clock(job_id,attempt,terminal_unix) VALUES (?1,1,150)",
                [&name],
            )
            .unwrap();
            conn.execute("INSERT INTO job_usage(job_id,attempt,agent_harness,agent_model,source,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,settled_units,overrun_units,cost_micros,recorded_seq) VALUES (?1,1,'claude','model','harness_events',1,2,3,4,5,0,99,?2)",params![name,10+i]).unwrap();
        }
    }
    let view = facts::load_daily_summary(&conn, 100, 200, Seq(30)).unwrap();
    assert_eq!(view.reassignments.after_failure, 1);
    assert_eq!(view.reassignments.reason_unknown_attempts, 2);
    assert!(view.api_spend.is_empty());
}

#[test]
fn observed_api_cost_and_all_token_fields_are_summed() {
    use common::m3::{dispatch_record, seeded_m3};
    use rusqlite::params;
    use thala_store::write::dispatch_job;
    let (conn, claim, budget) = seeded_m3(4);
    for (i, cost) in [(1, 7), (2, 11)] {
        let name = format!("observed-{i}");
        dispatch_job(&conn, &dispatch_record(&claim, &budget, &name, 1), 20, 10).unwrap();
        conn.execute(
            "INSERT INTO job_result_clock(job_id,attempt,terminal_unix) VALUES (?1,1,150)",
            [&name],
        )
        .unwrap();
        conn.execute("INSERT INTO job_usage(job_id,attempt,agent_harness,agent_model,source,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,settled_units,overrun_units,cost_micros,recorded_seq) VALUES (?1,1,'pi','model','api_response',?2,?2*2,?2*3,?2*4,?2*5,?2,?3,?4)",params![name,i,cost,10+i]).unwrap();
        conn.execute("INSERT INTO job_api_reservations(job_id,attempt,budget_id,reservation_id,profile) VALUES (?1,1,?2,?3,'api')",params![name,budget.id.0,format!("observed-api-{i}")]).unwrap();
    }
    let view = facts::load_daily_summary(&conn, 100, 200, Seq(20)).unwrap();
    let usage = &view.usage[0];
    assert_eq!(
        (
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            usage.cache_write_tokens
        ),
        (Some(3), Some(6), Some(9), Some(12))
    );
    let spend = &view.api_spend[0];
    assert_eq!(
        (
            spend.attempts,
            spend.settled_kilo_tokens,
            spend.overrun_kilo_tokens,
            spend.cost_micros,
            spend.cost_unknown_attempts
        ),
        (2, 15, 3, Some(18), 0)
    );
}
