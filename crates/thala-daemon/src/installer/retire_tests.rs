use super::retire::*;

fn file(path: &str) -> PreservedFileRecord {
    PreservedFileRecord {
        path: path.into(),
        sha256: "a".repeat(64),
        bytes: 1,
    }
}
fn manifest() -> PreservationManifestRecord {
    PreservationManifestRecord {
        db_backup: file("db"),
        git_bundle: file("git"),
        container_config: file("config"),
        bundle_refs: vec![PreservedRefRecord {
            ref_name: "ref".into(),
            oid: "oid".into(),
        }],
        evidence_files: vec![file("evidence")],
        retain_until_unix: 10,
    }
}
fn facts() -> RetireFactsRecord {
    RetireFactsRecord {
        intake_closed: Some(true),
        open_claims: Some(0),
        active_attempts: Some(0),
        unreconciled_git_operations: Some(0),
        merge_queue_entries: Some(0),
    }
}
#[test]
fn plan_and_facts() {
    let volumes: Vec<String> = ["thala-state", "thala-git", "thala-claim", "thala-releases"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let p = retire_plan("thala-runtime", &volumes).unwrap();
    assert_eq!(
        p.iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![
            RetireStepKind::CloseWrites,
            RetireStepKind::ConfirmZeros,
            RetireStepKind::Preserve,
            RetireStepKind::Readback,
            RetireStepKind::DisableRestart,
            RetireStepKind::StopContainer,
            RetireStepKind::ConfirmStopped,
            RetireStepKind::SwitchConsumers,
            RetireStepKind::RemoveContainer,
            RetireStepKind::RemoveVolumes
        ]
    );
    assert!(p[..8]
        .iter()
        .all(|s| s.stage == RetireStageKind::BeforeIrreversible));
    assert!(p[8..]
        .iter()
        .all(|s| s.stage == RetireStageKind::Irreversible));
    assert!(retire_plan("", &volumes).is_err());
    assert!(retire_plan("x", &["".into()]).is_err());
    assert!(retire_plan("x", &["v".into(), "v".into()]).is_err());
    assert!(judge_retire_ready(&facts()).unwrap().blockers.is_empty());
    let mut f = facts();
    f.intake_closed = Some(false);
    f.open_claims = Some(1);
    f.active_attempts = Some(2);
    f.unreconciled_git_operations = Some(3);
    f.merge_queue_entries = Some(4);
    assert_eq!(
        judge_retire_ready(&f).unwrap().blockers,
        vec![
            RetireBlockReason::IntakeOpen,
            RetireBlockReason::OpenClaims(1),
            RetireBlockReason::ActiveAttempts(2),
            RetireBlockReason::UnreconciledGitOperations(3),
            RetireBlockReason::MergeQueue(4)
        ]
    );
    let mut variants = vec![facts(); 5];
    variants[0].intake_closed = None;
    variants[1].open_claims = None;
    variants[2].active_attempts = None;
    variants[3].unreconciled_git_operations = None;
    variants[4].merge_queue_entries = None;
    assert!(variants.iter().all(|f| judge_retire_ready(f).is_err()));
}
#[test]
fn preservation_checks() {
    let m = manifest();
    let refs = m.bundle_refs.clone();
    let evidence = vec!["evidence".into()];
    assert!(judge_preservation(&m, &refs, &evidence, 10).passed);
    let mut cases = Vec::new();
    let mut x = m.clone();
    x.bundle_refs.clear();
    cases.push(x);
    let mut x = m.clone();
    x.bundle_refs[0].oid = "other".into();
    cases.push(x);
    let mut x = m.clone();
    x.evidence_files.clear();
    cases.push(x);
    let mut x = m.clone();
    x.db_backup.sha256 = "A".repeat(64);
    cases.push(x);
    let mut x = m.clone();
    x.git_bundle.path = "db".into();
    cases.push(x);
    let mut x = m.clone();
    x.retain_until_unix = 9;
    cases.push(x);
    for x in cases {
        assert!(!judge_preservation(&x, &refs, &evidence, 10).passed);
    }
}
#[test]
fn zero_count_still_reads_a_ship_claim() {
    let candidates = vec![ReadbackCandidateRecord {
        claim_id: "claim".into(),
        ship_ref: Some("ship".into()),
    }];
    let samples = select_readback_samples(&candidates, "run-id", 0);
    assert_eq!(samples, candidates);
    assert!(!judge_readback(&samples, &[]).passed);
}
#[test]
fn readback_and_gates() {
    let candidates: Vec<_> = (0..20)
        .map(|i| ReadbackCandidateRecord {
            claim_id: i.to_string(),
            ship_ref: (i == 19).then(|| "ship".into()),
        })
        .collect();
    let a = select_readback_samples(&candidates, "seed", 3);
    assert_eq!(a, select_readback_samples(&candidates, "seed", 3));
    assert_ne!(a, select_readback_samples(&candidates, "other", 3));
    assert!(a.iter().any(|c| c.ship_ref.is_some()));
    assert_eq!(select_readback_samples(&candidates, "seed", 30).len(), 20);
    let results: Vec<_> = a
        .iter()
        .map(|c| ReadbackResultRecord {
            claim_id: c.claim_id.clone(),
            candidate_ok: true,
            evidence_ok: true,
        })
        .collect();
    let good = judge_readback(&a, &results);
    assert!(good.passed);
    assert!(!judge_readback(&a, &results[..2]).passed);
    let mut bad = results.clone();
    bad[0].evidence_ok = false;
    assert!(!judge_readback(&a, &bad).passed);
    bad[0].evidence_ok = true;
    bad[0].candidate_ok = false;
    assert!(!judge_readback(&a, &bad).passed);
    let p = retire_plan("x", &[]).unwrap();
    let mut progress = RetireProgressRecord {
        completed: p[..8].iter().map(|s| s.kind).collect(),
    };
    assert!(judge_irreversible_ready(&progress, true).is_ok());
    assert!(judge_irreversible_ready(&progress, false).is_err());
    progress.completed.pop();
    assert!(judge_irreversible_ready(&progress, true).is_err());
    let preservation = judge_preservation(&manifest(), &[], &[], 0);
    let fixed = vec!["a".into(), "b".into()];
    let existing = vec!["b".into(), "other".into()];
    assert_eq!(
        judge_volume_removal(&fixed, &existing, false, "no", &good, &preservation).unwrap(),
        vec!["b"]
    );
    assert!(judge_volume_removal(&fixed, &existing, true, "no", &good, &preservation).is_err());
    assert!(
        judge_volume_removal(&fixed, &existing, false, "always", &good, &preservation).is_err()
    );
    assert!(judge_volume_removal(
        &fixed,
        &existing,
        false,
        "no",
        &judge_readback(&a, &[]),
        &preservation
    )
    .is_err());
    assert!(judge_volume_removal(
        &fixed,
        &existing,
        false,
        "no",
        &good,
        &judge_preservation(&manifest(), &[], &[], 11)
    )
    .is_err());
}
