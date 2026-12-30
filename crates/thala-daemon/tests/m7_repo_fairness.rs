//! 同一個 Core 依全域提交順序派工。只有一個名額時，後到的 alpha 不得超過先到的 beta。
#![cfg(feature = "test-support")]

mod common;

use common::launch_recovery::{
    make_gate_configuration_valid, ready_launch_fixture_with_valid_gates,
};
use common::TestRuntime;
use thala_daemon::config::{DaemonConfig, RepoRegistrationRecord};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::digest::Digest;
use thala_domain::gate::GateRecord;
use thala_domain::ids::{BudgetId, ClaimId, CommitId, RepoId, Seq};
use thala_domain::job::RuntimeInstanceSource;
use thala_domain::projection::SubmitRecord;
use thala_domain::resource::ConcurrencyLimitRecord;
use thala_domain::ship_candidate::TargetTip;
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_store::connection::Connection;
use thala_store::{facts, write};
use thala_testkit::builders::ClaimFactsBuilder;

fn submit(db: &Connection, runtime: &TestRuntime, repo: &str, head: &CommitId, name: &str) {
    let mut seed = ClaimFactsBuilder::new(name).build();
    make_gate_configuration_valid(&mut seed, runtime, head).unwrap();
    seed.authorization.same_uid_opt_in = true;
    let request = SubmitRecord {
        claim: seed.claim.id.clone(),
        issue: None,
        repo: repo.to_owned(),
        target_branch: seed.claim.target_branch.to_string(),
        spec: seed.spec,
        authorization: seed.authorization,
        budget: Budget::new(
            BudgetId::from(format!("budget-{name}")),
            BudgetScope::Claim,
            BudgetOwner::Claim(seed.claim.id),
            Units(100),
        )
        .unwrap(),
        workflow: seed.workflow.kind,
    };
    write::submit_claim(db, &request, &seed.workflow).unwrap();
    write::insert_plan(db, seed.plan.as_ref().unwrap()).unwrap();
    let repo = RepoId::from(repo);
    write::insert_snapshot_if_changed(
        db,
        SnapshotKind::GitTargetTip,
        SnapshotBody::GitTargetTip(TargetTip {
            repo: repo.clone(),
            branch: seed.claim.target_branch,
            commit: head.clone(),
        }),
        1,
    )
    .unwrap();
    for (i, gate) in seed.gates.into_iter().enumerate() {
        write::insert_repo_gate(
            db,
            &repo,
            &GateRecord {
                content_digest: Digest::of(&gate),
                gate,
                source_commit: head.clone(),
                created_seq: Seq(i as u64 + 1),
            },
        )
        .unwrap();
    }
}

fn tick(
    runtime: &TestRuntime,
    config: &DaemonConfig,
    instance: &str,
    db: &Connection,
    expected: &ClaimId,
) {
    let mut core = common::core_loop::spawn_core(runtime, config, instance).unwrap();
    core.wait_for_first_tick()
        .unwrap_or_else(|err| panic!("{err}\n{}", core.stderr_diagnostics()));
    core.request_stop().unwrap();
    assert!(
        core.wait().unwrap().success(),
        "{}",
        core.stderr_diagnostics()
    );
    let ready = facts::load_launchable_jobs(db).unwrap();
    let owners = ready.iter().map(|job| &job.claim).collect::<Vec<_>>();
    assert_eq!(owners, [expected], "{}", core.stderr_diagnostics());
}

#[test]
fn alpha_backlog_cannot_overtake_beta_after_the_shared_slot_is_released() {
    let (alpha, mut config, db, busy) = ready_launch_fixture_with_valid_gates();
    let beta = TestRuntime::new().unwrap();
    beta.git_fixture(&["commit", "--allow-empty", "-qm", "beta"])
        .unwrap();
    let alpha_id = facts::load_claim_facts(&db, &busy.claim)
        .unwrap()
        .claim
        .repo;
    let beta_id = "repo-beta";
    config.repo_dir.clear();
    config.repos = [(alpha_id.as_ref(), &alpha), (beta_id, &beta)]
        .into_iter()
        .map(|(id, runtime)| RepoRegistrationRecord {
            repo_id: id.to_owned(),
            repo_dir: runtime.repo_dir.to_str().unwrap().into(),
            target_branch: None,
            forge: None,
        })
        .collect();
    config.concurrency_limits = Some(ConcurrencyLimitRecord {
        global: 1,
        default_per_subscription: 1,
        per_subscription: Default::default(),
        per_provider: Default::default(),
    });
    config.validate().unwrap();
    let instance =
        write::record_runtime_instance(&db, RuntimeInstanceSource::Injected, "fairness", 1)
            .unwrap()
            .runtime_instance_id;
    let alpha_head = common::worktree::checkout(&alpha);
    let beta_head = common::worktree::checkout(&beta);
    // 登記順序、repo 名稱與 claim 名稱都讓 alpha 排前面，唯有提交順序讓 beta 排在積壓的 alpha 前。
    submit(&db, &alpha, alpha_id.as_ref(), &alpha_head, "alpha-early");
    submit(&db, &alpha, beta_id, &beta_head, "beta");
    for i in 0..6 {
        submit(
            &db,
            &alpha,
            alpha_id.as_ref(),
            &alpha_head,
            &format!("alpha-late-{i}"),
        );
    }
    tick(&alpha, &config, &instance, &db, &busy.claim);
    for (old, next) in [
        (busy.claim, ClaimId::from("alpha-early")),
        (ClaimId::from("alpha-early"), ClaimId::from("beta")),
        (ClaimId::from("beta"), ClaimId::from("alpha-late-0")),
    ] {
        write::cancel_claim(&db, &old, "釋出唯一名額", 2, 0).unwrap();
        assert!(facts::load_launchable_jobs(&db).unwrap().is_empty());
        tick(&alpha, &config, &instance, &db, &next);
    }
}
