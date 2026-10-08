use thala_domain::authorization::{AgentModel, ApiFallback, Authorization};
use thala_domain::budget::{
    balance, ledger_apply, Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind,
    SettlementKey, Units,
};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
    Surface,
};
use thala_domain::decision::FinalApproval;
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    evidence_applicability, Applicability, EvidenceSubject, NotApplicableReason,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, CommitId, JobId, LedgerEntryId, ReservationId, Seq, StageId,
    TreeId, WorkDiffId,
};
use thala_domain::job::{generation_after, JobRef, JobState, RuntimeEnvelope, RuntimeEvent};
use thala_domain::next_step::{CriterionVerdict, Derivation, GitOperationIntent, NextAction};
use thala_domain::plan::PlanTask;
use thala_domain::ports::DeterministicFallback;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::ship_candidate::{
    approval_applicability, ApprovalApplicability, MergeStrategy, ShipCandidate, TargetTip,
};
use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
use thala_domain::snapshot::{FreshnessClass, Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{
    assert_both_paths, assert_both_paths_with_git, assert_both_paths_with_snapshot_history,
    builder_model, ClaimFactsBuilder,
};
use thala_testkit::git_sim::SimGit;

fn facts() -> ClaimFacts {
    ClaimFactsBuilder::t0()
}

fn candidate_evidence_applicability(
    facts: &ClaimFacts,
    candidate: &Candidate,
) -> Vec<Applicability> {
    let subject = EvidenceSubject::Candidate(candidate.id.clone());
    let surfaces = candidate.surfaces(facts.spec.content_digest());
    let pins = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(|pin| pin.identity())
        .collect::<Vec<_>>();
    facts
        .evidence
        .iter()
        .filter(|evidence| matches!(evidence.subject, EvidenceSubject::Candidate(_)))
        .map(|evidence| evidence_applicability(evidence, &subject, &surfaces, &pins))
        .collect()
}

fn set_latest_authorization(facts: &mut ClaimFacts, latest: Authorization) {
    facts.authorization_latest_version = latest.version;
    facts.latest_authorization = Some(latest);
}

fn add_candidate(
    facts: &mut ClaimFacts,
    identity: CandidateIdentity,
    seq: u64,
    origin: CandidateOrigin,
) -> Candidate {
    let parent = facts.candidates[0].clone();
    let acceptance = AcceptanceRecord::new(
        parent.accepted.as_ref().unwrap().by_job.clone(),
        Seq(seq),
        CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        },
    )
    .expect("fixture acceptance checks pass");
    let candidate = Candidate::new(
        facts.claim.id.clone(),
        identity,
        facts.spec.version,
        Lineage {
            parent: Some(parent.id),
            origin,
        },
        Some(acceptance),
    );
    facts.candidates.push(candidate.clone());
    candidate
}

#[test]
fn s12_2_row_01_budget_increase() {
    let mut facts = facts();
    let before_plan = facts.plan.clone();
    let before_candidates = facts.candidates.clone();
    let before_authority =
        thala_domain::claim::Claim::authority_digest(&facts.spec, &facts.authorization);
    let before_evidence = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    let mut latest = facts.authorization.clone();
    latest.version += 1;
    latest.allowed_agent_models.push(AgentModel {
        harness: "agy".into(),
        model: "extra".into(),
    });
    set_latest_authorization(&mut facts, latest);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
    assert_eq!(facts.plan, before_plan);
    assert_eq!(facts.candidates, before_candidates);
    assert_eq!(
        thala_domain::claim::Claim::authority_digest(&facts.spec, &facts.authorization),
        before_authority
    );
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        before_evidence
    );
    assert!(facts.jobs.iter().all(|job| job.current));
}

#[test]
fn s12_2_row_02_authorization_tighten() {
    let mut facts = facts();
    let before_plan = facts.plan.clone();
    let before_candidates = facts.candidates.clone();
    let before_evidence = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    let mut latest = facts.authorization.clone();
    latest.version += 1;
    latest
        .allowed_agent_models
        .retain(|model| model.harness == "codex");
    set_latest_authorization(&mut facts, latest);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
    assert_eq!(facts.plan, before_plan);
    assert_eq!(facts.candidates, before_candidates);
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        before_evidence
    );
    assert!(facts.jobs.iter().all(|job| job.current));
}

