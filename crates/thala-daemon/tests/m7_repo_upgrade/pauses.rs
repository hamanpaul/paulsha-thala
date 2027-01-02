use super::*;
use std::process::Command;
use thala_store::migrate;

// CI 從 0001–0007 建庫。另指定 v0.0.4 建置目錄即可連同舊 Core 初始化、
// 舊 CLI 收件、結案與拒開新版資料庫一併驗證，兩條路都在獨立暫存目錄執行。
#[test]
fn upgrade_two_repos_from_schema_seven_keeps_closed_claim() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut config, _) = setup(&alpha);
    register_both(&mut config, &alpha, &beta);
    let path = common::cli::write_config(&alpha, &config).unwrap();
    let database = common::cli::state_db(&config);
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let old = std::env::var_os("THALA_V004_BIN_DIR").map(std::path::PathBuf::from);
    let run = |exe: &Path, args: &[&str]| {
        Command::new(exe)
            .arg("--config")
            .arg(&path)
            .args(args)
            .env_clear()
            .envs(&config.inherited_env)
            .env("HOME", &config.paths.credential_source_home)
            .current_dir(alpha.root.path())
            .output()
            .unwrap()
    };
    let cli = if let Some(dir) = &old {
        let init = run(
            &dir.join("thala-core"),
            &[
                "--init",
                "--volume-set-key",
                "00000000000000000000000000000007",
            ],
        );
        assert!(init.status.success(), "{init:?}");
        dir.join("thala")
    } else {
        let mut db = Connection::open(database).unwrap();
        migrate::migrate_with(&mut db, &migrate::MIGRATIONS[..7], None).unwrap();
        env!("CARGO_BIN_EXE_thala").into()
    };
    let intake = run(&cli, &["intake", "open"]);
    assert!(intake.status.success(), "{intake:?}");
    for (id, repo) in [("claim-a", ALPHA), ("claim-b", BETA)] {
        let input = common::cli::write_submit(&alpha, id, true).unwrap();
        let mut request: SubmitRecord = serde_json::from_slice(&fs::read(&input).unwrap()).unwrap();
        request.repo = repo.into();
        request.spec = ClaimFactsBuilder::new(id).build().spec;
        request.target_branch = "main".into();
        request.authorization.same_uid_opt_in = true;
        fs::write(&input, serde_json::to_vec(&request).unwrap()).unwrap();
        let output = run(&cli, &["submit", "--file", input.to_str().unwrap()]);
        assert!(output.status.success(), "{id} {output:?}");
    }
    let cancel = run(&cli, &["cancel", "claim-a", "--reason", "升級前結案"]);
    assert!(cancel.status.success(), "{cancel:?}");
    let status = ["status", "--json"];
    let before = run(&cli, &status);
    assert!(before.status.success(), "{before:?}");
    let mut db = Connection::open(database).unwrap();
    let version = |db: &Connection| {
        db.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
            .unwrap()
    };
    assert_eq!(version(&db), 7);
    // Core 尚未輪詢，沒有目標分支 snapshot。直接比對升級前後的原始結案收據。
    let claims = |db: &Connection| {
        db.prepare("SELECT claim_id, repo, closure_json, closure_seq FROM claims ORDER BY claim_id")
            .unwrap()
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<u64>>(3)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let original = claims(&db);
    assert_eq!(original.len(), 2);
    assert_eq!(original[0].0, "claim-a");
    assert_eq!(original[0].1, ALPHA);
    assert!(original[0].2.is_some() && original[0].3.is_some());
    assert_eq!(original[1], ("claim-b".into(), BETA.into(), None, None));
    migrate::migrate(&mut db).unwrap();
    assert_eq!(version(&db), migrate::MIGRATIONS.last().unwrap().0);
    assert_eq!(claims(&db), original);
    drop(db);
    let after = run(Path::new(env!("CARGO_BIN_EXE_thala")), &status);
    assert!(after.status.success(), "{after:?}");
    if old.is_some() {
        let refused = run(&cli, &status);
        assert!(!refused.status.success());
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("db=8, binary_max=7"),
            "{refused:?}"
        );
    }
}

