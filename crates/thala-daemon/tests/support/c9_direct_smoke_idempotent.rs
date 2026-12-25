#[cfg(test)]
#[test]
fn c9_direct_smoke_store_ctl_helper() {
    let Ok(root) = std::env::var("THALA_C9_HELPER_ROOT") else {
        return;
    };
    let root = PathBuf::from(root);
    let connection = thala_store::connection::open_path(&root.join("state.db")).unwrap();
    match std::env::var("THALA_C9_HELPER_ACTION").unwrap().as_str() {
        "submit" => {
            let record: thala_domain::projection::SubmitRecord =
                serde_json::from_slice(&fs::read(root.join("smoke-submit.json")).unwrap()).unwrap();
            let workflow: thala_domain::workflow::Workflow = serde_json::from_str(include_str!(
                "../../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
            ))
            .unwrap();
            thala_store::write::submit_smoke_claim(&connection, &record, &workflow).unwrap();
            if root.join("complete-after-submit").exists() {
                let count: i64 = connection
                    .query_row("SELECT count(*) FROM claims", [], |r| r.get(0))
                    .unwrap();
                assert_eq!(count, 1);
                connection
                    .execute(
                        "UPDATE claims SET closure_kind='done', closure_json='{}', closure_seq=1",
                        [],
                    )
                    .unwrap();
            }
        }
        "claims" => {
            let mut statement = connection
                .prepare("SELECT claim_id, closure_kind FROM claims ORDER BY claim_id")
                .unwrap();
            let rows = statement.query_map([], |row| Ok(serde_json::json!({"id": row.get::<_, String>(0)?, "closure": row.get::<_, Option<String>>(1)?}))).unwrap();
            let claims: Vec<_> = rows.map(Result::unwrap).collect();
            fs::write(
                root.join("claims.json"),
                serde_json::to_vec(&claims).unwrap(),
            )
            .unwrap();
        }
        _ => panic!("未知命令"),
    }
}

#[cfg(test)]
#[test]
fn c9_direct_smoke_idempotent() {
    let (dir, legacy, target, legacy_root) = setup();
    let state = dir.path().join("installer");
    fs::create_dir_all(&state).unwrap();
    let mut env = super::direct_target_tests::fixture(&state);
    let ctl = state.join("ctl");
    let binary = std::env::current_exe().unwrap();
    let script = format!(
        r##"#!/bin/sh
root="${{0%/*}}"
printf '%s\n' "$*" >> "$root/calls"
case "$*" in
  'exec submit --smoke --file '*) action=submit ;;
  'exec admin claims') action=claims ;;
  *) exit 1 ;;
esac
THALA_C9_HELPER_ROOT="$root" THALA_C9_HELPER_ACTION="$action" '{}' --exact installer::tests::c9_direct_smoke_store_ctl_helper > /dev/null || exit 1
if [ "$action" = claims ]; then cat "$root/claims.json"; fi
"##,
        binary.display()
    );
    fs::write(&ctl, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&ctl, fs::Permissions::from_mode(0o700)).unwrap();
    env.insert("THALA_CTL".into(), ctl.display().to_string());
    let direct = super::direct_target::DirectTarget::from_environment(&state, &env).unwrap();
    let connection = thala_store::connection::open_path(&state.join("state.db")).unwrap();
    thala_store::write::set_dispatch_gate(
        &connection,
        thala_domain::release::DispatchGateReason::IntakeClosed,
        "installer",
        "test",
        true,
    )
    .unwrap();
    let mut e = engine(&state, &legacy, &target);
    let mut run = fresh_run();
    while run.step != InstallerStepKind::ProductionSmoke {
        run = e.step(run).unwrap();
    }
    run.install_progress.as_mut().unwrap().deployment_sha256 =
        Some(direct.deployment_identity().unwrap());
    e.target = &direct;
    e.save(&mut run).unwrap();
    e.kill_point = Some("15_after_submit_before_journal".into());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| e.step(run))).is_err());
    e.kill_point = None;
    let count = || {
        connection
            .query_row("SELECT count(*) FROM claims", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(count(), 1);
    let run: InstallerRunRecord = read_json(&state.join("journal.json")).unwrap();
    assert!(!run.install_progress.as_ref().unwrap().smoke_submitted);
    let original = fs::read(state.join("smoke-submit.json")).unwrap();
    let calls_before = fs::read_to_string(state.join("calls")).unwrap();
    fs::write(state.join("smoke-submit.json"), b"modified").unwrap();
    assert!(e.step(run.clone()).unwrap().stopped.is_some());
    assert_eq!(count(), 1);
    assert_eq!(
        calls_before,
        fs::read_to_string(state.join("calls")).unwrap()
    );
    fs::write(state.join("smoke-submit.json"), &original).unwrap();
    let deployment = fs::read(state.join("deployment.json")).unwrap();
    fs::write(state.join("deployment.json"), b"modified").unwrap();
    let mut recovery = run.clone();
    e.save(&mut recovery).unwrap();
    env.insert("THALA_DEPLOYMENT".into(), "direct".into());
    let error = super::host::dispatch(
        Command::Resume {
            recover: true,
            legacy_root: Some(legacy_root),
            config: None,
        },
        &state,
        &env,
        dir.path(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("部署身分"));
    assert_eq!(count(), 1);
    assert_eq!(
        calls_before,
        fs::read_to_string(state.join("calls")).unwrap()
    );
    fs::write(state.join("deployment.json"), deployment).unwrap();
    fs::write(state.join("complete-after-submit"), b"done").unwrap();
    let mut retry = run.clone();
    let result = e.step(run).unwrap();
    assert!(result.install_progress.unwrap().smoke_done);
    assert_eq!(count(), 1);
    assert_eq!(original, fs::read(state.join("smoke-submit.json")).unwrap());
    connection.execute("INSERT INTO claims (claim_id, root_claim_id, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq) SELECT 'other', 'other', repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq FROM claims LIMIT 1", []).unwrap();
    assert_eq!(count(), 2);
    let progress = retry.install_progress.as_mut().unwrap();
    progress.smoke_submitted = true;
    assert!(direct
        .smoke_done(progress)
        .unwrap_err()
        .to_string()
        .contains("smoke 以外"));
    assert!(e.step(retry).unwrap().stopped.is_some());
    assert!(!fs::read_to_string(state.join("calls"))
        .unwrap()
        .contains("exec intake open"));
    let gates: i64 = connection.query_row("SELECT count(*) FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL", [], |r| r.get(0)).unwrap();
    assert_eq!(gates, 1);
    assert_eq!(
        fs::read_to_string(state.join("calls"))
            .unwrap()
            .lines()
            .filter(|s| s.starts_with("exec submit "))
            .count(),
        2
    );
}
