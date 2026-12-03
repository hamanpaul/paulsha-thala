//! R102-F20（彩排 cohort #8）：unit gate 與 review 都 Pass 後，claim 輪到 merge queue 隊首要組 ship
//! candidate，`GitCli::commit_of_candidate` 因 git 子程序失敗被吞成 `None`，推導得到
//! `Blocked(NoLegalPath)`（diagnostics「current candidate commit is unavailable」）並對主 agent 提問；
//! 約 2.5 分鐘後下一輪查詢成功才自行往前走（FormShipCandidate、integration／hygiene gate 照派）。
//!
//! 本檔是 `core_loop.rs` 檔尾 `m5_r102_f20_tests` 子模組的本體（`#[path]` 掛入），直接驅動私有的
//! `process_claim`／`derive_core_step_for_tick`，真 Git repo、真 SQLite store；git 以 wrapper 指令碼
//! 讓 candidate 歷史掃描的 `rev-list`（V8-LAUNCH 起為 `rev-list --ignore-missing --stdin`，語意等同 `--all`
//! 但略過缺物件的 ref／worktree HEAD）在旗標檔存在時失敗（模擬瞬斷），旗標移除即恢復。

use super::*;
use thala_domain::ids::ClaimId;
// 以下只被 Unix 的測試使用（wrapper 指令碼與 `process_claim` 驅動）；Windows 的 clippy 不得有 unused import。
#[cfg(unix)]
use super::m5_exit_p9_tests::{p9_ship_fixture, RUNTIME};
#[cfg(unix)]
use super::tests::m4_fixture_config;
#[cfg(unix)]
use thala_domain::next_step::{Diagnostic, WaitingCondition};

/// 回傳旗標檔路徑；旗標存在時 candidate 歷史掃描的 `git rev-list --ignore-missing --stdin` 以 128 離開
/// （stderr 帶可辨識的字串）。
#[cfg(unix)]
fn flaky_rev_list_git(fixture: &mut thala_git::fixture::RepoFixture) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let output = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let git = String::from_utf8(output.stdout).unwrap();
    let flag = fixture.dir.path().join("rev-list-fails");
    let wrapper = fixture.dir.path().join("flaky-git");
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  *rev-list*--ignore-missing*--stdin*)\n    if [ -e {flag} ]; then echo 'fatal: simulated transient failure' >&2; exit 128; fi\n    ;;\nesac\nexec {git} \"$@\"\n",
            flag = quote(flag.to_str().unwrap()),
            git = quote(git.trim()),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    fixture.cli.git_bin = wrapper;
    flag
}

#[cfg(unix)]
#[test]
fn m5_r102_f20_failed_candidate_lookup_waits_then_forms_ship_candidate() {
    let (mut fixture, connection, facts, form) = p9_ship_fixture();
    let claim = facts.claim.id.clone();
    let flag = flaky_rev_list_git(&mut fixture);
    let config = m4_fixture_config(&fixture, &facts);
    let now = 1_800_000_000;
    let derive = |connection: &Connection, fixture: &mut thala_git::fixture::RepoFixture| {
        let tick_facts =
            load_claim_facts_for_tick(connection, &claim, RUNTIME, now, &config).unwrap();
        match derive_core_step_for_tick(connection, &tick_facts, &mut fixture.cli, &config, now)
            .unwrap()
        {
            Derivation::Continue(step) => step,
            Derivation::Close(closure) => panic!("the claim stays open: {closure:?}"),
        }
    };

    // 健康時：隊首、current source 已過 unit／review → 組 ship candidate。
    let healthy = derive(&connection, &mut fixture);
    assert!(
        healthy.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::FormShipCandidate { source_commit, .. })
                if matches!(&form, GitOperationIntent::FormShipCandidate { source_commit: expected, .. } if expected == source_commit)
        )),
        "{healthy:#?}"
    );

    // 瞬斷：git 查詢失敗 → 等下一個 tick，不是 NoLegalPath，也不對主 agent 提問。
    std::fs::write(&flag, b"x").unwrap();
    let failing = derive(&connection, &mut fixture);
    assert!(
        !failing.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked { .. } | NextAction::AskMainAgent(_)
        )),
        "a failed git query must not block or ask: {failing:#?}"
    );
    assert!(
        failing.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(WaitingCondition::MergeQueueTurn { .. })
        )),
        "{failing:#?}"
    );
    assert!(
        failing.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            Diagnostic::ResourcePolicy(text) if text.contains("git history query failed")
                && text.contains("simulated transient failure")
        )),
        "{:#?}",
        failing.diagnostics
    );
    assert!(
        failing.trace.queue_event.is_none(),
        "the queue position is kept"
    );

    // 整個 tick：寫入的 view 沒有問題、沒有阻塞文字；沒有寫出 git 操作。
    process_claim(
        &connection,
        &config,
        RUNTIME,
        thala_domain::job::JobIsolation::UidSeparated,
        &mut fixture.cli,
        &claim,
        now,
    )
    .unwrap();
    let view = thala_store::facts::load_derived_view(&connection, &claim)
        .unwrap()
        .expect("process_claim persists the derived view");
    assert!(view.questions.is_empty(), "{:?}", view.questions);
    let rendered = view.rendered.actions.join(" | ");
    assert!(!rendered.contains("目前找不到合法的下一步"), "{rendered}");
    assert!(!rendered.contains("請主 agent"), "{rendered}");
    assert!(thala_store::facts::load_claim_facts(&connection, &claim)
        .unwrap()
        .git_operations
        .iter()
        .all(|operation| operation.kind != GitOperationKind::FormShipCandidate));

    // 恢復：下一個 tick 就地往前走（同一份資料，不需任何介入）。
    std::fs::remove_file(&flag).unwrap();
    let recovered = derive(&connection, &mut fixture);
    assert!(
        recovered.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::FormShipCandidate { .. })
        )),
        "{recovered:#?}"
    );
}

