//! 用正式 CLI 裁決第二個 repo 的事故，並從同一個資料庫重新派工。
use super::*;
use serde_json::Value;

fn run(site: &Deployment, args: &[&str]) -> Value {
    let out = common::cli::run(&site._alpha, &site.config, args).unwrap();
    assert!(
        out.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn incident(site: &Deployment, index: usize) -> String {
    let job = &site.jobs[index];
    write::record_isolation_incident(
        &site.db,
        &job.r#ref,
        &job.claim,
        "before_agent",
        "leak",
        "測試隔離事故",
        now(),
    )
    .unwrap()
}

fn resolve(site: &Deployment, id: &str, resolution: &str) {
    let report = run(
        site,
        &[
            "trial",
            "isolation",
            "resolve",
            "--incident",
            id,
            "--resolution",
            resolution,
            "--note",
            "已檢查",
        ],
    );
    assert_eq!(report["incident"], id);
    assert_eq!(report["resolution"], resolution);
    assert_eq!(report["訊息"], "已記錄裁決，現場清理由 daemon 執行");
}

#[test]
fn multi_repo_isolation_retry_resumes_only_the_affected_claim_in_its_checkout() {
    let site = Deployment::new();
    let beta = &site.jobs[1];
    let alpha_before = facts::load_jobs(&site.db, &site.jobs[0].claim).unwrap();
    let id = incident(&site, 1);
    let list = run(&site, &["trial", "isolation", "list"]);
    let row = &list["incidents"][0];
    assert_eq!(row["incident"], id);
    assert_eq!(row["claim"], beta.claim.as_ref());
    assert!(row["resolution"].is_null());
    resolve(&site, &id, "retry");
    assert_eq!(
        facts::load_jobs(&site.db, &site.jobs[0].claim).unwrap(),
        alpha_before
    );
    assert!(!facts::load_jobs(&site.db, &beta.claim).unwrap()[0].current);

    let mut git = GitCli::open(&site._beta.repo_dir).unwrap();
    thala_daemon::core_loop::process_claim_with_supersede_hook_for_test(
        &site.db,
        &site.config,
        &mut git,
        &beta.claim,
        now(),
        |_, _| {},
    )
    .unwrap();
    let jobs = facts::load_jobs(&site.db, &beta.claim).unwrap();
    let retry = jobs
        .iter()
        .find(|j| j.current && j.stage == beta.stage)
        .expect("beta 裁決後應重派同一 stage");
    assert_eq!(retry.r#ref.attempt, beta.r#ref.attempt + 1);
    site.launch(2);
    assert!(!site.runtime_dir(1).exists());
    assert_job_checkout(&site, 0, &site.jobs[0]);
    assert_job_checkout(&site, 1, retry);
}

#[test]
fn multi_repo_pending_incident_holds_the_ready_job_but_not_its_peer() {
    let site = Deployment::new();
    let id = incident(&site, 1);
    site.launch(1);
    assert!(matches!(site.state(0), JobState::Launched(_)));
    assert_eq!(site.state(1), JobState::Ready);
    assert!(!site.runtime_dir(1).exists());
    resolve(&site, &id, "withdraw");
    assert!(matches!(site.state(0), JobState::Launched(_)));
}

#[cfg(target_os = "linux")]
#[test]
fn unlaunched_incident_cleanup_uses_the_claim_worktree_root() {
    let site = Deployment::new();
    let job = &site.jobs[1];
    let facts = facts::load_claim_facts(&site.db, &job.claim).unwrap();
    let stage = thala_domain::next_step::stage_for_ready_job(&facts, &job.stage).unwrap();
    let beta = site.config.for_repo(facts.claim.repo.as_ref()).unwrap();
    let intent = thala_domain::worktree::worktree_intent_for(
        &job.r#ref,
        &stage,
        &job.claim,
        None,
        &beta.paths.worktree_root,
    );
    thala_daemon::worktree::ensure_worktree_created(
        &site.config,
        &site.db,
        job,
        &intent,
        &common::worktree::checkout(&site._beta),
        JobIsolation::SameUidOptIn,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap();
    let tree = Path::new(&intent.path);
    assert!(tree.join("beta.txt").is_file());
    let id = incident(&site, 1);
    resolve(&site, &id, "retry");

    let mut config = site.config.clone();
    config.core_uid = Some(thala_daemon::platform::unix::current_uid_gid());
    // checkout 缺失不得使用另一個 repo，也不能提前記下清理完成。
    let dir = std::mem::replace(
        &mut config.repos[1].repo_dir,
        site._beta
            .root
            .path()
            .join("missing")
            .to_string_lossy()
            .into_owned(),
    );
    let entries = thala_daemon::uid_lease::tick(&site.db, &config).unwrap();
    assert!(entries
        .iter()
        .any(|entry| entry.job.as_ref() == Some(&job.r#ref)));
    let list = || run(&site, &["trial", "isolation", "list"]);
    assert!(list()["incidents"][0]["cleanup"].is_null());
    config.repos[1].repo_dir = dir;
    let entries = thala_daemon::uid_lease::tick(&site.db, &config).unwrap();
    assert!(entries.is_empty(), "{entries:?}");
    let record = list();
    let detail = record["incidents"][0]["cleanup"]["detail"]
        .as_str()
        .unwrap();
    assert!(
        detail.contains("清理完成") && !detail.contains("root daemon"),
        "{detail}"
    );
    assert!(tree.join("beta.txt").is_file());
}

#[test]
fn multi_repo_isolation_withdraw_preserves_the_other_incident() {
    let site = Deployment::new();
    let a = incident(&site, 0);
    let b = incident(&site, 1);
    resolve(&site, &b, "withdraw");
    let rows = run(&site, &["trial", "isolation", "list"]);
    let rows = rows["incidents"].as_array().unwrap();
    assert!(rows
        .iter()
        .any(|i| i["incident"] == a && i["resolution"].is_null()));
    assert!(rows
        .iter()
        .any(|i| i["incident"] == b && i["resolution"]["resolution"] == "withdraw"));
    for (i, job) in site.jobs.iter().enumerate() {
        let f = facts::load_claim_facts(&site.db, &job.claim).unwrap();
        assert_eq!(f.claim.closure.is_some(), i == 1);
        assert_eq!(f.unresolved_isolation_incidents.is_empty(), i == 1);
    }
}