#[test]
fn paused_work_survives_restart_collects_once_and_resumes_at_the_next_step() {
    use super::sync::{awaiting_approval, wait_for_claim};
    use thala_domain::projection::{PauseKey, PauseStateKind};
    use write::pauses::{active, is_paused, pause, resume};
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut config, mut scenario) = setup(&alpha);
    let release = alpha.root.path().join("finish-build");
    scenario["wait_for_release_file"] = serde_json::json!(release);
    common::cli::configure_fake_discovery(&alpha, &mut config, &scenario).unwrap();
    register_both(&mut config, &alpha, &beta);
    let (db, a, instance) = submit_alpha(&alpha, &config, &scenario);
    tick(&alpha, &config, &instance);
    let one = PauseKey::Claim(a.clone());
    let all = PauseKey::Repo(BETA.into());
    assert_eq!(facts::load_slot_usage(&db).unwrap().pending_ready_global, 1);
    pause(&db, &one, "cli", "派工後未啟動").unwrap();
    pause(&db, &all, "cli", "新收件也要等").unwrap();
    assert!(!is_paused(&db, &a).unwrap());
    drop(db);
    tick(&alpha, &config, &instance);
    let db = common::launch::open_test_store(&alpha).unwrap();
    assert!(is_paused(&db, &a).unwrap());
    assert_eq!(facts::load_slot_usage(&db).unwrap().pending_ready_global, 0);
    // 在 repo 暫停已套用後收件，下一輪不會為新 claim 派工。
    let b = submit(&db, &alpha, &config, &beta, BETA).claim;
    assert!(is_paused(&db, &b).unwrap());
    resume(&db, &one, "cli", None).unwrap();
    assert!(is_paused(&db, &a).unwrap());
    tick(&alpha, &config, &instance);
    assert!(!is_paused(&db, &a).unwrap());
    assert_eq!(facts::load_slot_usage(&db).unwrap().pending_ready_global, 0);
    assert!(facts::load_jobs(&db, &b).unwrap().is_empty());
    tick(&alpha, &config, &instance);
    assert!(facts::load_jobs(&db, &b).unwrap().is_empty());
    assert_eq!(
        facts::load_slot_usage(&db).unwrap().pending_ready_global,
        1,
        "{:?}",
        facts::load_derived_view(&db, &a)
    );

    let mut daemon = common::daemon::spawn_daemon(&alpha, &config).unwrap();
    wait_for_claim(&mut daemon, &db, &a, |_| {
        facts::load_jobs(&db, &a)
            .unwrap()
            .iter()
            .any(|j| matches!(j.state, JobState::Launched(_)))
    });
    let running = pause(&db, &one, "cli", "讓這一步完成").unwrap();
    assert_eq!(running.active[0].state, PauseStateKind::Queued);
    assert_eq!(running.active[0].pending.jobs.len(), 1);
    wait_for_claim(&mut daemon, &db, &a, |_| {
        active(&db, Some(&one)).unwrap()[0].state == PauseStateKind::Waiting
    });
    // 固定收取與建立 ref 之間的空檔，不能讓 --wait 提早回覆已暫停。
    db.execute_batch(
        "CREATE TRIGGER interrupt_ref BEFORE INSERT ON git_operations
         WHEN NEW.kind='create_candidate_ref'
         BEGIN SELECT RAISE(ABORT, 'interrupted ref'); END;",
    )
    .unwrap();
    fs::write(&release, []).unwrap();
    wait_for_claim(&mut daemon, &db, &a, |_| {
        !facts::load_claim_facts(&db, &a)
            .unwrap()
            .candidates
            .is_empty()
    });
    assert_eq!(
        active(&db, Some(&one)).unwrap()[0].state,
        PauseStateKind::Waiting
    );
    db.execute_batch("DROP TRIGGER interrupt_ref").unwrap();
    resume(&db, &all, "cli", None).unwrap();
    wait_for_claim(&mut daemon, &db, &b, |v| {
        awaiting_approval(v)
            && !facts::load_claim_facts(&db, &a)
                .unwrap()
                .candidate_refs
                .is_empty()
    });
    let collected = facts::load_claim_facts(&db, &a).unwrap();
    assert_eq!(collected.jobs.len(), 2);
    assert_eq!(collected.candidates.len(), 1);
    assert_eq!(facts::load_job_results(&db, &a).unwrap().len(), 1);
    assert!(write::pauses::pending(&db, &one).unwrap().jobs.is_empty());
    assert_eq!(collected.candidate_refs.len(), 1);
    assert_eq!(
        collected.candidate_refs[0].candidate,
        collected.candidates[0].id
    );
    let operations = &collected.git_operations;
    assert!(
        operations.iter().all(|op| matches!(
            op.kind,
            GitOperationKind::CreateCandidateRef | GitOperationKind::DeleteBranch
        )),
        "{operations:?}"
    );
    assert_eq!(
        operations
            .iter()
            .filter(|op| op.kind == GitOperationKind::CreateCandidateRef)
            .count(),
        1
    );
    wait_for_claim(&mut daemon, &db, &a, |_| {
        active(&db, Some(&one)).unwrap()[0].state == PauseStateKind::Paused
    });

    // 先答覆 beta，再讓 Core 重啟一輪。暫停期間留住原問題與回答。
    let before = common::worktree::checkout(&beta);
    pause(&db, &all, "cli", "先收回答").unwrap();
    wait_for_claim(&mut daemon, &db, &b, |_| is_paused(&db, &b).unwrap());
    approve(&alpha, &config, &b, approval(&db, &b).unwrap());
    drop(daemon);
    tick(&alpha, &config, &instance);
    assert_eq!(
        facts::load_pending_answer_requests(&db, &b).unwrap().len(),
        1
    );
    assert_eq!(common::worktree::checkout(&beta), before);
    assert!(facts::load_claim_facts(&db, &b)
        .unwrap()
        .merge_queue
        .position
        .is_none());
    resume(&db, &all, "cli", None).unwrap();
    let mut daemon = common::daemon::spawn_daemon(&alpha, &config).unwrap();
    wait_for_claim(&mut daemon, &db, &b, |v| {
        let rejected: bool=db.query_row("SELECT EXISTS(SELECT 1 FROM answer_requests WHERE claim_id=?1 AND outcome<>'applied')",
            [b.as_ref()],|r|r.get(0)).unwrap();
        assert!(!rejected, "重新排隊時不得丟棄仍有效的核准");
        v.closed
    });
    assert_ne!(common::worktree::checkout(&beta), before);
    assert_eq!(facts::load_job_results(&db, &a).unwrap().len(), 1);
    resume(&db, &one, "cli", None).unwrap();
    wait_for_claim(&mut daemon, &db, &a, awaiting_approval);
    approve(&alpha, &config, &a, approval(&db, &a).unwrap());
    let done = wait_for_claim(&mut daemon, &db, &a, |v| v.closed);
    assert!(matches!(done.claim.closure, Some(Closure::Done(_))));
    assert_eq!(
        done.jobs
            .iter()
            .filter(|j| j.stage.as_ref() == "build"
                && matches!(j.state, JobState::Terminal { collected: true }))
            .count(),
        1
    );
    assert_eq!(done.candidates, collected.candidates);
}