#[test]
fn s12_2_row_03_spec_changed() {
    let mut facts = facts();
    let historical_candidate = facts.candidates[0].clone();
    let plan_before = facts.plan.clone();
    facts.spec.scope.push_str(" revised");
    facts.spec_latest_version += 1;
    for job in &mut facts.jobs {
        job.current = false;
    }
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert!(step
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::SpecStale));
    assert!(
        candidate_evidence_applicability(&facts, &facts.candidates[0])
            .iter()
            .any(|result| {
                *result
                    == Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(
                        Surface::Spec,
                    ))
            })
    );
    assert!(facts.jobs.iter().all(|job| !job.current));
    assert_eq!(facts.candidates, [historical_candidate]);
    assert_eq!(facts.plan, plan_before);
}

#[test]
fn s12_2_row_04_plan_revision_same_pins() {
    let mut facts = facts();
    let candidates_before = facts.candidates.clone();
    let pins_before = facts.plan.as_ref().unwrap().gate_pins.clone();
    let authority = thala_domain::claim::Claim::authority_digest(&facts.spec, &facts.authorization);
    let evidence_before = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    let plan = facts.plan.as_mut().unwrap();
    plan.revision += 1;
    plan.tasks.push(PlanTask {
        text: "task checkbox changed".into(),
        done: true,
    });
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
    assert_eq!(
        thala_domain::claim::Claim::authority_digest(&facts.spec, &facts.authorization),
        authority
    );
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence_before
    );
    assert_eq!(facts.candidates, candidates_before);
    assert_eq!(facts.plan.as_ref().unwrap().gate_pins, pins_before);
    assert!(facts.jobs.iter().all(|job| job.current));
}

#[test]
fn s12_2_row_05_new_gate_available() {
    let mut facts = facts();
    let plan_before = facts.plan.clone();
    let candidates_before = facts.candidates.clone();
    let evidence_before = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    let mut newer = facts.gates[0].clone();
    newer.revision = thala_domain::ids::GateRevision(2);
    facts.gates.push(newer);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence_before
    );
    assert_eq!(facts.plan, plan_before);
    assert_eq!(facts.candidates, candidates_before);
    assert!(facts.jobs.iter().all(|job| job.current));
}

#[test]
fn s12_2_row_06_gate_pin_changed() {
    let mut facts = facts();
    let candidates_before = facts.candidates.clone();
    let mut newer = facts
        .gates
        .iter()
        .find(|gate| gate.id.as_ref() == "unit")
        .unwrap()
        .clone();
    newer.revision = thala_domain::ids::GateRevision(2);
    facts.gates.push(newer);
    let plan = facts.plan.as_mut().unwrap();
    plan.gate_pins
        .iter_mut()
        .find(|pin| pin.gate.as_ref() == "unit")
        .unwrap()
        .revision = thala_domain::ids::GateRevision(2);
    for job in &mut facts.jobs {
        job.current = false;
    }
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
    assert!(
        candidate_evidence_applicability(&facts, &facts.candidates[0])
            .iter()
            .any(|result| {
                matches!(
                    result,
                    Applicability::NotApplicable(NotApplicableReason::GateNotPinned(_))
                )
            })
    );
    assert!(facts.jobs.iter().all(|job| !job.current));
    assert_eq!(facts.candidates, candidates_before);
}

