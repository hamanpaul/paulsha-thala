use thala_domain::authorization::AgentModel;
use thala_domain::ids::JobId;
use thala_domain::job::JobIsolation;
use thala_domain::job::{
    inspect_outcome, rediscover_decision, runtime_instance_for, InspectOutcome, JobRef,
    JobStateKind, ProcessFacts, ProcessTreeRef, RediscoverFacts, RediscoverOutcome,
    RuntimeEnvelope, RuntimeInstanceRecord, RuntimeInstanceSource, RuntimeRecord,
};

fn envelope(instance: &str) -> RuntimeEnvelope {
    RuntimeEnvelope {
        runtime_instance_id: instance.to_owned(),
        pid: 42,
        process_start_time: 100,
        process_group_id: 42,
        nonce: "nonce".into(),
    }
}

fn runtime(instance: &str) -> RuntimeRecord {
    RuntimeRecord {
        format_version: 1,
        job: JobRef {
            job: JobId::from("job"),
            attempt: 1,
        },
        envelope: envelope(instance),
        resolved_agent_model: AgentModel {
            harness: "codex".into(),
            model: "model".into(),
        },
        process_tree: ProcessTreeRef::ProcessGroup { pgid: 42 },
        isolation: JobIsolation::SameUidOptIn,
        launched_unix: 10,
    }
}

fn facts() -> RediscoverFacts {
    let runtime = runtime("current");
    RediscoverFacts {
        job: runtime.job.clone(),
        sqlite_state: Some(JobStateKind::Launched),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(runtime.clone()),
        sqlite_envelope: Some(runtime.envelope.clone()),
        terminal_present: false,
        terminal_parseable: false,
        inspect: Some(InspectOutcome::Exited),
        nonce_process_found: None,
        current_runtime_instance_id: "current".into(),
        cancel_requested: false,
        manual_absent_confirmed: false,
    }
}

#[test]
fn c8_pure_inspect_outcome_table() {
    let rows = [
        (
            ProcessFacts {
                readable: true,
                leader_present: true,
                leader_start_time_matches: Some(true),
                nonce_matches: Some(true),
                tree_member_count: Some(1),
            },
            InspectOutcome::Alive,
        ),
        (
            ProcessFacts {
                readable: true,
                leader_present: false,
                leader_start_time_matches: None,
                nonce_matches: None,
                tree_member_count: Some(0),
            },
            InspectOutcome::Exited,
        ),
        (
            ProcessFacts {
                readable: true,
                leader_present: false,
                leader_start_time_matches: None,
                nonce_matches: None,
                tree_member_count: Some(2),
            },
            InspectOutcome::Alive,
        ),
        (
            ProcessFacts {
                readable: true,
                leader_present: true,
                leader_start_time_matches: Some(false),
                nonce_matches: None,
                tree_member_count: Some(0),
            },
            InspectOutcome::ForeignProcess,
        ),
        (
            ProcessFacts {
                readable: true,
                leader_present: true,
                leader_start_time_matches: Some(false),
                nonce_matches: Some(false),
                tree_member_count: Some(1),
            },
            InspectOutcome::Alive,
        ),
        (
            ProcessFacts {
                readable: false,
                leader_present: false,
                leader_start_time_matches: None,
                nonce_matches: None,
                tree_member_count: None,
            },
            InspectOutcome::Unreadable,
        ),
    ];
    for (input, expected) in rows {
        assert_eq!(inspect_outcome(&input), expected);
    }
}

