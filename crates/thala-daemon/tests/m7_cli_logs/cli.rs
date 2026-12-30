use super::{cc1d_claim_id_tests::empty_state_config, *};

fn invoke(path: &Path, args: &[&str]) -> (u8, String, String) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_with_output(
        args.iter().map(OsString::from),
        Some(path.as_os_str().to_owned()),
        BTreeMap::new(),
        &mut out,
        &mut err,
    );
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn config_failure(path: &Path, args: &[&str]) -> String {
    let (code, stdout, stderr) = invoke(path, args);
    assert_eq!(code, 4, "{stderr}");
    assert!(stdout.is_empty());
    let detail = stderr
        .strip_prefix("設定檔無法讀取或內容無效\n診斷：")
        .unwrap_or_else(|| panic!("{stderr}"));
    assert_eq!(detail.lines().count(), 1, "{stderr}");
    assert!(!stderr.contains("private-value"), "{stderr}");
    detail.to_owned()
}

#[test]
fn m7_config_reports_open_error_without_echoing_the_path() {
    let root = tempfile::tempdir().unwrap();
    let detail = config_failure(&root.path().join("private-value"), &["status"]);
    assert!(detail.contains("NotFound"), "{detail}");
}

#[test]
fn m7_config_only_shows_json_location_for_all_commands() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("daemon.json");
    for raw in [
        "{\n   ",
        "{\n \"repo_dir\": [\"private-value\"]}",
        "{\n \"private-value\": 1}",
    ] {
        fs::write(&path, raw).unwrap();
        for args in [
            &["status"][..],
            &["repo", "add", "--repo", "abc", "source"],
            &["submit", "--file", "input.json"],
            &[
                "submit",
                "--file",
                "input.json",
                "--from-template",
                "--dry-run",
            ],
        ] {
            let detail = config_failure(&path, args);
            assert!(
                detail.contains("JSON") && detail.contains("line 2") && detail.contains("column"),
                "{detail}"
            );
        }
    }
}

#[test]
fn m7_config_gives_validation_reason_without_configured_values() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("daemon.json");
    let mut config = empty_state_config(root.path());
    config.repo_dir.clear();
    fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    let detail = config_failure(&path, &["status"]);
    assert!(detail.contains("repo_dir must not be empty"), "{detail}");
    config.repo_dir = "repo".into();
    config
        .toolchain_executables
        .insert("private-value".into(), "relative".into());
    fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    assert!(config_failure(&path, &["status"]).contains("toolchain"));
}

fn state_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("daemon.json");
    let config = empty_state_config(root.path());
    fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    fs::create_dir_all(&config.paths.state_dir).unwrap();
    let db = PathBuf::from(config.paths.state_db);
    (root, path, db)
}

#[test]
fn m7_cli_schema_errors_keep_store_exit_code_and_missing_db_message() {
    let (_root, config, db) = state_fixture();
    let check = |message: &str| {
        for args in [
            &["status"][..],
            &["refresh", "--skills"],
            &["admin", "retire-inventory"],
        ] {
            let (code, stdout, stderr) = invoke(&config, args);
            assert!(stdout.is_empty());
            assert_eq!(code, 4, "{args:?} {stderr}");
            assert_eq!(stderr.trim_end(), message, "{args:?}");
        }
    };
    check("資料庫操作失敗");
    assert!(!db.exists());
    let max = current_schema_range().readable_max;
    for (version, message) in [
        (
            max + 1,
            format!(
                "資料庫 schema 較新（db={}, binary_max={max}），請改用相符版本的 binary",
                max + 1
            ),
        ),
        (1, "資料庫需要 migration，請由 Core 升級".to_owned()),
    ] {
        Connection::open(&db)
            .unwrap()
            .pragma_update(None, "user_version", version)
            .unwrap();
        check(&message);
    }

    // 相容表允許舊版讀取但不允許寫入，open_checked 回傳 SchemaNeedsMigration。
    let conn = Connection::open(&db).unwrap();
    conn.pragma_update(None, "user_version", max + 1).unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_compat(version INTEGER, min_reader INTEGER, min_writer INTEGER);",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO schema_compat VALUES(?1, ?2, ?1)",
        (max + 1, max),
    )
    .unwrap();
    drop(conn);
    assert_eq!(
        invoke(&config, &["refresh", "--skills"]),
        (
            4,
            String::new(),
            "資料庫需要 migration，請由 Core 升級\n".to_owned()
        )
    );
}

#[test]
fn m7_cli_reports_maintenance_during_status() {
    let (_root, config, db) = state_fixture();
    drop(Connection::open(&db).unwrap());
    let _lock = thala_store::connection::try_lock_maintenance_exclusive(&db).unwrap();
    let (code, stdout, stderr) = invoke(&config, &["status"]);
    assert_eq!(code, 4);
    assert!(stdout.is_empty());
    assert_eq!(stderr.trim_end(), "資料庫維護中，請稍後重試");
}