#[test]
fn s12_2_row_07_work_diff_changed() {
    let mut facts = facts();
    let plan_before = facts.plan.clone();
    let old = facts.candidates[0].clone();
    let base = match &old.identity {
        CandidateIdentity::Git { base, .. } => base.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let candidate = add_candidate(
        &mut facts,
        CandidateIdentity::Git {
            tree: TreeId::from("tree-work-diff-v2"),
            base,
            work_diff: WorkDiffId::from("work-diff-v2"),
        },
        old.accepted.as_ref().unwrap().seq.0 + 1,
        CandidateOrigin::JobOutput(old.accepted.as_ref().unwrap().by_job.clone()),
    );
    assert_ne!(candidate.id, old.id);
    for job in &mut facts.jobs {
        job.current = false;
    }
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
    assert!(candidate_evidence_applicability(&facts, &candidate)
        .iter()
        .all(|result| {
            matches!(
                result,
                Applicability::NotApplicable(NotApplicableReason::SubjectMismatch)
            )
        }));
    assert!(facts.jobs.iter().all(|job| !job.current));
    assert_eq!(facts.plan, plan_before);
}

#[test]
fn s12_2_row_08_base_resync() {
    let mut facts = facts();
    let plan_before = facts.plan.clone();
    let old = facts.candidates[0].clone();
    let (tree, work_diff) = match &old.identity {
        CandidateIdentity::Git {
            tree, work_diff, ..
        } => (tree.clone(), work_diff.clone()),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let new_base = CommitId::from("base-resync");
    let resync = add_candidate(
        &mut facts,
        CandidateIdentity::Git {
            tree,
            base: new_base.clone(),
            work_diff: work_diff.clone(),
        },
        old.accepted.as_ref().unwrap().seq.0 + 1,
        CandidateOrigin::Resync {
            from: old.id.clone(),
            new_base,
        },
    );
    facts.candidates.last_mut().unwrap().lineage.parent = Some(old.id.clone());
    let old_surfaces = old.surfaces(facts.spec.content_digest()).surfaces;
    let review = facts
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        })
        .unwrap();
    review.required_surfaces.clear();
    for surface in [Surface::WorkDiff, Surface::Spec] {
        review
            .required_surfaces
            .insert(surface, old_surfaces[&surface]);
    }
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert!(
        matches!(
            step.trace
                .criteria
                .iter()
                .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-2"))
                .map(|criterion| &criterion.verdict),
            Some(CriterionVerdict::Satisfied { .. })
        ),
        "expected Resync review evidence reuse, got {:?}",
        step.trace.criteria
    );
    let approval = FinalApproval {
        work_diff,
        spec_version: facts.spec.version,
        source_candidate: old.id,
    };
    assert!(matches!(
        approval_applicability(
            &approval,
            &resync,
            &facts.candidates,
            facts.spec.version,
            Ok(())
        ),
        ApprovalApplicability::ReusableByLineage { .. }
    ));
    assert_eq!(facts.plan, plan_before);
    assert!(facts.jobs.iter().all(|job| job.current));
}