#[test]
fn c8_rediscover_decision_exhaustive_table() {
    let mut cases = vec![(facts(), RediscoverOutcome::ExitedWithoutTerminal)];
    let mut f = facts();
    f.terminal_present = true;
    f.terminal_parseable = true;
    cases.push((f, RediscoverOutcome::Harvestable));
    let mut f = facts();
    f.inspect = Some(InspectOutcome::Alive);
    cases.push((f, RediscoverOutcome::Reattach));
    let mut f = facts();
    f.inspect = Some(InspectOutcome::Unreadable);
    cases.push((f, RediscoverOutcome::KeepForDoctor));
    let mut f = facts();
    f.current_runtime_instance_id = "new".into();
    cases.push((f, RediscoverOutcome::ConfirmedAbsent));
    let mut f = facts();
    f.sqlite_state = Some(JobStateKind::Terminal);
    cases.push((f, RediscoverOutcome::NoAction));
    let mut f = facts();
    f.sqlite_state = Some(JobStateKind::Ready);
    f.current_runtime_instance_id = "new".into();
    cases.push((f, RediscoverOutcome::AbandonUnlaunched));
    let mut f = facts();
    f.sqlite_state = Some(JobStateKind::Ready);
    cases.push((f, RediscoverOutcome::Adopt(envelope("current"))));
    let mut f = facts();
    f.sqlite_state = Some(JobStateKind::Ready);
    f.runtime = None;
    f.sqlite_envelope = None;
    f.runtime_dir_present = false;
    f.launch_present = false;
    f.inspect = None;
    cases.push((f, RediscoverOutcome::NoAction));
    let mut f = facts();
    f.sqlite_state = None;
    f.inspect = Some(InspectOutcome::Alive);
    cases.push((f, RediscoverOutcome::KeepForDoctor));
    let mut f = facts();
    f.sqlite_state = Some(JobStateKind::Ready);
    f.runtime = None;
    f.sqlite_envelope = None;
    f.launch_present = true;
    f.nonce_process_found = Some(true);
    f.inspect = None;
    cases.push((f, RediscoverOutcome::KeepForDoctor));
    for (input, expected) in cases {
        assert_eq!(rediscover_decision(&input), expected);
    }
}

