use thala_domain::replacement_fence::*;

fn replacement() -> InstallerReplacementRecord {
    InstallerReplacementRecord {
        binding: InstallerBindingRecord {
            adapter_kind: "cortex".into(),
            fixed_list_sha256: "a".repeat(64),
            source_tree: "tree".into(),
            host_id: "host".into(),
            owner_uid: 1,
            home: "synthetic".into(),
            state_dir: "state".into(),
            deployment_sha256: "b".repeat(64),
        },
        items: vec![],
        signoffs: vec![],
        resume_removal: true,
    }
}
fn run() -> InstallerRunRecord {
    InstallerRunRecord {
        id: InstallerRunId("run".into()),
        step: InstallerStepKind::VerifyFenceEffective,
        fence: ReplacementFence::default(),
        first_scan: None,
        post_shutdown_scan: None,
        stopped: None,
        deletion_started: true,
        recovered_from: None,
        install_progress: None,
        aborted: false,
        target: None,
        replacement: Some(replacement()),
        journal_seq: 0,
    }
}
#[test]
fn journal_compatibility() {
    let mut r = run();
    let encoded = serde_json::to_string(&r).unwrap();
    assert_eq!(
        serde_json::from_str::<InstallerRunRecord>(&encoded).unwrap(),
        r
    );
    let mut v = serde_json::to_value(&r).unwrap();
    v["replacement"]["extra"] = true.into();
    assert!(serde_json::from_value::<InstallerRunRecord>(v).is_err());
    r.replacement = None;
    let old = serde_json::to_string(&r).unwrap();
    assert!(!old.contains("replacement"));
    assert_eq!(serde_json::from_str::<InstallerRunRecord>(&old).unwrap(), r);
}
#[test]
fn items_and_validation() {
    let mut r = replacement();
    let key = InstallerItemKey {
        scope: InstallerItemScopeKind::Disable,
        id: "a".into(),
        step: "b".into(),
    };
    assert!(r.record_item_result(&key, "done".into()).is_err());
    r.record_item_intent(key.clone(), Some(1.into())).unwrap();
    r.record_item_result(&key, "done".into()).unwrap();
    r.record_item_intent(key.clone(), Some(2.into())).unwrap();
    assert_eq!(r.item_original(&key), Some(&1.into()));
    assert!(r.item_intended(&key) && r.item_completed(&key));
    assert!(r.record_item_result(&key, "done".into()).is_ok());
    assert!(r.record_item_result(&key, "different".into()).is_err());
    for k in [
        InstallerItemKey {
            scope: InstallerItemScopeKind::Removal,
            ..key.clone()
        },
        InstallerItemKey {
            id: "c".into(),
            ..key.clone()
        },
        InstallerItemKey {
            step: "c".into(),
            ..key.clone()
        },
    ] {
        r.record_item_intent(k, None).unwrap();
    }
    assert_eq!(r.items.len(), 4);
    assert!(r.validate().is_ok());
    r.items.push(r.items[0].clone());
    assert!(r.validate().is_err());
    r.items.pop();
    for digest in ["A".repeat(64), "a".repeat(63)] {
        let mut bad = r.clone();
        bad.binding.fixed_list_sha256 = digest.clone();
        assert!(bad.validate().is_err());
        bad = r.clone();
        bad.binding.deployment_sha256 = digest;
        assert!(bad.validate().is_err());
    }
    for field in 0..5 {
        let mut bad = r.clone();
        match field {
            0 => &mut bad.binding.adapter_kind,
            1 => &mut bad.binding.source_tree,
            2 => &mut bad.binding.host_id,
            3 => &mut bad.binding.home,
            _ => &mut bad.binding.state_dir,
        }
        .clear();
        assert!(bad.validate().is_err());
    }
}
#[test]
fn signoffs() {
    let mut r = replacement();
    assert!(r.judge_signoffs(10).is_err());
    r.signoffs.push(OwnerSignoffRecord::FixedList {
        fixed_list_sha256: "a".repeat(64),
        recorded_unix: 0,
    });
    assert!(r.judge_signoffs(10).is_err());
    r.signoffs.push(OwnerSignoffRecord::StartTime {
        start_unix: 11,
        recorded_unix: 0,
    });
    assert!(r.judge_signoffs(10).is_err());
    assert!(r.judge_signoffs(11).is_ok());
    r.signoffs.push(r.signoffs[0].clone());
    assert!(r.judge_signoffs(11).is_err());
    r.signoffs.pop();
    r.signoffs[0] = OwnerSignoffRecord::FixedList {
        fixed_list_sha256: "b".repeat(64),
        recorded_unix: 0,
    };
    assert!(r.judge_signoffs(11).is_err());
}
#[test]
fn signoffs_missing_fixed_and_duplicate_start_report_all_errors() {
    let mut r = replacement();
    let start = OwnerSignoffRecord::StartTime {
        start_unix: 11,
        recorded_unix: 0,
    };
    r.signoffs.push(start.clone());
    assert!(r
        .judge_signoffs(11)
        .unwrap_err()
        .contains("固定清單簽核須恰好一筆"));
    r.signoffs.push(start);
    let error = r.judge_signoffs(10).unwrap_err();
    assert!(error.contains("固定清單簽核須恰好一筆"));
    assert!(error.contains("開始時間簽核須恰好一筆"));
    assert!(error.contains("尚未到交接開始時間"));
    r.signoffs.push(OwnerSignoffRecord::FixedList {
        fixed_list_sha256: "b".repeat(64),
        recorded_unix: 0,
    });
    let error = r.judge_signoffs(10).unwrap_err();
    assert!(error.contains("固定清單 digest 不符"));
    assert!(error.contains("開始時間簽核須恰好一筆"));
    assert!(error.contains("尚未到交接開始時間"));
}
#[test]
fn resume_transitions() {
    use InstallerStepEvent as E;
    use InstallerStepKind as S;
    use InstallerStepOutcome as O;
    use InstallerStopReason as R;
    let mut r = run();
    let fence = r.fence.clone();
    for (event, step) in [
        (E::StepSucceeded, S::AwaitShutdownAck),
        (
            E::ShutdownAcked { acknowledged: true },
            S::VerifyNoAutoRestart,
        ),
        (E::StepSucceeded, S::RemoveLegacy),
        (E::RemovalProgress { finished: true }, S::VerifyAbsent),
    ] {
        let (next, outcome) = installer_next(&r, &event);
        assert_eq!(outcome, O::Advance(step));
        assert_eq!(next.fence, fence);
        assert!(next.deletion_started);
        r = next;
    }
    for (step, event, reason) in [
        (
            S::VerifyFenceEffective,
            E::FenceProbe {
                surface: "x".into(),
                rejected: false,
            },
            R::FenceIneffective {
                surface: "x".into(),
            },
        ),
        (
            S::AwaitShutdownAck,
            E::ShutdownAcked {
                acknowledged: false,
            },
            R::ShutdownNotAcknowledged,
        ),
        (
            S::VerifyNoAutoRestart,
            E::AutoRestartProbe {
                writer: "x".into(),
                can_restart: true,
            },
            R::WriterCanRestart { writer: "x".into() },
        ),
    ] {
        let mut r = run();
        r.step = step;
        assert_eq!(installer_next(&r, &event).1, O::Stop(reason));
    }
    let scan = LegacyScanRecord {
        non_terminal_claims: vec![],
        active_attempts: 0,
        pending_effects: 0,
        live_writers: vec![],
        scanned_unix: 0,
        settled_by_ruling: Vec::new(),
    };
    for step in [
        S::VerifyFenceEffective,
        S::AwaitShutdownAck,
        S::VerifyNoAutoRestart,
        S::AuthorityScan,
        S::EstablishFence,
        S::StopLegacy,
        S::RemoveLegacy,
        S::VerifyAbsent,
    ] {
        for event in [
            E::Scanned(scan.clone()),
            E::FenceEstablished,
            E::LegacyStopped,
        ] {
            let mut r = run();
            r.step = step;
            let (next, outcome) = installer_next(&r, &event);
            assert_eq!(next, r);
            assert_eq!(outcome, O::Advance(step));
        }
    }
    for replacement in [
        None,
        Some(InstallerReplacementRecord {
            resume_removal: false,
            ..replacement()
        }),
    ] {
        let mut r = run();
        r.replacement = replacement;
        assert_eq!(
            installer_next(&r, &E::StepSucceeded).1,
            O::Advance(S::StopLegacy)
        );
        r.step = S::VerifyNoAutoRestart;
        assert_eq!(
            installer_next(&r, &E::StepSucceeded).1,
            O::Stop(R::AbsenceNotVerified)
        );
    }
}
