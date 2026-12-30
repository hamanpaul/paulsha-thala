use super::*;
use std::process::Stdio;
use thala_store::write::pauses;

fn ok(path: &Path, args: &[&str]) -> String {
    let out = cli(path, args);
    assert!(out.status.success(), "{args:?} {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn pause_layers_before_first_view_match_online_and_offline() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut config, _) = setup(&alpha);
    register_both(&mut config, &alpha, &beta);
    let (mut daemon, path) = start(&alpha, &config);
    let path = &path;
    let id = "pause-test";
    let both = cli(
        path,
        &["pause", "--claim", id, "--repo", BETA, "--reason", "維護"],
    );
    assert_eq!(both.status.code(), Some(2));
    rejected(cli(path, &["resume", "--repo", "unknown"]), "repo 未登記");
    let health = cli(path, &["health", "--quiet"]).status;
    let first = ok(
        path,
        &[
            "pause",
            "--repo",
            BETA,
            "--reason",
            "維護",
            "--wait",
            "--timeout",
            "20",
        ],
    );
    assert!(
        first.contains("已排入 changed=true")
            && first.contains("等待完成")
            && first.contains("已暫停"),
        "{first}"
    );
    let empty: serde_json::Value = serde_json::from_str(&ok(path, &["status"])).unwrap();
    assert_eq!(empty["repo_pauses"][0]["scope"]["repo"], BETA);
    assert_eq!(empty["repo_pauses"][0]["state"], "paused");
    assert!(ok(path, &["status", "--text"]).contains("理由=維護"));
    let repos = list(path);
    assert!(
        repos.contains("repo=team/beta target_branch=main 可派工=否 狀態=已暫停"),
        "{repos}"
    );
    assert!(
        repos.contains("理由=維護")
            && repos.contains("repo=team/alpha target_branch=main 可派工=是")
    );
    assert_eq!(cli(path, &["health", "--quiet"]).status, health);

    let file = submit_file(&alpha, BETA, id);
    ok(path, &["submit", "--file", file.to_str().unwrap()]);
    ok(
        path,
        &[
            "pause",
            "--claim",
            id,
            "--reason",
            "確認需求",
            "--wait",
            "--timeout",
            "20",
        ],
    );
    let same = ok(path, &["pause", "--claim", id, "--reason", "不同原因"]);
    assert!(
        same.contains("changed=false") && same.contains("確認需求") && !same.contains("不同原因")
    );
    let status = || -> serde_json::Value {
        serde_json::from_str(&ok(path, &["status", "--claim", id])).unwrap()
    };
    let next = || -> serde_json::Value {
        serde_json::from_str(&ok(path, &["next-step", "--claim", id])).unwrap()
    };
    let live = status();
    assert_eq!(live["degraded"], false);
    let claim = &live["claims"][0];
    assert_eq!(claim["view_stale"], true);
    let holds = &claim["pauses"];
    assert_eq!(holds[0]["scope"]["repo"], BETA);
    assert_eq!(holds[1]["scope"]["claim"], id);
    assert_eq!(holds[1]["reason"], "確認需求");
    assert_eq!(holds[1]["state"], "paused");
    assert_eq!(holds[1]["action"], "pause");
    assert!(holds[1]["applied_seq"].as_u64().unwrap() > holds[1]["opened_seq"].as_u64().unwrap());
    assert_eq!(
        holds[1]["opened_by"],
        format!("cli uid={}", fs::metadata(path).unwrap().uid())
    );
    assert!(holds[1]["opened_unix"].as_u64().unwrap() > 0);
    assert_eq!(&next()["pauses"], holds);
    let text = ok(path, &["status", "--text"]);
    assert!(
        text.contains("已暫停") && text.contains("維護") && text.contains("確認需求"),
        "{text}"
    );
    rejected(
        cli(path, &["resume", "--claim", id, "--expect-seq", "0"]),
        "暫停序號已變更",
    );
    let resumed = ok(path, &["resume", "--repo", BETA]);
    assert!(resumed.contains("仍暫停 claim=pause-test") && resumed.contains("恢復 排隊中"));
    wait(&mut daemon, || {
        list(path)
            .contains("repo=team/beta target_branch=main 可派工=是 狀態=已載入 單獨暫停的 claim=1")
    });
    drop(daemon);
    let offline = status();
    assert_eq!(offline["degraded"], true);
    assert_eq!(
        offline["claims"][0]["pauses"],
        serde_json::json!([holds[1]])
    );
    assert_eq!(next()["pauses"], offline["claims"][0]["pauses"]);
    ok(
        path,
        &[
            "resume",
            "--claim",
            id,
            "--expect-seq",
            &holds[1]["opened_seq"].to_string(),
        ],
    );
    assert!(ok(path, &["resume", "--claim", id]).contains("changed=false"));
    let resuming = next();
    assert_eq!(resuming["pauses"][0]["state"], "paused");
    assert_eq!(resuming["pauses"][1]["state"], "queued");
    assert_eq!(resuming["pauses"][1]["action"], "resume");
    assert_eq!(status()["claims"][0]["pauses"], resuming["pauses"]);

    // 即使範圍內沒有 job，daemon 離線時也不能回報已暫停。
    let timed = cli(
        path,
        &[
            "pause",
            "--repo",
            ALPHA,
            "--reason",
            "尚未開工",
            "--wait",
            "--timeout",
            "0",
        ],
    );
    assert_eq!(timed.status.code(), Some(5), "{timed:?}");
    assert!(String::from_utf8_lossy(&timed.stderr).contains("請求仍有效"));
    let queued: serde_json::Value = serde_json::from_str(&ok(path, &["status"])).unwrap();
    assert_eq!(queued["repo_pauses"][0]["state"], "queued");
    assert!(ok(path, &["status", "--text"]).contains("暫停 排隊中"));
    let repos = list(path);
    assert!(
        repos.contains("暫停 排隊中") && repos.contains("尚未開工"),
        "{repos}"
    );
    assert!(ok(path, &["resume", "--repo", ALPHA]).contains("恢復 排隊中"));
}

#[test]
fn pause_wait_keeps_timeout_active_and_releases_config_lock_while_waiting() {
    let alpha = TestRuntime::new().unwrap();
    let (mut config, mut scenario) = setup(&alpha);
    let release = alpha.root.path().join("release");
    scenario["wait_for_release_file"] = serde_json::json!(release);
    scenario["wait_timeout_ms"] = serde_json::json!(90_000);
    common::cli::configure_fake_discovery(&alpha, &mut config, &scenario).unwrap();
    let (db, a, _) = submit_alpha(&alpha, &config, &scenario);
    let (mut daemon, path) = start(&alpha, &config);
    wait(&mut daemon, || {
        facts::load_jobs(&db, &a)
            .unwrap()
            .iter()
            .any(|j| matches!(j.state, JobState::Launched(_)))
    });
    let timed = cli(
        &path,
        &[
            "pause",
            "--claim",
            a.as_ref(),
            "--reason",
            "稽核",
            "--wait",
            "--timeout",
            "0",
        ],
    );
    assert_eq!(timed.status.code(), Some(5), "{timed:?}");
    let msg = String::from_utf8(timed.stderr).unwrap();
    assert!(msg.contains("請求仍有效") && msg.contains('@'), "{msg}");
    let child = cli_command(
        &path,
        &[
            "pause",
            "--repo",
            ALPHA,
            "--reason",
            "維護",
            "--wait",
            "--timeout",
            "20",
        ],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    wait(&mut daemon, || {
        let active = pauses::active(&db, None).unwrap();
        active.len() == 2 && active.iter().all(|p| p.applied_seq.is_some())
    });
    let step: serde_json::Value =
        serde_json::from_str(&ok(&path, &["next-step", "--claim", a.as_ref()])).unwrap();
    assert_eq!(step["pauses"][0]["state"], "waiting");
    assert_eq!(
        step["pauses"][0]["pending"]["jobs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(ok(&path, &["status", "--text"]).contains("等待目前步驟完成"));
    assert!(list(&path).contains("可派工=否 狀態=等待目前步驟完成"));
    let guard = fs::File::open(path.parent().unwrap()).unwrap();
    wait(&mut daemon, || guard.try_lock().is_ok());
    drop(guard);
    fs::write(&release, []).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("等待完成"),
        "{out:?}"
    );
    assert!(ok(&path, &["resume", "--claim", a.as_ref()]).contains("仍暫停 repo=team/alpha"));
}