#[test]
fn c8_rediscover_cartesian_product_matches_priority_table() {
    let states = [
        None,
        Some(JobStateKind::Ready),
        Some(JobStateKind::Launched),
        Some(JobStateKind::Terminal),
    ];
    let inspections = [
        None,
        Some(InspectOutcome::Alive),
        Some(InspectOutcome::Unreadable),
        Some(InspectOutcome::Exited),
        Some(InspectOutcome::ForeignProcess),
    ];
    for state in states {
        for runtime_dir_present in [false, true] {
            for launch_present in [false, true] {
                for env_kind in 0..3 {
                    for terminal in [(false, false), (true, false), (true, true)] {
                        for same_instance in [false, true] {
                            for inspect in inspections {
                                for nonce_process_found in [None, Some(false), Some(true)] {
                                    for manual_absent_confirmed in [false, true] {
                                        let mut row = facts();
                                        row.sqlite_state = state;
                                        row.runtime_dir_present = runtime_dir_present;
                                        row.launch_present = launch_present;
                                        row.terminal_present = terminal.0;
                                        row.terminal_parseable = terminal.1;
                                        row.current_runtime_instance_id =
                                            if same_instance { "current" } else { "other" }.into();
                                        row.inspect = inspect;
                                        row.nonce_process_found = nonce_process_found;
                                        row.manual_absent_confirmed = manual_absent_confirmed;
                                        match env_kind {
                                            0 => {
                                                row.runtime = None;
                                                row.sqlite_envelope = None;
                                            }
                                            1 => {
                                                row.runtime = Some(runtime("current"));
                                                row.sqlite_envelope = None;
                                            }
                                            2 => {
                                                row.runtime = None;
                                                row.sqlite_envelope = Some(envelope("current"));
                                            }
                                            _ => unreachable!(),
                                        }
                                        if !same_instance && env_kind != 0 {
                                            if let Some(runtime) = &mut row.runtime {
                                                runtime.envelope.runtime_instance_id = "old".into();
                                            }
                                            if let Some(envelope) = &mut row.sqlite_envelope {
                                                envelope.runtime_instance_id = "old".into();
                                            }
                                        }
                                        let expected = expected_rediscover(&row);
                                        assert_eq!(rediscover_decision(&row), expected, "state={state:?}, runtime_dir={runtime_dir_present}, launch={launch_present}, env={env_kind}, terminal={terminal:?}, same={same_instance}, inspect={inspect:?}, scan={nonce_process_found:?}, confirmed={manual_absent_confirmed}");
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn expected_rediscover(f: &RediscoverFacts) -> RediscoverOutcome {
    use InspectOutcome as I;
    use JobStateKind as S;
    use RediscoverOutcome as O;
    match f.sqlite_state {
        Some(S::Terminal) => return O::NoAction,
        None => return O::KeepForDoctor,
        _ => {}
    }
    let state = f.sqlite_state.unwrap();
    let envelope = f
        .runtime
        .as_ref()
        .map(|r| &r.envelope)
        .or(f.sqlite_envelope.as_ref());
    if envelope.is_none() {
        if state == S::Launched {
            return O::KeepForDoctor;
        }
        if f.launch_present {
            return if f.nonce_process_found == Some(false) {
                O::AbandonUnlaunched
            } else {
                O::KeepForDoctor
            };
        }
        return if f.runtime_dir_present {
            O::AbandonUnlaunched
        } else {
            O::NoAction
        };
    }
    let envelope = envelope.unwrap();
    let same = envelope.runtime_instance_id == f.current_runtime_instance_id;
    match f.inspect.unwrap_or(I::Unreadable) {
        I::Alive => {
            if !same {
                O::KeepForDoctor
            } else if state == S::Ready {
                O::Adopt(envelope.clone())
            } else {
                O::Reattach
            }
        }
        I::Unreadable if !(f.manual_absent_confirmed && state == S::Launched) => O::KeepForDoctor,
        I::Unreadable | I::Exited | I::ForeignProcess => {
            if !same {
                if state == S::Launched {
                    O::ConfirmedAbsent
                } else {
                    O::AbandonUnlaunched
                }
            } else if state == S::Ready {
                O::Adopt(envelope.clone())
            } else if f.terminal_present && f.terminal_parseable {
                O::Harvestable
            } else {
                O::ExitedWithoutTerminal
            }
        }
    }
}

#[test]
fn c8_rediscover_decision_property() {
    let mut f = facts();
    f.current_runtime_instance_id = "old".into();
    for inspect in [InspectOutcome::Alive, InspectOutcome::Unreadable] {
        f.inspect = Some(inspect);
        assert_ne!(rediscover_decision(&f), RediscoverOutcome::ConfirmedAbsent);
    }
    f.inspect = Some(InspectOutcome::ForeignProcess);
    assert_eq!(rediscover_decision(&f), RediscoverOutcome::ConfirmedAbsent);
}

#[test]
fn c8_pid_reused_tree_nonempty_or_unreadable_never_confirms_exit() {
    let mut f = facts();
    f.current_runtime_instance_id = "new".into();
    for inspect in [InspectOutcome::Alive, InspectOutcome::Unreadable] {
        f.inspect = Some(inspect);
        assert_ne!(rediscover_decision(&f), RediscoverOutcome::ConfirmedAbsent);
        assert_ne!(rediscover_decision(&f), RediscoverOutcome::Harvestable);
    }
}

#[test]
fn s17c_8_pure_runtime_instance_for_table() {
    let prev = RuntimeInstanceRecord {
        runtime_instance_id: "existing".into(),
        source: RuntimeInstanceSource::BootEpoch,
        epoch: "boot-1".into(),
        created_unix: 5,
    };
    let (same, created) =
        runtime_instance_for(Some(&prev), RuntimeInstanceSource::BootEpoch, "boot-1", 99);
    assert_eq!(same, prev);
    assert!(!created);

    let (new, created) =
        runtime_instance_for(Some(&prev), RuntimeInstanceSource::BootEpoch, "boot-2", 100);
    assert!(created);
    assert_ne!(new.runtime_instance_id, prev.runtime_instance_id);
    assert_eq!(new.epoch, "boot-2");
    assert_eq!(new.created_unix, 100);
    assert!(new.runtime_instance_id.starts_with("ri-"));
}