#[test]
fn m5_r102_f20_lookup_failure_line_names_operation_claim_candidate_and_git_error() {
    let line = commit_lookup_failure_line(
        &ClaimId::from("claim-x"),
        "cand-y",
        "git 子程序失敗：git rev-list --all (exit status 128): fatal: simulated",
        0,
    );
    for expected in [
        "commit_of_candidate",
        "claim=claim-x",
        "candidate=cand-y",
        "rev-list --all",
        "exit status 128",
        "fatal: simulated",
    ] {
        assert!(line.contains(expected), "{expected}: {line}");
    }
    let long = commit_lookup_failure_line(&ClaimId::from("c"), "d", &"e".repeat(5000), 0);
    assert!(long.chars().count() < 600, "bounded");
}

#[test]
fn m5_r102_f20_lookup_failure_line_is_a_single_line() {
    let line = commit_lookup_failure_line(
        &ClaimId::from("claim-x"),
        "cand-y",
        "fatal: first\nsecond\r\n\tthird\n",
        0,
    );
    assert!(!line.contains('\n') && !line.contains('\r'), "{line:?}");
    assert!(line.contains("fatal: first second third"), "{line}");
}

#[test]
fn m5_r102_f20_lookup_failure_log_logs_first_summarizes_and_reports_recovery() {
    let claim = ClaimId::from("claim-x");
    let mut log = LookupFailureLog::new();
    let t0 = Instant::now();
    let first = log.failure(&claim, "cand-1", "fatal: boom", t0).unwrap();
    assert!(!first.contains("另有"), "{first}");
    // 持續的相同失敗（含同 tick 再推導）在間隔內不再輸出。
    for seconds in [0, 1, 20, 59] {
        assert_eq!(
            log.failure(
                &claim,
                "cand-1",
                "fatal: boom",
                t0 + Duration::from_secs(seconds)
            ),
            None,
            "{seconds}s"
        );
    }
    // 另一個 candidate 與另一個錯誤各自立即記錄。
    assert!(log.failure(&claim, "cand-2", "fatal: boom", t0).is_some());
    assert!(log
        .failure(
            &claim,
            "cand-1",
            "fatal: different",
            t0 + Duration::from_secs(5)
        )
        .is_some());
    // 同一個錯誤超過間隔後輸出摘要，帶被省略的次數。
    let summary = log
        .failure(
            &claim,
            "cand-2",
            "fatal: boom",
            t0 + LOOKUP_FAILURE_SUMMARY_INTERVAL,
        )
        .unwrap();
    assert!(
        summary.contains("另有 0 次") || !summary.contains("另有"),
        "{summary}"
    );
    let again = log.failure(
        &claim,
        "cand-2",
        "fatal: boom",
        t0 + LOOKUP_FAILURE_SUMMARY_INTERVAL,
    );
    assert_eq!(again, None);
    let summary = log
        .failure(
            &claim,
            "cand-2",
            "fatal: boom",
            t0 + LOOKUP_FAILURE_SUMMARY_INTERVAL * 2,
        )
        .unwrap();
    assert!(summary.contains("另有 1 次相同失敗"), "{summary}");
    // 恢復立即記錄一次，之後的失敗重新從「首次」開始。
    let recovered = log.recovered(&claim, "cand-2").unwrap();
    assert!(
        recovered.contains("已恢復") && recovered.contains("cand-2"),
        "{recovered}"
    );
    assert_eq!(log.recovered(&claim, "cand-2"), None);
    assert!(log
        .failure(
            &claim,
            "cand-2",
            "fatal: boom",
            t0 + LOOKUP_FAILURE_SUMMARY_INTERVAL * 2
        )
        .is_some());
}

