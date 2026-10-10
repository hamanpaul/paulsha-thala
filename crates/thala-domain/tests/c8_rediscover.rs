use proptest::prelude::*;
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
                readable: true,
                leader_present: true,
                leader_start_time_matches: Some(false),
                nonce_matches: None,
                tree_member_count: Some(1),
            },
            InspectOutcome::Alive,
        ),
        (
            ProcessFacts {
                readable: true,
                leader_present: true,
                leader_start_time_matches: Some(false),
                nonce_matches: None,
                tree_member_count: None,
            },
            InspectOutcome::Unreadable,
        ),
        (
            ProcessFacts {
                readable: true,
                leader_present: true,
                leader_start_time_matches: Some(true),
                nonce_matches: None,
                tree_member_count: Some(1),
            },
            InspectOutcome::Unreadable,
        ),
        (
            ProcessFacts {
                readable: true,
                leader_present: true,
                leader_start_time_matches: Some(true),
                nonce_matches: Some(true),
                tree_member_count: None,
            },
            InspectOutcome::Alive,
        ),
        (
            ProcessFacts {
                readable: true,
                leader_present: true,
                leader_start_time_matches: Some(true),
                nonce_matches: Some(false),
                tree_member_count: Some(0),
            },
            InspectOutcome::ForeignProcess,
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
    for missing in [
        ProcessFacts {
            readable: true,
            leader_present: true,
            leader_start_time_matches: None,
            nonce_matches: None,
            tree_member_count: Some(0),
        },
        ProcessFacts {
            readable: true,
            leader_present: true,
            leader_start_time_matches: Some(true),
            nonce_matches: None,
            tree_member_count: Some(0),
        },
        ProcessFacts {
            readable: true,
            leader_present: true,
            leader_start_time_matches: Some(false),
            nonce_matches: None,
            tree_member_count: None,
        },
    ] {
        assert_ne!(inspect_outcome(&missing), InspectOutcome::Exited);
    }
    for (tree_member_count, expected) in [
        (Some(0), InspectOutcome::ForeignProcess),
        (Some(1), InspectOutcome::Alive),
        (None, InspectOutcome::Unreadable),
    ] {
        assert_eq!(
            inspect_outcome(&ProcessFacts {
                readable: true,
                leader_present: true,
                leader_start_time_matches: Some(false),
                nonce_matches: None,
                tree_member_count,
            }),
            expected
        );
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
    f.runtime_dir_present = false;
    f.launch_present = false;
    f.inspect = None;
    cases.push((f, RediscoverOutcome::NoAction));
    let mut f = facts();
    f.sqlite_state = Some(JobStateKind::Ready);
    f.runtime = None;
    f.sqlite_envelope = None;
    f.runtime_dir_present = true;
    f.launch_present = false;
    f.inspect = None;
    cases.push((f, RediscoverOutcome::AbandonUnlaunched));
    let mut f = facts();
    f.sqlite_state = None;
    f.inspect = Some(InspectOutcome::Exited);
    cases.push((f, RediscoverOutcome::KeepForDoctor));
    let mut f = facts();
    f.sqlite_state = Some(JobStateKind::Ready);
    f.current_runtime_instance_id = "old".into();
    f.inspect = Some(InspectOutcome::Alive);
    cases.push((f, RediscoverOutcome::KeepForDoctor));
    let mut f = facts();
    f.sqlite_state = Some(JobStateKind::Launched);
    f.current_runtime_instance_id = "old".into();
    f.inspect = Some(InspectOutcome::Exited);
    cases.push((f, RediscoverOutcome::ConfirmedAbsent));
    let mut f = facts();
    f.sqlite_state = Some(JobStateKind::Ready);
    f.current_runtime_instance_id = "old".into();
    f.inspect = Some(InspectOutcome::Exited);
    cases.push((f, RediscoverOutcome::AbandonUnlaunched));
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

    // Table 6-2 rows 2-3: orphaned runtime facts never authorize reclaiming a process.
    let mut orphan = facts();
    orphan.sqlite_state = None;
    orphan.inspect = Some(InspectOutcome::Alive);
    assert_eq!(
        rediscover_decision(&orphan),
        RediscoverOutcome::KeepForDoctor
    );
    orphan.inspect = Some(InspectOutcome::Unreadable);
    assert_eq!(
        rediscover_decision(&orphan),
        RediscoverOutcome::KeepForDoctor
    );
    orphan.inspect = Some(InspectOutcome::ForeignProcess);
    assert_eq!(
        rediscover_decision(&orphan),
        RediscoverOutcome::KeepForDoctor
    );

    // Table 6-2 row 5: a same-instance Ready job with a live envelope is adopted.
    let mut ready_alive = facts();
    ready_alive.sqlite_state = Some(JobStateKind::Ready);
    ready_alive.inspect = Some(InspectOutcome::Alive);
    assert_eq!(
        rediscover_decision(&ready_alive),
        RediscoverOutcome::Adopt(envelope("current"))
    );

    // Table 6-2 row 6: explicit owner confirmation resolves an unreadable launched job.
    let mut confirmed = facts();
    confirmed.inspect = Some(InspectOutcome::Unreadable);
    confirmed.manual_absent_confirmed = true;
    confirmed.terminal_present = true;
    confirmed.terminal_parseable = true;
    assert_eq!(
        rediscover_decision(&confirmed),
        RediscoverOutcome::Harvestable
    );
    confirmed.terminal_parseable = false;
    assert_eq!(
        rediscover_decision(&confirmed),
        RediscoverOutcome::ExitedWithoutTerminal
    );

    // Table 6-2 row 10: a present but malformed terminal is treated as unavailable.
    let mut malformed_terminal = facts();
    malformed_terminal.terminal_present = true;
    malformed_terminal.terminal_parseable = false;
    assert_eq!(
        rediscover_decision(&malformed_terminal),
        RediscoverOutcome::ExitedWithoutTerminal
    );

    // Table 6-2 rows 13-15: the launch.json nonce scan distinguishes found, absent, unreadable.
    let mut launch_without_envelope = facts();
    launch_without_envelope.sqlite_state = Some(JobStateKind::Ready);
    launch_without_envelope.runtime = None;
    launch_without_envelope.sqlite_envelope = None;
    launch_without_envelope.inspect = None;
    launch_without_envelope.launch_present = true;
    launch_without_envelope.nonce_process_found = Some(true);
    assert_eq!(
        rediscover_decision(&launch_without_envelope),
        RediscoverOutcome::KeepForDoctor
    );
    launch_without_envelope.nonce_process_found = Some(false);
    assert_eq!(
        rediscover_decision(&launch_without_envelope),
        RediscoverOutcome::AbandonUnlaunched
    );
    launch_without_envelope.nonce_process_found = None;
    assert_eq!(
        rediscover_decision(&launch_without_envelope),
        RediscoverOutcome::KeepForDoctor
    );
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
    let state = f.sqlite_state;
    let envelope = f
        .runtime
        .as_ref()
        .map(|r| &r.envelope)
        .or(f.sqlite_envelope.as_ref());
    let inspect = f.inspect.unwrap_or(I::Unreadable);
    let state_has_no_job_row = state.is_none();
    let inspect_proves_absence = matches!(inspect, I::Exited | I::ForeignProcess)
        || (inspect == I::Unreadable && f.manual_absent_confirmed && state == Some(S::Launched));

    // These predicates correspond directly to numbered rows in spec table 6-2.
    if state == Some(S::Terminal) {
        return O::NoAction; // row 1
    }
    if state_has_no_job_row {
        return O::KeepForDoctor; // rows 2-3: never kill or mutate an unowned job
    }
    if state == Some(S::Launched) && envelope.is_none() {
        return O::KeepForDoctor; // row 16: defensive impossible state
    }
    if state == Some(S::Ready) && envelope.is_none() {
        if !f.launch_present && !f.runtime_dir_present {
            return O::NoAction; // row 4, ordinary pending Ready
        }
        if !f.launch_present || f.nonce_process_found == Some(false) {
            return O::AbandonUnlaunched; // rows 4 and 14
        }
        return O::KeepForDoctor; // rows 13 and 15
    }

    let envelope = envelope.expect("rows 5-12 require runtime or SQLite envelope");
    let same_instance = envelope.runtime_instance_id == f.current_runtime_instance_id;
    if inspect == I::Alive {
        if !same_instance {
            return O::KeepForDoctor; // row 5, old instance still alive
        }
        return if state == Some(S::Ready) {
            O::Adopt(envelope.clone()) // row 5
        } else {
            O::Reattach // row 5
        };
    }
    if inspect == I::Unreadable && !inspect_proves_absence {
        return O::KeepForDoctor; // row 7
    }
    if state == Some(S::Ready) && same_instance {
        return O::Adopt(envelope.clone()); // rows 6 and 8
    }
    if state == Some(S::Launched) && same_instance {
        return if f.terminal_present && f.terminal_parseable {
            O::Harvestable // row 9
        } else {
            O::ExitedWithoutTerminal // row 10
        };
    }
    if state == Some(S::Launched) {
        O::ConfirmedAbsent // row 11
    } else {
        O::AbandonUnlaunched // row 12
    }
}

#[test]
fn c8_inspect_outcome_property_requires_complete_exit_evidence() {
    proptest!(|(readable in any::<bool>(),
                 leader_present in any::<bool>(),
                 leader_start_time_matches in prop_oneof![Just(None), any::<bool>().prop_map(Some)],
                 nonce_matches in prop_oneof![Just(None), any::<bool>().prop_map(Some)],
                 tree_member_count in prop_oneof![Just(None), (0u32..4).prop_map(Some)])| {
        let facts = ProcessFacts {
            readable,
            leader_present,
            leader_start_time_matches,
            nonce_matches,
            tree_member_count,
        };
        let outcome = inspect_outcome(&facts);
        if outcome == InspectOutcome::Exited {
            prop_assert!(readable && !leader_present && tree_member_count == Some(0));
        }
        if outcome == InspectOutcome::ForeignProcess {
            prop_assert!(
                readable
                    && leader_present
                    && tree_member_count == Some(0)
                    && (leader_start_time_matches == Some(false)
                        || (leader_start_time_matches == Some(true)
                            && nonce_matches == Some(false)))
            );
        }
        if leader_present
            && (leader_start_time_matches.is_none()
                || (leader_start_time_matches == Some(true) && nonce_matches.is_none()))
        {
            prop_assert_ne!(outcome, InspectOutcome::Exited);
        }
        if !readable {
            prop_assert_eq!(outcome, InspectOutcome::Unreadable);
        }
    });
}

#[test]
fn c8_rediscover_decision_property() {
    proptest!(|(state in prop_oneof![Just(None), Just(Some(JobStateKind::Ready)), Just(Some(JobStateKind::Launched)), Just(Some(JobStateKind::Terminal))],
                 inspect in prop_oneof![Just(InspectOutcome::Alive), Just(InspectOutcome::Unreadable), Just(InspectOutcome::Exited), Just(InspectOutcome::ForeignProcess)],
                 instance_matches in any::<bool>(),
                 runtime_kind in 0u8..4,
                 runtime_dir_present in any::<bool>(),
                 launch_present in any::<bool>(),
                 nonce_process_found in prop_oneof![Just(None), Just(Some(false)), Just(Some(true))],
                 terminal_present in any::<bool>(),
                 terminal_parseable in any::<bool>(),
                 cancel_requested in any::<bool>(),
                 manual_confirmed in any::<bool>())| {
        let mut f = facts();
        f.sqlite_state = state;
        f.inspect = Some(inspect);
        f.runtime_dir_present = runtime_dir_present;
        f.launch_present = launch_present;
        f.nonce_process_found = nonce_process_found;
        f.terminal_present = terminal_present;
        f.terminal_parseable = terminal_parseable;
        f.cancel_requested = cancel_requested;
        f.manual_absent_confirmed = manual_confirmed;
        let instance = if instance_matches { "current" } else { "old" };
        match runtime_kind {
            0 => {
                f.runtime = None;
                f.sqlite_envelope = None;
            }
            1 => {
                f.runtime = Some(runtime(instance));
                f.sqlite_envelope = None;
            }
            2 => {
                f.runtime = None;
                let mut value = envelope("current");
                value.runtime_instance_id = instance.into();
                f.sqlite_envelope = Some(value);
            }
            3 => {
                f.runtime = Some(runtime(instance));
                let mut value = envelope("current");
                value.runtime_instance_id = instance.into();
                f.sqlite_envelope = Some(value);
            }
            _ => unreachable!(),
        }
        let outcome = rediscover_decision(&f);
        if inspect == InspectOutcome::ForeignProcess {
            prop_assert_ne!(&outcome, &RediscoverOutcome::Reattach);
        }
        if inspect == InspectOutcome::Alive {
            prop_assert_ne!(&outcome, &RediscoverOutcome::Harvestable);
            prop_assert_ne!(&outcome, &RediscoverOutcome::ExitedWithoutTerminal);
        }
        if inspect == InspectOutcome::Unreadable && !manual_confirmed {
            prop_assert_ne!(&outcome, &RediscoverOutcome::ConfirmedAbsent);
        }
        if !instance_matches
            && runtime_kind != 0
            && matches!(inspect, InspectOutcome::Alive | InspectOutcome::Unreadable)
            && !manual_confirmed
            && matches!(state, Some(JobStateKind::Ready | JobStateKind::Launched))
        {
            prop_assert_eq!(&outcome, &RediscoverOutcome::KeepForDoctor);
        }
        if runtime_kind != 0
            && state == Some(JobStateKind::Launched)
            && !instance_matches
            && matches!(inspect, InspectOutcome::Exited | InspectOutcome::ForeignProcess)
        {
            prop_assert_eq!(&outcome, &RediscoverOutcome::ConfirmedAbsent);
        }
        if runtime_kind != 0
            && state == Some(JobStateKind::Ready)
            && !instance_matches
            && matches!(inspect, InspectOutcome::Exited | InspectOutcome::ForeignProcess)
        {
            prop_assert_eq!(&outcome, &RediscoverOutcome::AbandonUnlaunched);
        }
    });
}

#[test]
fn c8_pid_reused_tree_nonempty_or_unreadable_never_confirms_exit() {
    for (tree_member_count, expected_inspect) in [
        (Some(1), InspectOutcome::Alive),
        (None, InspectOutcome::Unreadable),
    ] {
        let inspected = inspect_outcome(&ProcessFacts {
            readable: true,
            leader_present: true,
            leader_start_time_matches: Some(false),
            nonce_matches: None,
            tree_member_count,
        });
        assert_eq!(inspected, expected_inspect);
        let mut f = facts();
        f.sqlite_state = Some(JobStateKind::Launched);
        f.current_runtime_instance_id = "new".into();
        f.inspect = Some(inspected);
        assert_eq!(rediscover_decision(&f), RediscoverOutcome::KeepForDoctor);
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
    assert_eq!(new.runtime_instance_id.len(), 19);
    assert!(new.runtime_instance_id.starts_with("ri-"));
    assert!(new.runtime_instance_id[3..]
        .bytes()
        .all(|byte| byte.is_ascii_hexdigit()));

    let (same_key_later, created) =
        runtime_instance_for(None, RuntimeInstanceSource::BootEpoch, "boot-2", 999);
    assert!(created);
    assert_eq!(same_key_later.runtime_instance_id, new.runtime_instance_id);
    assert_ne!(same_key_later.created_unix, new.created_unix);
}