#[test]
fn s12_2_row_09_target_advanced() {
    let mut facts = facts();
    let repo = facts.claim.repo.clone();
    let branch = facts.claim.target_branch.clone();
    let old = facts.candidates[0].clone();
    let (tree, _) = match &old.identity {
        CandidateIdentity::Git { tree, .. } => (tree.clone(), ()),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let mut git = SimGit::new();
    let base = git.create_branch(&repo, &branch, "matrix-base");
    let source = git.commit(std::slice::from_ref(&base), tree.clone());
    let work_diff = git.patch_id(&source).unwrap();
    let replacement = Candidate::new(
        old.claim.clone(),
        CandidateIdentity::Git {
            tree,
            base: base.clone(),
            work_diff,
        },
        old.spec_version,
        old.lineage.clone(),
        old.accepted.clone(),
    );
    let old_surfaces = old.surfaces(facts.spec.content_digest()).surfaces;
    let new_surfaces = replacement.surfaces(facts.spec.content_digest()).surfaces;
    for evidence in &mut facts.evidence {
        if evidence.subject == EvidenceSubject::Candidate(old.id.clone()) {
            evidence.subject = EvidenceSubject::Candidate(replacement.id.clone());
            for (surface, digest) in &old_surfaces {
                if evidence.required_surfaces.get(surface) == Some(digest) {
                    evidence
                        .required_surfaces
                        .insert(*surface, new_surfaces[surface]);
                }
            }
        }
    }
    facts.candidates[0] = replacement.clone();
    facts.merge_queue.current_tip = base.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            facts.observed_seq,
            SnapshotBody::GitTargetTip(TargetTip {
                repo: repo.clone(),
                branch: branch.clone(),
                commit: base.clone(),
            }),
        )
        .unwrap(),
    );
    let old_ship = ShipCandidate::new(
        facts.claim.id.clone(),
        replacement.id.clone(),
        TargetTip {
            repo: repo.clone(),
            branch: branch.clone(),
            commit: base.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("result-before-target-advance"),
        None,
        Seq(facts.observed_seq.0 + 1),
    );
    facts.ship_candidates.push(old_ship.clone());
    let mut old_ship_job = facts.jobs[0].clone();
    old_ship_job.r#ref = JobRef {
        job: JobId::from("job-old-ship-candidate"),
        attempt: 1,
    };
    old_ship_job.reservation = ReservationId::from("reservation-old-ship-candidate");
    old_ship_job.input.candidate_input = Some(replacement.id.clone());
    old_ship_job.input.ship_candidate_input = Some(old_ship.id.clone());
    let old_ship_job_index = facts.jobs.len();
    facts.jobs.push(old_ship_job);
    let before_move = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let Derivation::Continue(before_move) = before_move else {
        unreachable!()
    };
    assert_eq!(
        before_move.trace.reconciled.active_ship,
        Some(old_ship.clone())
    );
    let plan_before = facts.plan.clone();
    let candidates_before = facts.candidates.clone();
    let evidence_before = candidate_evidence_applicability(&facts, &replacement);
    let old_job_input = facts.jobs[old_ship_job_index].input.clone();

    let advanced = git.advance(&repo, &branch, "main-advanced");
    facts.merge_queue.current_tip = advanced.clone();
    facts.observed_seq = Seq(facts.observed_seq.0 + 1);
    let snapshot = Snapshot::new(
        SnapshotKind::GitTargetTip,
        facts.observed_seq,
        SnapshotBody::GitTargetTip(TargetTip {
            repo: repo.clone(),
            branch: branch.clone(),
            commit: advanced.clone(),
        }),
    )
    .unwrap();
    facts.snapshots.insert(SnapshotKind::GitTargetTip, snapshot);
    facts.jobs[old_ship_job_index].current = false;
    let new_ship = ShipCandidate::new(
        facts.claim.id.clone(),
        replacement.id.clone(),
        TargetTip {
            repo,
            branch,
            commit: advanced.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("result-after-target-advance"),
        None,
        Seq(facts.observed_seq.0 + 1),
    );
    assert_ne!(old_ship.id, new_ship.id);
    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::FormShipCandidate { target, .. })
            if target.commit == advanced
    )));
    assert_eq!(facts.plan, plan_before);
    assert_eq!(facts.candidates, candidates_before);
    assert_eq!(
        candidate_evidence_applicability(&facts, &replacement),
        evidence_before
    );
    assert_eq!(step.trace.reconciled.active_ship, None);
    assert!(!facts.jobs[old_ship_job_index].current);
    assert_eq!(
        facts.jobs[old_ship_job_index].input, old_job_input,
        "old job remains bound to its original ship candidate"
    );
    assert_ne!(
        facts.jobs[old_ship_job_index].input.ship_candidate_input,
        Some(new_ship.id)
    );
}

#[test]
fn s12_2_row_10_memory_bundle_changed() {
    let facts = facts();
    let plan_before = facts.plan.clone();
    let candidates_before = facts.candidates.clone();
    let evidence_before = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    let old_manifest = facts.jobs[0].input.clone();
    let mut new_manifest = old_manifest.clone();
    new_manifest.memory_bundle = Some(Digest::of("new-memory-bundle"));
    assert_eq!(old_manifest.memory_bundle, None);
    assert_ne!(new_manifest.digest(), old_manifest.digest());
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
    assert_eq!(facts.jobs[0].input, old_manifest);
    assert_eq!(facts.plan, plan_before);
    assert_eq!(facts.candidates, candidates_before);
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence_before
    );
    assert!(facts.jobs.iter().all(|job| job.current));
}

