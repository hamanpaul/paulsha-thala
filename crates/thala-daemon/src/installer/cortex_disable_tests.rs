use super::cortex_disable::*;

#[test]
fn rejects_unknown_inventory_fields() {
    assert!(serde_json::from_str::<DisableInventoryRecord>(
        r#"{"schema_version":1,"unknown":true}"#
    )
    .is_err());
}

fn sample() -> DisableInventoryRecord {
    let entrypoint = super::cortex_inventory::EntrypointDisableRecord {
        block_method: "停用".into(),
        applicable_identities: "user".into(),
        verify_method: "檢查".into(),
    };
    let entry = |id: &str, kind| DisableEntryRecord {
        id: id.into(),
        entrypoint: entrypoint.clone(),
        kind,
    };
    DisableInventoryRecord {
        schema_version: 1,
        entries: vec![
            entry("monitor", DisableEntryKind::UserService { unit: "cortex-monitor.service".into(), wants: Some("~/.config/systemd/user/default.target.wants/cortex-monitor.service".into()) }),
            entry("timer", DisableEntryKind::UserTimer { unit: "cortex-manager.timer".into(), wants: "~/.config/systemd/user/timers.target.wants/cortex-manager.timer".into(), service: "cortex-manager.service".into() }),
            entry("manager", DisableEntryKind::UserService { unit: "cortex-manager.service".into(), wants: None }),
            entry("venv-package", DisableEntryKind::ProgramCopy { path: "~/projects/paulshaclaw/.venv/lib/python3.12/site-packages/paulsha_cortex".into(), directory: true }),
            entry("venv-bin", DisableEntryKind::ProgramCopy { path: "~/projects/paulshaclaw/.venv/bin/cortex".into(), directory: false }),
            entry("pipx-package", DisableEntryKind::ProgramCopy { path: "~/.local/share/pipx/venvs/paulsha-cortex/lib/python3.12/site-packages/paulsha_cortex".into(), directory: true }),
            entry("pipx-bin", DisableEntryKind::ProgramCopy { path: "~/.local/share/pipx/venvs/paulsha-cortex/bin/cortex".into(), directory: false }),
        ],
        protected_paths: vec!["~/projects/paulshaclaw/.venv".into(), "~/projects/paulshaclaw/.venv/bin/psc".into(), "~/.local/bin/psc".into()],
        content_checks: vec![ContentCheckRecord { path: "~/projects/paulshaclaw/scripts/start.sh".into(), forbidden: vec!["paulsha_cortex".into()] }],
        legacy_command_fragments: vec!["psc".into()], migrated_since_unix: 100, cortex_command_marker: "paulsha_cortex".into(),
    }
}

#[test]
fn gb10_plan_and_validation() {
    let inventory = sample();
    let roundtrip = serde_json::to_string(&inventory).unwrap();
    assert!(serde_json::from_str::<DisableInventoryRecord>(&roundtrip).is_ok());
    let steps = disable_plan(&inventory).unwrap();
    println!("{steps:#?}");
    assert_eq!(
        steps,
        vec![
            DisableStepRecord::ContentCheck(inventory.content_checks[0].path.clone()),
            DisableStepRecord::LegacyProcesses,
            DisableStepRecord::StopDisable("timer".into()),
            DisableStepRecord::StopDisable("manager".into()),
            DisableStepRecord::StopDisable("monitor".into()),
            DisableStepRecord::Restrict("venv-package".into()),
            DisableStepRecord::Restrict("venv-bin".into()),
            DisableStepRecord::Restrict("pipx-package".into()),
            DisableStepRecord::Restrict("pipx-bin".into()),
            DisableStepRecord::StopCortexProcesses,
            DisableStepRecord::Verify("monitor".into()),
            DisableStepRecord::Verify("timer".into()),
            DisableStepRecord::Verify("manager".into()),
            DisableStepRecord::Verify("venv-package".into()),
            DisableStepRecord::Verify("venv-bin".into()),
            DisableStepRecord::Verify("pipx-package".into()),
            DisableStepRecord::Verify("pipx-bin".into()),
        ]
    );
    for path in [
        "~/projects/paulshaclaw/.venv",
        "~/projects/paulshaclaw/.venv/bin/psc",
        "~/.local/bin/psc",
        "~/projects",
        "~/.agents",
        "relative",
    ] {
        let mut bad = sample();
        bad.entries[3].kind = DisableEntryKind::ProgramCopy {
            path: path.into(),
            directory: true,
        };
        assert!(validate_disable_inventory(&bad).is_err(), "{path}");
    }
    let mut bad = sample();
    bad.entries[1].id = "monitor".into();
    assert!(validate_disable_inventory(&bad).is_err());
    let mut bad = sample();
    bad.entries[1].kind = DisableEntryKind::UserTimer {
        unit: "timer".into(),
        wants: "~/timer".into(),
        service: "absent".into(),
    };
    assert!(validate_disable_inventory(&bad).is_err());
    let mut bad = sample();
    bad.entries[0].entrypoint.verify_method.clear();
    assert!(validate_disable_inventory(&bad).is_err());
    let mut value = serde_json::to_value(sample()).unwrap();
    value["entries"][0]["kind"]["kind"] = "unknown".into();
    assert!(serde_json::from_value::<DisableInventoryRecord>(value).is_err());
}

