use super::direct_target::DirectTarget;
use std::collections::BTreeMap;

#[test]
fn direct_target_requires_host_environment() {
    let dir = tempfile::tempdir().unwrap();
    assert!(DirectTarget::from_environment(dir.path(), &BTreeMap::new()).is_err());
}

use super::{InstallProgressRecord, InstallTargetPort};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use thala_domain::ids::ClaimId;

fn fixture(root: &Path) -> BTreeMap<String, String> {
    let config = root.join("daemon.json");
    fs::write(
        &config,
        serde_json::to_vec(&serde_json::json!({
            "same_uid_execution_enabled": true, "repo_id": "repo",
            "paths": {"state_dir": root.join("state"), "state_db": root.join("state.db")}
        }))
        .unwrap(),
    )
    .unwrap();
    let env = root.join("ctl.env");
    fs::write(&env, format!("THALA_DEPLOYMENT=direct\nTHALA_HOST_ROOT={}\nTHALA_DIRECT_CONFIG={}\nTHALA_DIRECT_UNIT=thala-test.service\nTHALA_DIRECT_RUN_DIR={}\nTHALA_DIRECT_RUNTIMES={}\n", root.display(), config.display(), root.join("run").display(), root.join("runtimes").display())).unwrap();
    fs::set_permissions(&env, fs::Permissions::from_mode(0o600)).unwrap();
    BTreeMap::from([("THALA_HOST_ENV".into(), env.display().to_string())])
}
fn progress() -> InstallProgressRecord {
    InstallProgressRecord {
        installer_run_label: "run".into(),
        container_started: false,
        volume_set_key: None,
        repo_seeded: false,
        healthy: false,
        smoke_claim: Some(ClaimId::from("smoke")),
        smoke_submitted: false,
        smoke_done: false,
    }
}
#[test]
fn rejects_invalid_direct_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let env = fixture(root);
    let path = root.join("ctl.env");
    let good = fs::read_to_string(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(DirectTarget::from_environment(root, &env).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    for value in [
        good.lines().skip(1).collect::<Vec<_>>().join("\n"),
        format!("{good}OTHER=x\n"),
        good.replace("THALA_DEPLOYMENT=direct", "THALA_DEPLOYMENT=container"),
        good.replace(
            &format!("THALA_HOST_ROOT={}", root.display()),
            "THALA_HOST_ROOT=relative",
        ),
    ] {
        fs::write(&path, value).unwrap();
        assert!(DirectTarget::from_environment(root, &env).is_err());
    }
    fs::write(&path, good).unwrap();
    let config = root.join("daemon.json");
    let data = fs::read_to_string(&config)
        .unwrap()
        .replace("true", "false");
    fs::write(config, data).unwrap();
    assert!(DirectTarget::from_environment(root, &env)
        .err()
        .unwrap()
        .to_string()
        .contains("M7"));
}
#[test]
fn deployment_identity_and_smoke_are_stable_and_detect_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut env = fixture(root);
    env.insert("THALA_CTL".into(), "/bin/true".into());
    let target = DirectTarget::from_environment(root, &env).unwrap();
    let digest = target.deployment_identity().unwrap();
    let path = root.join("deployment.json");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let bytes = fs::read(&path).unwrap();
    let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(record["instance"], "test");
    assert_eq!(record["mode"], "same-uid");
    assert_eq!(target.deployment_identity().unwrap(), digest);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    target.submit_smoke(&progress()).unwrap();
    let smoke = root.join("smoke-submit.json");
    let contents = fs::read(&smoke).unwrap();
    target.submit_smoke(&progress()).unwrap();
    assert_eq!(fs::read(&smoke).unwrap(), contents);
    fs::write(&smoke, b"changed").unwrap();
    assert!(target.submit_smoke(&progress()).is_err());
    fs::write(
        &path,
        String::from_utf8(bytes)
            .unwrap()
            .replace("same-uid", "other"),
    )
    .unwrap();
    assert!(target
        .install(&progress())
        .err()
        .unwrap()
        .to_string()
        .contains("部署身分不符"));
}