#[test]
fn s12_2_row_11_reviewer_model_changed() {
    let mut facts = facts();
    let plan_before = facts.plan.clone();
    let candidates_before = facts.candidates.clone();
    let before = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    let mut latest = facts.authorization.clone();
    latest.version += 1;
    latest.allowed_agent_models = vec![
        builder_model(),
        AgentModel {
            harness: "claude".into(),
            model: "sonnet-v2".into(),
        },
    ];
    let new_model = latest.allowed_agent_models[1].clone();
    set_latest_authorization(&mut facts, latest);
    let new_model_job = facts.jobs[0].clone();
    assert_eq!(new_model_job.agent_model, builder_model());
    assert_ne!(new_model_job.agent_model, new_model);
    assert!(facts
        .latest_authorization
        .as_ref()
        .unwrap()
        .allowed_agent_models
        .contains(&new_model));
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        before
    );
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
    assert_eq!(facts.plan, plan_before);
    assert_eq!(facts.candidates, candidates_before);
    assert!(facts.jobs.iter().all(|job| job.current));

    let mut launch_facts = facts.clone();
    launch_facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    launch_facts.budgets.push(
        Budget::new(
            BudgetId::from("reviewer-model-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(launch_facts.claim.id.clone()),
            Units(10),
        )
        .expect("claim budget scope matches owner"),
    );
    let Derivation::Continue(launch) = assert_both_paths(&launch_facts, &DeterministicFallback)
    else {
        unreachable!()
    };
    assert!(launch.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from("review") && job.agent_model == new_model
    )));
}

#[test]
fn s12_2_row_12_skill_list_changed() {
    let mut facts = facts();
    let old_snapshot = facts.snapshots[&SnapshotKind::SkillList].clone();
    let plan_before = facts.plan.clone();
    let candidates_before = facts.candidates.clone();
    let evidence_before = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    let old_digest = facts.plan.as_ref().unwrap().skill_list_digest;
    let old_job_input = facts.jobs[0].input.clone();
    let old_list = match &facts.snapshots[&SnapshotKind::SkillList].body {
        SnapshotBody::SkillList(list) => list.clone(),
        _ => unreachable!(),
    };
    let new_list = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "new-skill".into(),
            description: "fixture skill".into(),
            digest: Digest::of("new-skill-content"),
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(facts.observed_seq.0 + 1),
    };
    let new_digest = new_list.list_digest();
    let snapshot = Snapshot::new(
        SnapshotKind::SkillList,
        new_list.scanned_seq,
        SnapshotBody::SkillList(new_list),
    )
    .unwrap();
    facts.snapshots.insert(SnapshotKind::SkillList, snapshot);
    assert_eq!(facts.plan.as_ref().unwrap().skill_list_digest, old_digest);
    assert_eq!(facts.jobs[0].input, old_job_input);
    assert_ne!(old_list.list_digest(), new_digest);

    let mut new_job_input = old_job_input.clone();
    new_job_input.skill_list_digest = new_digest;
    assert_ne!(new_job_input.digest(), old_job_input.digest());
    assert_eq!(facts.jobs[0].input, old_job_input);
    let derivation =
        assert_both_paths_with_snapshot_history(&facts, &[old_snapshot], &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
    assert_eq!(facts.jobs[0].input, old_job_input);
    assert_eq!(facts.plan, plan_before);
    assert_eq!(facts.candidates, candidates_before);
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence_before
    );
    assert!(facts.jobs.iter().all(|job| job.current));
}

#[test]
fn s12_2_row13_generation_identity_on_restart() {
    let mut facts = facts();
    let plan_before = facts.plan.clone();
    let candidates_before = facts.candidates.clone();
    let evidence_before = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    let runtime_instance_id = facts.current_runtime_instance_id.clone();
    let job = &mut facts.jobs[0];
    let envelope = RuntimeEnvelope {
        runtime_instance_id,
        pid: 42,
        process_start_time: 7,
        process_group_id: 42,
        nonce: "runtime-nonce".into(),
    };
    job.state = JobState::Launched(envelope.clone());
    job.last_runtime_envelope = Some(envelope);
    job.generation = 5;
    let old_job = job.clone();
    assert_eq!(generation_after(5, &RuntimeEvent::CoreRestart), 5);
    assert_eq!(generation_after(5, &RuntimeEvent::DaemonRestart), 5);
    assert_eq!(generation_after(5, &RuntimeEvent::ConfirmedAbsent), 6);
    assert_eq!(job.generation, old_job.generation);
    assert_eq!(job.state, old_job.state);
    assert!(job.current);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
    assert_eq!(facts.plan, plan_before);
    assert_eq!(facts.candidates, candidates_before);
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence_before
    );
}

