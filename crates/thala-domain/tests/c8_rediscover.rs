use proptest::prelude::*;
use std::collections::BTreeSet;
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
    fn table_expected(input: &RediscoverFacts, same_instance: bool) -> RediscoverOutcome {
        use InspectOutcome as I;
        use JobStateKind as S;
        use RediscoverOutcome as O;

        // Independent oracle copied from the row precedence in spec table 6-2.
        match input.sqlite_state {
            Some(S::Terminal) => return O::NoAction,
            None => return O::KeepForDoctor,
            Some(S::Ready) | Some(S::Launched) => {}
        }
        let state = input.sqlite_state.expect("nonterminal row state");
        let envelope = input
            .runtime
            .as_ref()
            .map(|runtime| runtime.envelope.clone())
            .or_else(|| input.sqlite_envelope.clone());

        if state == S::Ready && envelope.is_none() {
            if !input.launch_present {
                return if input.runtime_dir_present {
                    O::AbandonUnlaunched
                } else {
                    O::NoAction
                };
            }
            return match input.nonce_process_found {
                Some(false) => O::AbandonUnlaunched,
                Some(true) | None => O::KeepForDoctor,
            };
        }
        if state == S::Launched && envelope.is_none() {
            return O::KeepForDoctor;
        }

        match input.inspect.unwrap_or(I::Unreadable) {
            I::Alive if !same_instance => O::KeepForDoctor,
            I::Alive if state == S::Ready => O::Adopt(envelope.expect("table row has envelope")),
            I::Alive => O::Reattach,
            I::Unreadable => O::KeepForDoctor,
            I::Exited | I::ForeignProcess if !same_instance && state == S::Launched => {
                O::ConfirmedAbsent
            }
            I::Exited | I::ForeignProcess if !same_instance => O::AbandonUnlaunched,
            I::Exited | I::ForeignProcess if state == S::Ready => {
                O::Adopt(envelope.expect("table row has envelope"))
            }
            I::Exited | I::ForeignProcess if input.terminal_present && input.terminal_parseable => {
                O::Harvestable
            }
            I::Exited | I::ForeignProcess => O::ExitedWithoutTerminal,
        }
    }

    let states = [
        None,
        Some(JobStateKind::Ready),
        Some(JobStateKind::Launched),
        Some(JobStateKind::Terminal),
    ];
    let inspect_values = [
        None,
        Some(InspectOutcome::Alive),
        Some(InspectOutcome::Exited),
        Some(InspectOutcome::ForeignProcess),
        Some(InspectOutcome::Unreadable),
    ];
    let terminal_values = [(false, false), (true, false), (true, true)];
    let nonce_values = [Some(true), Some(false), None];
    let mut unique_inputs = BTreeSet::new();
    let mut combinations = 0usize;

    for state in states {
        for runtime_dir_present in [false, true] {
            for launch_present in [false, true] {
                for envelope_source in ["runtime", "sqlite", "none"] {
                    for (terminal_present, terminal_parseable) in terminal_values {
                        for same_instance in [false, true] {
                            for inspect in inspect_values {
                                for nonce_process_found in nonce_values {
                                    let mut input = facts();
                                    input.sqlite_state = state;
                                    input.runtime_dir_present = runtime_dir_present;
                                    input.launch_present = launch_present;
                                    input.runtime =
                                        (envelope_source == "runtime").then(|| runtime("current"));
                                    input.sqlite_envelope =
                                        (envelope_source == "sqlite").then(|| envelope("current"));
                                    input.terminal_present = terminal_present;
                                    input.terminal_parseable = terminal_parseable;
                                    input.current_runtime_instance_id = if same_instance {
                                        "current".into()
                                    } else {
                                        "other-runtime".into()
                                    };
                                    input.inspect = inspect;
                                    input.nonce_process_found = nonce_process_found;
                                    let key = serde_json::to_string(&input).unwrap();
                                    assert!(
                                        unique_inputs.insert(key),
                                        "duplicate rediscover table input"
                                    );
                                    let expected = table_expected(&input, same_instance);
                                    assert_eq!(
                                        rediscover_decision(&input),
                                        expected,
                                        "input={input:?}"
                                    );
                                    combinations += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    assert_eq!(combinations, 4_320);
    assert_eq!(unique_inputs.len(), combinations);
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
        if !instance_matches
            && runtime_kind != 0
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
