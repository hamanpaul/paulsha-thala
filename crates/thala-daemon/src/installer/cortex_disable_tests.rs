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
        &steps[1..9],
        &[
            DisableStepRecord::LegacyProcesses,
            DisableStepRecord::StopDisable("timer".into()),
            DisableStepRecord::StopDisable("manager".into()),
            DisableStepRecord::StopDisable("monitor".into()),
            DisableStepRecord::Restrict("venv-package".into()),
            DisableStepRecord::Restrict("venv-bin".into()),
            DisableStepRecord::Restrict("pipx-package".into()),
            DisableStepRecord::Restrict("pipx-bin".into())
        ]
    );
    assert_eq!(steps[9], DisableStepRecord::StopCortexProcesses);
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
    let steps = restore_plan(
        &units,
        &[OriginalCopyRecord {
            id: "copy".into(),
            mode: 0o755,
            identity: "id".into(),
        }],
    );
    assert!(matches!(steps[0], RestoreStepRecord::RestoreMode { .. }));
    assert_eq!(
        steps
            .iter()
            .filter(|s| matches!(s, RestoreStepRecord::Enable(_)))
            .count(),
        2
    );
    assert_eq!(
        steps
            .iter()
            .filter(|s| matches!(s, RestoreStepRecord::Start(_)))
            .count(),
        3
    );
    assert!(!steps.contains(&RestoreStepRecord::Enable("manager".into())));
}