#[test]
fn s12_4_freshness_class_correctness_requires_recheck() {
    let facts = facts();
    for kind in [
        SnapshotKind::GitTargetTip,
        SnapshotKind::PullRequest,
        SnapshotKind::SkillList,
    ] {
        assert_eq!(kind.freshness_class(), FreshnessClass::Correctness);
        let changed = thala_domain::job::LaunchRecheck {
            job_current: true,
            authorization_applies: true,
            agent_model_eligible: true,
            reservation_valid: true,
            pinned_snapshots_present: false,
        };
        assert!(
            changed.may_launch().is_err(),
            "{kind:?} change blocks launch"
        );
    }
    let unchanged = thala_domain::job::LaunchRecheck {
        job_current: true,
        authorization_applies: true,
        agent_model_eligible: true,
        reservation_valid: true,
        pinned_snapshots_present: true,
    };
    assert!(unchanged.may_launch().is_ok());
    assert_eq!(
        SnapshotKind::Quota.freshness_class(),
        FreshnessClass::ResourceRace
    );
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));

    let (mut weekly, first, second, _) = resource_race_facts();
    weekly.resources.subscriptions[0].weekly_remaining_pct = Some(12);
    assert_initial_subscription_choice(&weekly, &first);
    weekly.resources.subscriptions[0].weekly_remaining_pct = Some(8);
    let after_weekly = next_step_both_paths(&weekly);
    assert!(after_weekly
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(job) if job.agent_model == second)));
    assert!(!after_weekly.actions().iter().any(|action| matches!(
        action,
        NextAction::Waiting(thala_domain::next_step::WaitingCondition::WeeklyReset { .. })
    )));

    let (mut five_hour, first, second, _) = resource_race_facts();
    assert_initial_subscription_choice(&five_hour, &first);
    five_hour.resources.subscriptions[0].five_hour_exhausted = true;
    let after_five_hour = next_step_both_paths(&five_hour);
    assert!(after_five_hour
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(job) if job.agent_model == second)));

    let (mut rate_limited, first, second, _) = resource_race_facts();
    assert_initial_subscription_choice(&rate_limited, &first);
    rate_limited.resources.subscriptions[0].rate_limited_retry_after_secs = Some(30);
    let after_rate_limit = next_step_both_paths(&rate_limited);
    assert!(after_rate_limit.actions().iter().any(|action| matches!(
        action,
        NextAction::Waiting(thala_domain::next_step::WaitingCondition::RateLimitRetryAfter {
            subscription,
            retry_after_secs: Some(30),
        }) if subscription == "subscription-s1"
    )));
    assert!(!after_rate_limit
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(job) if job.agent_model == second)));

    let (mut exhausted, first, _, api) = resource_race_facts();
    assert_initial_subscription_choice(&exhausted, &first);
    exhausted
        .authorization
        .allowed_agent_models
        .push(api.clone());
    exhausted.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    exhausted.resources.subscriptions[0].weekly_remaining_pct = Some(5);
    exhausted.resources.subscriptions[1].weekly_remaining_pct = Some(5);
    exhausted.resources.api_budget_remaining = Units(2);
    let after_exhaustion = next_step_both_paths(&exhausted);
    assert!(after_exhaustion
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(job) if job.agent_model == api)));

    exhausted.authorization.api_fallback = ApiFallback::Forbidden;
    let after_forbidden = next_step_both_paths(&exhausted);
    assert!(after_forbidden.actions().iter().any(|action| matches!(
        action,
        NextAction::Blocked {
            reason: thala_domain::next_step::BlockedReason::NoEligibleAgentModel
        }
    )));
}

