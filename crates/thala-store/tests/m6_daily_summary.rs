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
    assert_eq!(all.reassignments.reason_unknown_attempts, 3);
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