#[test]
fn m5_r102_f20_lookup_failure_log_evicts_least_recently_updated_and_relogs() {
    let claim = ClaimId::from("claim-capacity");
    let mut log = LookupFailureLog::new();
    let t0 = Instant::now();
    for n in 0..256 {
        assert!(log
            .failure(&claim, &format!("cand-{n:03}"), "fatal: boom", t0)
            .is_some());
    }
    // A suppressed repeat still refreshes recency, independently of last_logged.
    let t1 = t0 + Duration::from_secs(1);
    assert!(log.failure(&claim, "cand-000", "fatal: boom", t1).is_none());
    assert!(log.failure(&claim, "overflow", "fatal: boom", t1).is_some());
    assert_eq!(log.entries.len(), 256);
    assert!(log
        .entries
        .contains_key(&(claim.to_string(), "cand-000".into())));
    assert!(!log
        .entries
        .contains_key(&(claim.to_string(), "cand-001".into())));
    let line = log.failure(&claim, "cand-001", "fatal: boom", t1).unwrap();
    assert!(
        !line.contains("另有"),
        "evicted key must log immediately: {line}"
    );
    assert_eq!(log.entries.len(), 256);
}

#[test]
fn m5_r102_f20_lookup_failure_log_bounds_retained_error() {
    let claim = ClaimId::from("claim-long-error");
    let mut log = LookupFailureLog::new();
    let error = format!("fatal: {}\n tail", "錯".repeat(5000));
    let line = log.failure(&claim, "cand", &error, Instant::now()).unwrap();
    let retained = &log.entries[&(claim.to_string(), "cand".into())].error;
    assert_eq!(retained.chars().count(), 400);
    assert!(!retained.contains('\n'));
    assert!(line.contains(retained));
    let now = Instant::now();
    assert!(log.failure(&claim, "cand", &error, now).is_none());
    // A changed tail still counts as a changed error even beyond the retained prefix.
    assert!(log
        .failure(&claim, "cand", &format!("{error} changed"), now)
        .is_some());
}

#[cfg(unix)]
#[test]
fn m5_r102_f20_lookup_failure_scrubs_inherited_environment_before_retaining() {
    let (mut fixture, connection, facts, _) = p9_ship_fixture();
    let flag = flaky_rev_list_git(&mut fixture);
    let wrapper = std::fs::read_to_string(&fixture.cli.git_bin)
        .unwrap()
        .replace("simulated transient failure", "synthetic-credential-value");
    std::fs::write(&fixture.cli.git_bin, wrapper).unwrap();
    std::fs::write(flag, b"x").unwrap();
    let mut config = m4_fixture_config(&fixture, &facts);
    config
        .inherited_env
        .insert("GH_TOKEN".into(), "synthetic-credential-value".into());
    let mut history = ConflictPreviewHistory::new(&facts, &fixture.cli, Some(&connection));
    // Keep this test's process-global diagnostic key separate from other p9 fixtures.
    history.claim = ClaimId::from("r102g-scrub-environment");
    history.scrub_environment = Some(&config.inherited_env);
    assert!(
        thala_domain::ports::GitHistoryPort::commit_of_candidate_checked(
            &history,
            &facts.candidates[0].identity,
        )
        .is_err()
    );
    let log = LOOKUP_FAILURES.lock().unwrap();
    let errors: Vec<_> = log
        .entries
        .iter()
        .filter(|((claim, _), _)| claim == history.claim.as_ref())
        .map(|(_, entry)| &entry.error)
        .collect();
    assert!(!errors.is_empty());
    for error in errors {
        assert!(!error.contains("synthetic-credential-value"), "{error}");
        assert!(error.contains("[REDACTED]"), "{error}");
    }
}
