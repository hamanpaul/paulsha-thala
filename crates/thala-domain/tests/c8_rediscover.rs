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
    }
}

fn table_6_2_expected(facts: &RediscoverFacts) -> Vec<RediscoverOutcome> {
    use InspectOutcome as I;
    use JobStateKind as S;
    use RediscoverOutcome as O;

    let mut matches = Vec::new();
    let state = facts.sqlite_state;
    let inspect = facts.inspect.unwrap_or(I::Unreadable);
    let dead = matches!(inspect, I::Exited | I::ForeignProcess);
    let envelope = facts
        .runtime
        .as_ref()
        .map(|runtime| &runtime.envelope)
        .or_else(|| {
            (state == Some(S::Launched))
                .then_some(facts.sqlite_envelope.as_ref())
                .flatten()
        });
    let same_instance = envelope
        .is_some_and(|envelope| envelope.runtime_instance_id == facts.current_runtime_instance_id);
    let envelope_available = envelope.is_some();

    // Table 6-2 rows in priority order. Rows 2 and 3 have the same outcome but
    // remain separate predicates so the no-jobs alive/unreadable and dead cases
    // are both exercised by the exhaustive product.
    if state == Some(S::Terminal) {
        matches.push(O::NoAction); // #1
    }
    if state.is_none() && matches!(inspect, I::Alive | I::Unreadable) {
        matches.push(O::KeepForDoctor); // #2
    }
    if state.is_none() && dead {
        matches.push(O::KeepForDoctor); // #3
    }
    if state == Some(S::Ready) && facts.runtime.is_none() && !facts.launch_present {
        matches.push(if facts.runtime_dir_present {
            O::AbandonUnlaunched
        } else {
            O::NoAction
        }); // #4
    }
    if matches!(state, Some(S::Ready | S::Launched)) && envelope_available && inspect == I::Alive {
        matches.push(if same_instance {
            if state == Some(S::Ready) {
                O::Adopt(envelope.unwrap().clone())
            } else {
                O::Reattach
            }
        } else {
            O::KeepForDoctor
        }); // #5
    }
    if matches!(state, Some(S::Ready | S::Launched))
        && envelope_available
        && inspect == I::Unreadable
    {
        matches.push(O::KeepForDoctor); // #7
    }
    if state == Some(S::Ready) && envelope_available && dead && same_instance {
        matches.push(O::Adopt(envelope.unwrap().clone())); // #8
    }
    if state == Some(S::Launched)
        && envelope_available
        && dead
        && same_instance
        && facts.terminal_present
        && facts.terminal_parseable
    {
        matches.push(O::Harvestable); // #9
    }
    if state == Some(S::Launched)
        && envelope_available
        && dead
        && same_instance
        && !(facts.terminal_present && facts.terminal_parseable)
    {
        matches.push(O::ExitedWithoutTerminal); // #10
    }
    if state == Some(S::Launched) && envelope_available && dead && !same_instance {
        matches.push(O::ConfirmedAbsent); // #11
    }
    if state == Some(S::Ready) && envelope_available && dead && !same_instance {
        matches.push(O::AbandonUnlaunched); // #12
    }
    if state == Some(S::Ready)
        && facts.runtime.is_none()
        && facts.launch_present
        && facts.nonce_process_found == Some(true)
    {
        matches.push(O::KeepForDoctor); // #13
    }
    if state == Some(S::Ready)
        && facts.runtime.is_none()
        && facts.launch_present
        && facts.nonce_process_found == Some(false)
    {
        matches.push(O::AbandonUnlaunched); // #14
    }
    if state == Some(S::Ready)
        && facts.runtime.is_none()
        && facts.launch_present
        && facts.nonce_process_found.is_none()
    {
        matches.push(O::KeepForDoctor); // #15
    }
    if state == Some(S::Launched) && facts.runtime.is_none() && facts.sqlite_envelope.is_none() {
        matches.push(O::KeepForDoctor); // #16
    }
    matches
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
    assert_eq!(
        inspect_outcome(&ProcessFacts {
            readable: true,
            leader_present: true,
            leader_start_time_matches: None,
            nonce_matches: None,
            tree_member_count: Some(0),
        }),
        InspectOutcome::Unreadable,
        "missing leader start time cannot prove process exit"
    );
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
    #[derive(Clone)]
    struct Row {
        name: &'static str,
        facts: RediscoverFacts,
        expected: RediscoverOutcome,
    }
    let row = |name| Row {
        name,
        facts: facts(),
        expected: RediscoverOutcome::NoAction,
    };

    let mut terminal = row("terminal state");
    terminal.facts.sqlite_state = Some(JobStateKind::Terminal);

    let mut unknown_alive = row("job row missing while process may live");
    unknown_alive.facts.sqlite_state = None;
    unknown_alive.facts.inspect = Some(InspectOutcome::Alive);
    unknown_alive.expected = RediscoverOutcome::KeepForDoctor;

    let mut unknown_dead = row("job row missing after process exit");
    unknown_dead.facts.sqlite_state = None;
    unknown_dead.facts.inspect = Some(InspectOutcome::Exited);
    unknown_dead.expected = RediscoverOutcome::KeepForDoctor;

    let mut ready_runtime_dir_only = row("Ready with runtime directory but no launch record");
    ready_runtime_dir_only.facts.sqlite_state = Some(JobStateKind::Ready);
    ready_runtime_dir_only.facts.runtime_dir_present = true;
    ready_runtime_dir_only.facts.launch_present = false;
    ready_runtime_dir_only.facts.runtime = None;
    ready_runtime_dir_only.facts.sqlite_envelope = None;
    ready_runtime_dir_only.expected = RediscoverOutcome::AbandonUnlaunched;

    let mut launched_alive = row("Launched same instance and alive");
    launched_alive.facts.inspect = Some(InspectOutcome::Alive);
    launched_alive.expected = RediscoverOutcome::Reattach;

    let mut ready_alive = launched_alive.clone();
    ready_alive.name = "Ready same instance and alive";
    ready_alive.facts.sqlite_state = Some(JobStateKind::Ready);
    ready_alive.expected = RediscoverOutcome::Adopt(envelope("current"));

    let mut old_instance_alive = launched_alive.clone();
    old_instance_alive.name = "old instance still alive";
    old_instance_alive.facts.current_runtime_instance_id = "new-runtime".into();
    old_instance_alive.expected = RediscoverOutcome::KeepForDoctor;

    let mut unreadable = row("process observation unreadable");
    unreadable.facts.inspect = Some(InspectOutcome::Unreadable);
    unreadable.expected = RediscoverOutcome::KeepForDoctor;

    let mut ready_dead = row("Ready same instance and dead");
    ready_dead.facts.sqlite_state = Some(JobStateKind::Ready);
    ready_dead.facts.inspect = Some(InspectOutcome::Exited);
    ready_dead.expected = RediscoverOutcome::Adopt(envelope("current"));

    let mut launched_terminal = row("Launched same instance, dead, terminal parseable");
    launched_terminal.facts.inspect = Some(InspectOutcome::Exited);
    launched_terminal.facts.terminal_present = true;
    launched_terminal.facts.terminal_parseable = true;
    launched_terminal.expected = RediscoverOutcome::Harvestable;

    let mut launched_no_terminal = launched_terminal.clone();
    launched_no_terminal.name = "Launched same instance, dead, no usable terminal";
    launched_no_terminal.facts.terminal_present = false;
    launched_no_terminal.facts.terminal_parseable = false;
    launched_no_terminal.expected = RediscoverOutcome::ExitedWithoutTerminal;

    let mut launched_old_dead = launched_no_terminal.clone();
    launched_old_dead.name = "Launched old instance confirmed dead";
    launched_old_dead.facts.runtime = Some(runtime("old-runtime"));
    launched_old_dead.facts.sqlite_envelope = None;
    launched_old_dead.facts.current_runtime_instance_id = "new-runtime".into();
    launched_old_dead.expected = RediscoverOutcome::ConfirmedAbsent;

    let mut ready_old_dead = launched_old_dead.clone();
    ready_old_dead.name = "Ready old instance confirmed dead";
    ready_old_dead.facts.sqlite_state = Some(JobStateKind::Ready);
    ready_old_dead.expected = RediscoverOutcome::AbandonUnlaunched;

    let mut ready_launch_nonce_found = ready_runtime_dir_only.clone();
    ready_launch_nonce_found.name = "Ready launch record without runtime, nonce found";
    ready_launch_nonce_found.facts.runtime_dir_present = true;
    ready_launch_nonce_found.facts.launch_present = true;
    ready_launch_nonce_found.facts.nonce_process_found = Some(true);
    ready_launch_nonce_found.expected = RediscoverOutcome::KeepForDoctor;

    let mut ready_launch_nonce_absent = ready_launch_nonce_found.clone();
    ready_launch_nonce_absent.name = "Ready launch record without runtime, nonce absent";
    ready_launch_nonce_absent.facts.nonce_process_found = Some(false);
    ready_launch_nonce_absent.expected = RediscoverOutcome::AbandonUnlaunched;

    let mut ready_launch_nonce_unreadable = ready_launch_nonce_found.clone();
    ready_launch_nonce_unreadable.name = "Ready launch record without runtime, nonce scan failed";
    ready_launch_nonce_unreadable.facts.sqlite_envelope = Some(envelope("current"));
    ready_launch_nonce_unreadable.facts.inspect = Some(InspectOutcome::Alive);
    ready_launch_nonce_unreadable.facts.nonce_process_found = None;
    ready_launch_nonce_unreadable.expected = RediscoverOutcome::KeepForDoctor;

    let mut launched_no_envelope = row("Launched row without runtime or SQLite envelope");
    launched_no_envelope.facts.runtime = None;
    launched_no_envelope.facts.sqlite_envelope = None;
    launched_no_envelope.expected = RediscoverOutcome::KeepForDoctor;

    let rows = [
        terminal,
        unknown_alive,
        unknown_dead,
        ready_runtime_dir_only,
        launched_alive,
        ready_alive,
        old_instance_alive,
        unreadable,
        ready_dead,
        launched_terminal,
        launched_no_terminal,
        launched_old_dead,
        ready_old_dead,
        ready_launch_nonce_found,
        ready_launch_nonce_absent,
        ready_launch_nonce_unreadable.clone(),
        // Table 6-2's defensive missing-envelope row is also pinned independently.
    ];
    assert_eq!(rows.len(), 16);
    for row in rows {
        assert_eq!(
            rediscover_decision(&row.facts),
            row.expected,
            "{}: {:?}",
            row.name,
            row.facts
        );
    }
    assert_eq!(
        rediscover_decision(&launched_no_envelope.facts),
        launched_no_envelope.expected,
        "unlisted defensive default: {:?}",
        launched_no_envelope.facts
    );

    // An SQLite envelope belongs only to Launched. A Ready row with launch.json and no
    // runtime.json must use the nonce scan, even when SQLite happens to contain an envelope.
    assert_eq!(
        rediscover_decision(&ready_launch_nonce_unreadable.facts),
        RediscoverOutcome::KeepForDoctor
    );

    let mut unlisted_ready_without_runtime_dir = row("unlisted Ready default without runtime dir");
    unlisted_ready_without_runtime_dir.facts.sqlite_state = Some(JobStateKind::Ready);
    unlisted_ready_without_runtime_dir.facts.runtime = None;
    unlisted_ready_without_runtime_dir.facts.sqlite_envelope = Some(envelope("current"));
    unlisted_ready_without_runtime_dir.facts.launch_present = false;
    unlisted_ready_without_runtime_dir.facts.runtime_dir_present = false;
    unlisted_ready_without_runtime_dir.facts.nonce_process_found = Some(true);
    assert_eq!(
        rediscover_decision(&unlisted_ready_without_runtime_dir.facts),
        RediscoverOutcome::NoAction
    );

    let states = [
        None,
        Some(JobStateKind::Ready),
        Some(JobStateKind::Launched),
        Some(JobStateKind::Terminal),
    ];
    let inspect_values = [
        None,
        Some(InspectOutcome::Alive),
        Some(InspectOutcome::Unreadable),
        Some(InspectOutcome::Exited),
        Some(InspectOutcome::ForeignProcess),
    ];
    let terminal_values = [(false, false), (true, false), (true, true)];
    let nonce_values = [None, Some(false), Some(true)];
    let mut matrix_cases = 0usize;
    for state in states {
        for runtime_dir_present in [false, true] {
            for launch_present in [false, true] {
                for runtime_kind in 0..3 {
                    for (terminal_present, terminal_parseable) in terminal_values {
                        for instance_matches in [false, true] {
                            for inspect in inspect_values {
                                for nonce_process_found in nonce_values {
                                    let mut cell = facts();
                                    cell.sqlite_state = state;
                                    cell.runtime_dir_present = runtime_dir_present;
                                    cell.launch_present = launch_present;
                                    cell.terminal_present = terminal_present;
                                    cell.terminal_parseable = terminal_parseable;
                                    cell.current_runtime_instance_id = "current".into();
                                    cell.inspect = inspect;
                                    cell.nonce_process_found = nonce_process_found;
                                    let instance = if instance_matches { "current" } else { "old" };
                                    match runtime_kind {
                                        0 => {
                                            cell.runtime = None;
                                            cell.sqlite_envelope = None;
                                        }
                                        1 => {
                                            cell.runtime = Some(runtime(instance));
                                            cell.sqlite_envelope = None;
                                        }
                                        2 => {
                                            cell.runtime = None;
                                            cell.sqlite_envelope = Some(envelope(instance));
                                        }
                                        _ => unreachable!(),
                                    }

                                    let expected_rows = table_6_2_expected(&cell);
                                    assert_eq!(
                                        expected_rows.len(),
                                        1,
                                        "each input must hit exactly one priority row: {cell:?}"
                                    );
                                    let expected = expected_rows
                                        .first()
                                        .cloned()
                                        .unwrap_or(RediscoverOutcome::KeepForDoctor);
                                    let actual = rediscover_decision(&cell);
                                    assert_eq!(actual, expected, "table cell {cell:?}");
                                    matrix_cases += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(matrix_cases, 4_320, "complete Table 6-2 product");
}

#[test]
fn c8_unreadable_job_has_no_manual_release_and_exits_only_mechanically() {
    let mut unreadable = facts();
    unreadable.inspect = Some(InspectOutcome::Unreadable);
    unreadable.terminal_present = true;
    unreadable.terminal_parseable = true;
    assert_eq!(
        rediscover_decision(&unreadable),
        RediscoverOutcome::KeepForDoctor
    );

    let mut mechanically_exited = facts();
    mechanically_exited.inspect = Some(InspectOutcome::Exited);
    mechanically_exited.terminal_present = true;
    mechanically_exited.terminal_parseable = true;
    assert_eq!(
        rediscover_decision(&mechanically_exited),
        RediscoverOutcome::Harvestable
    );
    mechanically_exited.current_runtime_instance_id = "after-restart".into();
    assert_eq!(
        rediscover_decision(&mechanically_exited),
        RediscoverOutcome::ConfirmedAbsent
    );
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
                 cancel_requested in any::<bool>())| {
        let mut f = facts();
        f.sqlite_state = state;
        f.inspect = Some(inspect);
        f.runtime_dir_present = runtime_dir_present;
        f.launch_present = launch_present;
        f.nonce_process_found = nonce_process_found;
        f.terminal_present = terminal_present;
        f.terminal_parseable = terminal_parseable;
        f.cancel_requested = cancel_requested;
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
        if inspect == InspectOutcome::Unreadable {
            prop_assert_ne!(&outcome, &RediscoverOutcome::ConfirmedAbsent);
        }
        let identity_source_present = match state {
            Some(JobStateKind::Ready) => matches!(runtime_kind, 1 | 3),
            Some(JobStateKind::Launched) => runtime_kind != 0,
            Some(JobStateKind::Terminal) | None => false,
        };
        if !instance_matches
            && identity_source_present
            && matches!(inspect, InspectOutcome::Alive | InspectOutcome::Unreadable)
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
        if matches!(runtime_kind, 1 | 3)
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

    let (source_changed, created) =
        runtime_instance_for(Some(&prev), RuntimeInstanceSource::Injected, "boot-1", 101);
    assert!(
        created,
        "the source is part of the runtime-instance identity"
    );
    assert_eq!(source_changed.source, RuntimeInstanceSource::Injected);
    assert_eq!(source_changed.epoch, "boot-1");
    assert_ne!(source_changed.runtime_instance_id, prev.runtime_instance_id);

    let (same_key_later, created) =
        runtime_instance_for(None, RuntimeInstanceSource::BootEpoch, "boot-2", 999);
    assert!(created);
    assert_eq!(same_key_later.runtime_instance_id, new.runtime_instance_id);
    assert_ne!(same_key_later.created_unix, new.created_unix);
}
