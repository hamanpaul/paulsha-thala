use super::validate_builder_blocker;
use serde_json::{json, Value};
use thala_domain::evidence::{EvidenceProducer, EvidenceVerdict, Finding, FindingDisposition};
use thala_domain::facts::ClaimFacts;
use thala_domain::job::{FailureClass, Job, JobOutcome};
use thala_domain::persona::Persona;
use thala_testkit::builders::ClaimFactsBuilder;

fn repair() -> (ClaimFacts, Job, Value) {
    repair_on(ClaimFactsBuilder::new("repair-report").accepted_candidate("repair-tree", "T0"))
}

fn repair_on(builder: ClaimFactsBuilder) -> (ClaimFacts, Job, Value) {
    let mut facts = builder.build();
    let mut job = facts
        .jobs
        .iter()
        .find(|j| j.persona == Persona::Builder)
        .unwrap()
        .clone();
    job.r#ref.attempt += 1;
    job.input.candidate_input = Some(facts.candidates[0].id.clone());
    let review = facts
        .evidence
        .iter_mut()
        .find(|e| matches!(e.producer, EvidenceProducer::Reviewer { .. }))
        .unwrap();
    review.verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "修正要求".into(),
            disposition: FindingDisposition::Repair,
        }],
    };
    let payload = json!({"blocker": {
        "kind":"spec_conflict", "evidence": review.id, "finding":"修正要求",
        "reason":"需要調整 scope"
    }});
    (facts, job, payload)
}

fn collect(facts: &ClaimFacts, job: &Job, payload: Value, unchanged: bool) -> JobOutcome {
    let mut outcome = JobOutcome::Completed { payload };
    validate_builder_blocker(facts, job, &mut outcome, unchanged);
    outcome
}

#[test]
fn m7_builder_blocker_reason_fits_2000_bytes_without_splitting_utf8() {
    let (facts, job, mut payload) = repair();
    for (reason, expected) in [
        ("a".repeat(2_001), "a".repeat(2_000)),
        ("理".repeat(667), "理".repeat(666)),
        (format!("{}理由", " ".repeat(2_000)), "理由".to_owned()),
    ] {
        payload["blocker"]["reason"] = json!(reason);
        let result = collect(&facts, &job, payload.clone(), true);
        let blocker = result.builder_blocker().unwrap();
        assert_eq!(blocker.reason.as_str().len(), expected.len());
        assert_eq!(blocker.reason.as_str(), expected);
    }
}