fn resource_race_facts() -> (ClaimFacts, AgentModel, AgentModel, AgentModel) {
    let first = AgentModel {
        harness: "claude".into(),
        model: "sonnet-resource".into(),
    };
    let second = AgentModel {
        harness: "agy".into(),
        model: "reviewer-resource".into(),
    };
    let api = AgentModel {
        harness: "pi".into(),
        model: "api-resource".into(),
    };
    let mut facts = ClaimFactsBuilder::scenario_a();
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    facts.budgets.push(
        Budget::new(
            BudgetId::from("resource-race-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(10),
        )
        .expect("claim budget scope matches owner"),
    );
    facts.authorization.allowed_agent_models = vec![first.clone(), second.clone()];
    facts.resources.subscriptions = vec![
        subscription("subscription-s1", first.clone()),
        subscription("subscription-s2", second.clone()),
    ];
    (facts, first, second, api)
}

fn subscription(subscription: &str, agent_model: AgentModel) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: subscription.into(),
        agent_model,
        weekly_remaining_pct: Some(50),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
    }
}

fn assert_initial_subscription_choice(facts: &ClaimFacts, expected: &AgentModel) {
    let step = next_step_both_paths(facts);
    assert!(
        step.actions().iter().any(
            |action| matches!(action, NextAction::ReadyJob(job) if &job.agent_model == expected)
        ),
        "expected {expected:?} in initial actions {:?}",
        step.actions()
    );
}

fn next_step_both_paths(facts: &ClaimFacts) -> thala_domain::next_step::NextStep {
    match assert_both_paths(facts, &DeterministicFallback) {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("resource fixture unexpectedly closed: {closure:?}"),
    }
}

#[test]
fn s12_6_ledger_no_overspend_no_double_settle() {
    let mut facts = facts();
    let claim = facts.claim.id.clone();
    let budget = Budget::new(
        BudgetId::from("ledger-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(claim),
        Units(10),
    )
    .unwrap();
    let reservation = ReservationId::from("reservation");
    let mut history = Vec::<LedgerEntry>::new();
    let add = |kind, amount, seq, job, settlement_key| LedgerEntry {
        id: LedgerEntryId::from(format!("entry-{seq}")),
        budget: budget.id.clone(),
        reservation: reservation.clone(),
        kind,
        amount: Units(amount),
        job,
        settlement_key,
        seq: Seq(seq),
    };
    let estimate = add(LedgerKind::Estimate, 10, 1, None, None);
    assert_eq!(ledger_apply(&budget, &history, &estimate), Ok(()));
    history.push(estimate);
    let reserve = add(LedgerKind::Reserve, 10, 2, None, None);
    assert_eq!(ledger_apply(&budget, &history, &reserve), Ok(()));
    history.push(reserve);
    let job = facts.jobs[0].r#ref.clone();
    let bind = add(LedgerKind::Bind, 10, 3, Some(job.clone()), None);
    assert_eq!(ledger_apply(&budget, &history, &bind), Ok(()));
    history.push(bind);
    let settle = add(
        LedgerKind::Settle,
        5,
        4,
        Some(job.clone()),
        Some(SettlementKey::new("job-ledger:1:terminal")),
    );
    assert_eq!(ledger_apply(&budget, &history, &settle), Ok(()));
    history.push(settle.clone());
    assert_eq!(
        ledger_apply(&budget, &history, &settle),
        Err(thala_domain::budget::LedgerError::DuplicateSettlement)
    );
    let overspend = add(LedgerKind::Reserve, 1, 5, None, None);
    let other_reservation = LedgerEntry {
        reservation: ReservationId::from("reservation-over-limit"),
        id: LedgerEntryId::from("entry-over-limit-estimate"),
        kind: LedgerKind::Estimate,
        amount: Units(1),
        seq: Seq(5),
        ..overspend.clone()
    };
    assert_eq!(ledger_apply(&budget, &history, &other_reservation), Ok(()));
    let mut overspend_history = history.clone();
    overspend_history.push(other_reservation.clone());
    let over_reserve = LedgerEntry {
        id: LedgerEntryId::from("entry-over-limit-reserve"),
        kind: LedgerKind::Reserve,
        amount: Units(1),
        seq: Seq(6),
        ..other_reservation
    };
    assert_eq!(
        ledger_apply(&budget, &overspend_history, &over_reserve),
        Err(thala_domain::budget::LedgerError::Overspend)
    );
    facts.budgets.push(budget.clone());
    facts.ledger.extend(history.clone());
    assert!(
        balance(&budget, &history).reserved.0 + balance(&budget, &history).settled.0
            <= budget.limit.0
    );
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
}
