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
    assert_eq!(version(&db), 8);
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