#[test]
fn m7_builder_blocker_requires_an_unchanged_tree_and_typed_payload() {
    let (facts, job, mut payload) = repair();
    for kind in ["spec_conflict", "not_fixable_by_file_changes"] {
        payload["blocker"]["kind"] = json!(kind);
        let result = collect(&facts, &job, payload.clone(), true);
        assert_eq!(
            result,
            JobOutcome::Completed {
                payload: payload.clone()
            }
        );
        assert_eq!(
            collect(&facts, &job, payload.clone(), false),
            JobOutcome::Failed(FailureClass::OutputInvalid)
        );
    }
    for (key, value) in [
        ("kind", "other"),
        ("reason", " "),
        ("unexpected", "pass"),
        ("evidence", "unknown"),
        ("finding", "unknown"),
    ] {
        let mut invalid = payload.clone();
        invalid["blocker"][key] = json!(value);
        assert_eq!(
            collect(&facts, &job, invalid, true),
            JobOutcome::Failed(FailureClass::OutputInvalid),
            "{key}"
        );
    }
    payload["accepted"] = json!(true);
    assert_eq!(
        collect(&facts, &job, payload, true),
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
}

#[test]
fn m7_builder_blocker_cannot_refer_to_another_input_or_superseded_review() {
    let (mut facts, job, payload) = repair();
    let mut other = job.clone();
    other.input.candidate_input = Some("other".into());
    assert_eq!(
        collect(&facts, &other, payload.clone(), true),
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
    other = job.clone();
    other.claim = "other".into();
    assert_eq!(
        collect(&facts, &other, payload.clone(), true),
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
    let mut pass = facts
        .evidence
        .iter()
        .find(|e| matches!(e.producer, EvidenceProducer::Reviewer { .. }))
        .unwrap()
        .clone();
    facts
        .evidence_seq
        .insert(pass.id.clone(), thala_domain::ids::Seq(10));
    pass.id = "newer-pass".into();
    pass.verdict = EvidenceVerdict::Pass;
    facts
        .evidence_seq
        .insert(pass.id.clone(), thala_domain::ids::Seq(20));
    facts.evidence.push(pass);
    assert_eq!(
        collect(&facts, &job, payload, true),
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
}

#[test]
fn m7_builder_blocker_unchanged_head_needs_a_clean_measured_worktree() {
    use thala_domain::agent::{BuildInputKind, BuildLocationFacts};
    use thala_domain::job::{RuntimeEnvelope, TerminalRecord, WorkspaceCheckFacts};
    use thala_git::fixture::RepoFixture;

    let repo = RepoFixture::init(false);
    let path = repo.dir.path();
    let head = repo.commit_file("tracked", b"before", "初始內容");
    let tree = repo.cli.tree_id_of(&head).unwrap();
    let baseline = repo.cli.tracked_file_baseline(path).unwrap();
    let (facts, mut job, payload) = repair();
    let db = thala_store::connection::open_fixture_in_memory().unwrap();
    thala_testkit::builders::write_claim_facts_fixture(&db, &facts).unwrap();
    let (_, mut launch, mut result) = super::tests::reviewer_scenario(job.claim.as_ref(), payload);
    launch.persona = Persona::Builder;
    launch.job = job.r#ref.clone();
    launch.stage = job.stage.clone();
    launch.worktree_path = Some(path.display().to_string());
    launch.launch_commit = Some(head.clone());
    launch.checkout_baseline_digest = Some(super::Digest::of_slice(&baseline));
    job.last_runtime_envelope = Some(RuntimeEnvelope {
        runtime_instance_id: launch.runtime_instance_id.clone(),
        nonce: launch.nonce.clone(),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
    });
    result.binding.job = job.r#ref.clone();
    result.binding.stage_contract_digest = job.stage_contract_digest;
    result.binding.input_manifest_digest = job.input.digest();
    result.binding.resolved_agent_model = job.agent_model.clone();
    let harvest = |measured: bool| {
        let tracked = repo.cli.tracked_file_baseline(path).unwrap();
        let terminal = TerminalRecord {
            format_version: 1,
            job: job.r#ref.clone(),
            runtime_instance_id: launch.runtime_instance_id.clone(),
            nonce: launch.nonce.clone(),
            exit_code: Some(0),
            timed_out: false,
            stragglers_killed: 0,
            rate_limit_retry_after_secs: None,
            quota_windows: vec![],
            observed_agent_model: Some(job.agent_model.clone()),
            payload: None,
            failure_markers: Default::default(),
            used_skills: vec![],
            skill_usage_reported: false,
            skills_after: vec![],
            build_location: measured.then(|| BuildLocationFacts {
                input: BuildInputKind::CurrentCandidate,
                gate_job: false,
                mutating_job: true,
                measured_with_isolated_git: true,
                cwd_in_worktree: true,
                worktree_fresh_at_launch: true,
                tracked_matches_baseline: tracked == baseline,
                runner: None,
                executed_artifacts: None,
                gate_build_succeeded: None,
                artifacts_verified: None,
                launch_tree: Some(tree.clone()),
                head_tree: Some(tree.clone()),
            }),
            workspace_check: Some(WorkspaceCheckFacts {
                head_branch: None,
                head_commit: repo.cli.head_commit(path).unwrap(),
                head_descends_from_launch: true,
                registered_branch: None,
                worktrees_after: Default::default(),
                seed_digests_after: Default::default(),
            }),
        };
        let mut collected = result.clone();
        let (candidate, _) = super::builder_candidate_at_harvest(
            &db,
            &repo.cli,
            &crate::config::runtime_paths_from(path, path),
            30,
            &facts,
            &job,
            &launch,
            Some(&terminal),
            &mut collected,
        )
        .unwrap();
        assert!(candidate.is_none());
        collected.outcome
    };
    let invalid = JobOutcome::Failed(FailureClass::OutputInvalid);
    assert_eq!(harvest(true), result.outcome);
    std::fs::write(path.join("tracked"), "修改").unwrap();
    assert_eq!(harvest(true), invalid);
    std::fs::write(path.join("tracked"), "before").unwrap();
    std::fs::write(path.join("new"), "未追蹤").unwrap();
    assert_eq!(harvest(true), invalid);
    std::fs::remove_file(path.join("new")).unwrap();
    assert_eq!(harvest(false), invalid);
    assert_eq!(harvest(true), result.outcome);
}

/// 審查意見只能靠改 commit 訊息滿足時，builder 會新增沒有內容變更的 commit（#118）。
/// 這時直接交主 agent 決定，不能一路重試到用完。
#[test]
fn m7_repair_that_only_adds_a_commit_asks_the_main_agent() {
    use thala_domain::agent::{BuildInputKind, BuildLocationFacts};
    use thala_domain::decision::DecisionKind;
    use thala_domain::ids::{BranchName, ClaimId, Seq, WorktreeId};
    use thala_domain::job::{BuilderBlockerKind, TerminalRecord, WorkspaceCheckFacts};
    use thala_domain::worktree::{WorktreeEvent, WorktreeIntent, WorktreeRecord};
    use thala_git::fixture::RepoFixture;

    let repo = RepoFixture::init(false);
    let base = repo.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    let source = repo.commit_file("tracked", b"before", "受審的 candidate");
    let identity = repo
        .cli
        .candidate_identity_of(&ClaimId::from("repair-report"), &source, &base)
        .unwrap();
    let (mut facts, mut job, _) =
        repair_on(ClaimFactsBuilder::new("repair-report").accepted_candidate_identity(identity));
    let checkouts = tempfile::tempdir().unwrap();
    let path = checkouts.path().join("repair");
    let git = |dir: &std::path::Path, args: &[&str]| {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    let text = path.to_str().unwrap();
    git(
        repo.dir.path(),
        &["worktree", "add", "-q", "--detach", text, source.as_ref()],
    );
    facts.worktrees.push(WorktreeRecord {
        intent: WorktreeIntent {
            id: WorktreeId("repair@2".into()),
            job: job.r#ref.clone(),
            claim: job.claim.clone(),
            path: text.into(),
            branch: Some(BranchName::from("thala/repair-2")),
            temp_ref: None,
        },
        events: vec![(Seq(1), WorktreeEvent::Intended)],
    });
    job.reservation = "repair-reservation".into();
    facts.jobs.push(job.clone());
    let baseline = repo.cli.tracked_file_baseline(&path).unwrap();
    let payload = json!({"summary": "以新的 commit 補上 trailer"});
    let (_, mut launch, mut result) =
        super::tests::reviewer_scenario(job.claim.as_ref(), payload.clone());
    launch.persona = Persona::Builder;
    launch.job = job.r#ref.clone();
    launch.stage = job.stage.clone();
    launch.worktree_path = Some(text.into());
    launch.launch_commit = Some(source.clone());
    launch.checkout_baseline_digest = Some(super::Digest::of_slice(&baseline));
    job.last_runtime_envelope = Some(thala_domain::job::RuntimeEnvelope {
        runtime_instance_id: launch.runtime_instance_id.clone(),
        nonce: launch.nonce.clone(),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
    });
    result.binding.job = job.r#ref.clone();
    result.binding.stage_contract_digest = job.stage_contract_digest;
    result.binding.input_manifest_digest = job.input.digest();
    result.binding.resolved_agent_model = job.agent_model.clone();
    let harvest_as = |facts: &ClaimFacts, job: &Job| {
        let db = thala_store::connection::open_fixture_in_memory().unwrap();
        thala_testkit::builders::write_claim_facts_fixture(&db, facts).unwrap();
        let head = repo.cli.head_commit(&path).unwrap();
        let tree = repo.cli.tree_id_of(head.as_ref().unwrap()).unwrap();
        let terminal = TerminalRecord {
            format_version: 1,
            job: job.r#ref.clone(),
            runtime_instance_id: launch.runtime_instance_id.clone(),
            nonce: launch.nonce.clone(),
            exit_code: Some(0),
            timed_out: false,
            stragglers_killed: 0,
            rate_limit_retry_after_secs: None,
            quota_windows: vec![],
            observed_agent_model: Some(job.agent_model.clone()),
            payload: None,
            failure_markers: Default::default(),
            used_skills: vec![],
            skill_usage_reported: false,
            skills_after: vec![],
            build_location: Some(BuildLocationFacts {
                input: BuildInputKind::CurrentCandidate,
                gate_job: false,
                mutating_job: true,
                measured_with_isolated_git: true,
                cwd_in_worktree: true,
                worktree_fresh_at_launch: true,
                tracked_matches_baseline: repo.cli.tracked_file_baseline(&path).unwrap()
                    == baseline,
                runner: None,
                executed_artifacts: None,
                gate_build_succeeded: None,
                artifacts_verified: None,
                launch_tree: repo.cli.tree_id_of(&source).ok(),
                head_tree: Some(tree),
            }),
            workspace_check: Some(WorkspaceCheckFacts {
                head_branch: None,
                head_commit: head,
                head_descends_from_launch: true,
                registered_branch: None,
                worktrees_after: Default::default(),
                seed_digests_after: Default::default(),
            }),
        };
        let mut collected = result.clone();
        let (candidate, _) = super::builder_candidate_at_harvest(
            &db,
            &repo.cli,
            &crate::config::runtime_paths_from(&path, &path),
            30,
            facts,
            job,
            &launch,
            Some(&terminal),
            &mut collected,
        )
        .unwrap();
        let reasons = thala_store::facts::load_decisions(&db, &job.claim)
            .unwrap()
            .into_iter()
            .filter_map(|decision| match decision.kind {
                DecisionKind::CandidateNotRetained { reason, .. } => Some(reason),
                _ => None,
            })
            .collect::<Vec<_>>();
        (candidate, collected.outcome, reasons)
    };
    let harvest = |facts: &ClaimFacts| harvest_as(facts, &job);

    git(
        &path,
        &["commit", "-q", "--allow-empty", "-m", "補 trailer"],
    );
    let (candidate, outcome, reasons) = harvest(&facts);
    assert!(candidate.is_none());
    let blocker = outcome.builder_blocker().expect("交主 agent 決定");
    assert_eq!(blocker.kind, BuilderBlockerKind::NotFixableByFileChanges);
    assert_eq!(blocker.finding, "修正要求");
    let same = thala_domain::next_step::same_content_reason(&facts.candidates[0].id);
    assert_eq!(reasons, std::slice::from_ref(&same));

    // 忘了提交的修改仍是 builder 的失誤，照常重試。
    std::fs::write(path.join("tracked"), "忘了提交").unwrap();
    assert_eq!(
        harvest(&facts).1,
        JobOutcome::Completed {
            payload: payload.clone()
        }
    );
    std::fs::write(path.join("tracked"), "before").unwrap();

    // 沒有待修復的審查意見時不代為回報。
    let mut passed = facts.clone();
    for evidence in &mut passed.evidence {
        evidence.verdict = EvidenceVerdict::Pass;
    }
    assert_eq!(harvest(&passed).1, JobOutcome::Completed { payload });

    // 內容真的改了，就是新的 candidate。
    std::fs::write(path.join("tracked"), "after").unwrap();
    git(&path, &["commit", "-q", "-am", "修正內容"]);
    assert!(harvest(&facts).0.is_some());

    // 收取前已提交新版 spec 時，產出仍屬於建置當時的版本。
    let mut revised = facts.spec.clone();
    revised.version += 1;
    facts.spec_latest_version = revised.version;
    facts.latest_spec = Some(revised);
    let candidate = harvest(&facts).0.unwrap();
    assert_eq!(candidate.spec_version, facts.spec.version);

    // 採納新版後才收取時，舊 job 已失效，不會產生 candidate，也不會讓舊內容變成符合新版。
    facts.spec = facts.latest_spec.take().unwrap();
    facts.claim.spec.version = facts.spec.version;
    let mut stale = job.clone();
    stale.current = false;
    facts.jobs.last_mut().unwrap().current = false;
    let (candidate, _, reasons) = harvest_as(&facts, &stale);
    assert!(candidate.is_none());
    assert!(!reasons.contains(&same));
}