#[test]
fn shared_service_follows_all_timers() {
    let mut inventory = sample();
    let mut timer = inventory.entries[1].clone();
    timer.id = "timer-b".into();
    if let DisableEntryKind::UserTimer { unit, .. } = &mut timer.kind {
        *unit = "other.timer".into();
    }
    inventory.entries.push(timer);
    let steps = disable_plan(&inventory).unwrap();
    let position = |id: &str| {
        steps
            .iter()
            .position(|s| *s == DisableStepRecord::StopDisable(id.into()))
            .unwrap()
    };
    assert!(position("timer") < position("manager"));
    assert!(position("timer-b") < position("manager"));
    assert_eq!(
        steps
            .iter()
            .filter(|s| **s == DisableStepRecord::StopDisable("manager".into()))
            .count(),
        1
    );
}

#[test]
fn facts_block_and_restore() {
    use std::collections::HashMap;
    let inventory = sample();
    let mut facts = DisableFacts {
        units: HashMap::new(),
        copies: HashMap::new(),
        processes: vec![],
        content_hits: HashMap::new(),
    };
    facts
        .content_hits
        .insert(inventory.content_checks[0].path.clone(), vec![]);
    for e in &inventory.entries {
        match &e.kind {
            DisableEntryKind::UserTimer { unit, .. }
            | DisableEntryKind::UserService { unit, .. } => {
                facts.units.insert(
                    unit.clone(),
                    UnitFacts {
                        unit_file_state: "disabled".into(),
                        active_state: "inactive".into(),
                        wants_exists: Some(false),
                    },
                );
            }
            DisableEntryKind::ProgramCopy { path, .. } => {
                facts.copies.insert(
                    path.clone(),
                    CopyFacts {
                        mode: 0,
                        identity: "identity".into(),
                        import_succeeds: false,
                    },
                );
            }
        }
    }
    assert!(evaluate_disable(&inventory, &facts)
        .unwrap()
        .entries
        .iter()
        .all(|(_, ok)| *ok));
    facts.processes = vec![
        ProcessRecord {
            pid: 1,
            started_unix: 99,
            command_line: "psc".into(),
        },
        ProcessRecord {
            pid: 2,
            started_unix: 101,
            command_line: "psc".into(),
        },
        ProcessRecord {
            pid: 3,
            started_unix: 1,
            command_line: "paulsha_cortex".into(),
        },
    ];
    facts
        .content_hits
        .get_mut(&inventory.content_checks[0].path)
        .unwrap()
        .push("hit".into());
    let result = evaluate_disable(&inventory, &facts).unwrap();
    assert_eq!(result.blockers.len(), 2);
    assert_eq!(result.stop_processes[0].pid, 3);
    let unit = facts.units.get_mut("cortex-monitor.service").unwrap();
    unit.unit_file_state = "enabled".into();
    assert!(!evaluate_disable(&inventory, &facts).unwrap().entries[0].1);
    let unit = facts.units.get_mut("cortex-monitor.service").unwrap();
    unit.unit_file_state = "disabled".into();
    unit.active_state = "active".into();
    assert!(!evaluate_disable(&inventory, &facts).unwrap().entries[0].1);
    let unit = facts.units.get_mut("cortex-monitor.service").unwrap();
    unit.active_state = "inactive".into();
    unit.wants_exists = Some(true);
    assert!(!evaluate_disable(&inventory, &facts).unwrap().entries[0].1);
    let path = match &inventory.entries[3].kind {
        DisableEntryKind::ProgramCopy { path, .. } => path,
        _ => unreachable!(),
    };
    facts.copies.get_mut(path).unwrap().mode = 0o700;
    assert!(!evaluate_disable(&inventory, &facts).unwrap().entries[3].1);
    let copy = facts.copies.get_mut(path).unwrap();
    copy.mode = 0;
    copy.import_succeeds = true;
    assert!(!evaluate_disable(&inventory, &facts).unwrap().entries[3].1);
    facts.copies.remove(path);
    assert!(evaluate_disable(&inventory, &facts).is_err());
    let missing_unit = facts.units.remove("cortex-monitor.service").unwrap();
    assert!(evaluate_disable(&inventory, &facts).is_err());
    facts
        .units
        .insert("cortex-monitor.service".into(), missing_unit);
    facts
        .units
        .get_mut("cortex-monitor.service")
        .unwrap()
        .wants_exists = None;
    assert!(evaluate_disable(&inventory, &facts).is_err());
    let units = [
        OriginalUnitRecord {
            id: "timer".into(),
            enabled: true,
            active: true,
        },
        OriginalUnitRecord {
            id: "manager".into(),
            enabled: false,
            active: true,
        },
        OriginalUnitRecord {
            id: "monitor".into(),
            enabled: true,
            active: true,
        },
    ];
    let mut units = units.to_vec();
    units.push(OriginalUnitRecord {
        id: "inactive".into(),
        enabled: false,
        active: false,
    });
    let copies: Vec<_> = ["venv-package", "venv-bin", "pipx-package", "pipx-bin"]
        .iter()
        .enumerate()
        .map(|(i, id)| OriginalCopyRecord {
            id: (*id).into(),
            mode: 0o700 + i as u32,
            identity: format!("identity-{i}"),
        })
        .collect();
    let steps = restore_plan(&units, &copies);
    assert_eq!(
        steps,
        vec![
            RestoreStepRecord::RestoreMode {
                id: "pipx-bin".into(),
                mode: 0o703,
                identity: "identity-3".into()
            },
            RestoreStepRecord::RestoreMode {
                id: "pipx-package".into(),
                mode: 0o702,
                identity: "identity-2".into()
            },
            RestoreStepRecord::RestoreMode {
                id: "venv-bin".into(),
                mode: 0o701,
                identity: "identity-1".into()
            },
            RestoreStepRecord::RestoreMode {
                id: "venv-package".into(),
                mode: 0o700,
                identity: "identity-0".into()
            },
            RestoreStepRecord::Enable("monitor".into()),
            RestoreStepRecord::Enable("timer".into()),
            RestoreStepRecord::Start("monitor".into()),
            RestoreStepRecord::Start("manager".into()),
            RestoreStepRecord::Start("timer".into()),
        ]
    );
}

#[test]
fn not_found_units_require_inactive_and_no_wants() {
    let mut inventory = sample();
    inventory.entries.truncate(3);
    inventory.content_checks.clear();
    let mut facts = DisableFacts {
        units: Default::default(),
        copies: Default::default(),
        processes: vec![],
        content_hits: Default::default(),
    };
    for entry in &inventory.entries {
        let unit = match &entry.kind {
            DisableEntryKind::UserTimer { unit, .. }
            | DisableEntryKind::UserService { unit, .. } => unit,
            _ => unreachable!(),
        };
        facts.units.insert(
            unit.clone(),
            UnitFacts {
                unit_file_state: "not-found".into(),
                active_state: "inactive".into(),
                wants_exists: Some(false),
            },
        );
    }
    assert!(evaluate_disable(&inventory, &facts)
        .unwrap()
        .entries
        .iter()
        .all(|(_, disabled)| *disabled));
    for facts in facts.units.values_mut() {
        facts.active_state = "active".into();
    }
    assert!(evaluate_disable(&inventory, &facts)
        .unwrap()
        .entries
        .iter()
        .all(|(_, disabled)| !*disabled));
    for facts in facts.units.values_mut() {
        facts.active_state = "inactive".into();
        facts.wants_exists = Some(true);
    }
    let result = evaluate_disable(&inventory, &facts).unwrap();
    assert!(!result.entries[0].1 && !result.entries[1].1 && result.entries[2].1);
}
