use super::direct_target::DirectTarget;
use std::collections::BTreeMap;

#[test]
fn direct_target_requires_host_environment() {
    let dir = tempfile::tempdir().unwrap();
    assert!(DirectTarget::from_environment(dir.path(), &BTreeMap::new()).is_err());
}

use super::{InstallProgressRecord, InstallTargetPort};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use thala_domain::ids::ClaimId;

pub(super) fn fixture(root: &Path) -> BTreeMap<String, String> {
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
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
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
        deployment_sha256: None,
        db_identity: None,
        smoke_submit_sha256: None,
        post_install: None,
        handoff_marker_sha256: None,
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

#[test]
fn rejects_shell_syntax_before_invoking_ctl() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut env = fixture(root);
    env.insert(
        "THALA_CTL".into(),
        root.join("missing-ctl").display().to_string(),
    );
    let path = root.join("ctl.env");
    let good = fs::read_to_string(&path).unwrap();
    for bad in [
        good.replace("thala-test.service", "thala-$(true).service"),
        good.replace("thala-test.service", "thala-Test.service"),
        good.replace("/runtimes", "/$(true)"),
        good.replace("/run\n", "/run;true\n"),
    ] {
        fs::write(&path, bad).unwrap();
        assert!(DirectTarget::from_environment(root, &env).is_err());
    }
}

pub(super) fn fake_ctl(root: &Path, env: &mut BTreeMap<String, String>) {
    let ctl = root.join("ctl");
    let script = r##"#!/bin/sh
printf '%s|%s|%s\n' "$THALA_HOST_ENV" "${THALA_IMAGE-unset}" "$*" >> "${0%/*}/calls"
dir=${0%/*}
write_init() {
  mkdir -p "$dir/run"
  printf '{"format_version":1,"runtime_instance_id":"same","state":"running","daemon_starts":%s,"window_restarts":0,"last_exit":null,"updated_unix":1}' "$1" > "$dir/run/init-health.json"
}
case "$*" in
  'seed-repo '*) write_init 1 ;;
  reload) if [ ! -e "$dir/keep-old" ]; then write_init 2; fi ;;
  health) if [ -e "$dir/not-ready" ]; then rm "$dir/not-ready"; exit 4; fi ;;
  'volume-key --help') echo 'volume_set=' ;;
  'exec --help') echo 'admin claims submit --smoke --claim-id' ;;
  'volume-key') echo 'volume_set=key1' ;;
  'exec admin claims') echo '[{"id":"smoke","closure":"done"}]' ;;
  'exec status --runtime') cat "${0%/*}/status.json" ;;
  'exec admin retire-inventory') cat "${0%/*}/inventory.json" ;;
  'exec admin post-install-facts --target-branch main') cat "${0%/*}/facts.json" ;;
  restart) n=$(cat "${0%/*}/restart-count" 2>/dev/null || echo 0); echo $((n+1)) > "${0%/*}/restart-count" ;;
esac
"##;
    super::test_exec::write_executable_without_write_fd(&ctl, script);
    env.insert("THALA_CTL".into(), ctl.display().to_string());
    fs::write(
        root.join("journal.json"),
        serde_json::to_vec(&super::host::fresh_run()).unwrap(),
    )
    .unwrap();
}

#[test]
fn m7_installer_waits_for_reloaded_daemon_before_checking_db() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut env = fixture(root);
    fake_ctl(root, &mut env);
    let target = DirectTarget::from_environment(root, &env).unwrap();
    let mut p = progress();
    p.volume_set_key = Some(super::VolumeSetKey("key1".into()));
    p.db_identity = Some("db1".into());
    fs::write(root.join("status.json"), r#"{"db_identity":"db1"}"#).unwrap();
    fs::write(
        root.join("inventory.json"),
        r#"{"intake_closed":true,"open_claims":[],"closed_claims":[]}"#,
    )
    .unwrap();
    // init 已啟動新的 daemon，但 monitor 第一次仍未就緒。
    fs::write(root.join("not-ready"), "").unwrap();
    target.seed_repo().unwrap();
    target.verify_clean_state(&p).unwrap();
    let calls = fs::read_to_string(root.join("calls")).unwrap();
    let commands: Vec<_> = calls
        .lines()
        .map(|line| line.rsplit('|').next().unwrap())
        .collect();
    assert!(commands[0].starts_with("seed-repo --if-same "));
    assert_eq!(&commands[1..5], ["reload", "health", "health", "health"]);
    assert_eq!(commands[5], "volume-key");
}

#[test]
fn m7_installer_does_not_accept_old_daemon_health_and_stops_at_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut env = fixture(root);
    fake_ctl(root, &mut env);
    let target = DirectTarget::from_environment(root, &env).unwrap();
    fs::write(root.join("keep-old"), "").unwrap();
    let err = target
        .seed_repo_with_timeout(std::time::Duration::from_millis(500))
        .unwrap_err();
    assert!(err.to_string().contains("等待 daemon 就緒逾時"), "{err}");
    let calls = fs::read_to_string(root.join("calls")).unwrap();
    assert_eq!(calls.matches("|reload\n").count(), 1);
    assert!(!calls.contains("|health") && !calls.contains("|exec"));
}

#[test]
fn rejects_insecure_config_and_crlf_before_invoking_ctl() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut env = fixture(root);
    fake_ctl(root, &mut env);
    let config = root.join("daemon.json");
    for mode in [0o644, 0o666] {
        fs::set_permissions(&config, fs::Permissions::from_mode(mode)).unwrap();
        assert!(DirectTarget::from_environment(root, &env).is_err());
        assert!(!root.join("calls").exists());
    }
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    let path = root.join("ctl.env");
    let content = fs::read_to_string(&path).unwrap().replace('\n', "\r\n");
    fs::write(path, content).unwrap();
    assert!(DirectTarget::from_environment(root, &env).is_err());
    assert!(!root.join("calls").exists());
}

#[test]
fn direct_target_routes_commands_and_checks_identity() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut env = fixture(root);
    fake_ctl(root, &mut env);
    env.insert("THALA_IMAGE".into(), "test-image".into());
    let target = DirectTarget::from_environment(root, &env).unwrap();
    let mut p = progress();
    assert_eq!(target.install(&p).unwrap().0, "key1");
    let identity_path = root.join("deployment.json");
    let identity = fs::read(&identity_path).unwrap();
    let identity_inode = fs::metadata(&identity_path).unwrap().ino();
    let value: serde_json::Value = serde_json::from_slice(&identity).unwrap();
    assert_eq!(
        fs::metadata(&identity_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        value,
        serde_json::json!({"version":1,"instance":"test","unit":"thala-test.service","config":root.join("daemon.json"),"host_root":root,"run_dir":root.join("run"),"runtimes":root.join("runtimes"),"state_dir":root.join("state"),"state_db":root.join("state.db"),"mode":"same-uid"})
    );
    p.container_started = true;
    p.volume_set_key = Some(super::VolumeSetKey("key1".into()));
    fs::write(root.join("installer-run"), "run\n").unwrap();
    assert_eq!(target.install(&p).unwrap().0, "key1");
    assert_eq!(fs::read(&identity_path).unwrap(), identity);
    assert_eq!(fs::metadata(&identity_path).unwrap().ino(), identity_inode);
    target.seed_repo().unwrap();
    target.initialize_clean_state().unwrap();
    assert!(!target.doctor_clean().unwrap());
    assert!(target.health().unwrap());
    target.submit_smoke(&p).unwrap();
    let smoke = root.join("smoke-submit.json");
    let bytes = fs::read(&smoke).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["authorization"]["same_uid_opt_in"], true);
    assert_eq!(json["repo"], "repo");
    target.submit_smoke(&p).unwrap();
    target
        .submit_smoke_timeout(&p, std::time::Duration::from_secs(2))
        .unwrap();
    assert_eq!(fs::read(&smoke).unwrap(), bytes);
    assert!(target.smoke_done(&p).unwrap());
    assert!(target
        .smoke_done_timeout(&p, std::time::Duration::from_secs(2))
        .unwrap());
    target.enable_intake().unwrap();
    let calls_path = root.join("calls");
    let calls = fs::read_to_string(&calls_path).unwrap();
    assert!(calls.contains("up --fresh --intake-closed --installer-run run"));
    assert!(calls.contains(
        "up --resume-fresh --intake-closed --installer-run run --expect-volume-key key1"
    ));
    assert!(calls.contains(&format!("exec submit --smoke --file {}", smoke.display())));
    for line in calls.lines() {
        assert!(line.starts_with(&format!("{}|test-image|", root.join("ctl.env").display())));
    }
    for forbidden in [
        "exec-root",
        "replace",
        "advance-target",
        " m5",
        "upgrade-image",
        "rollback-image",
        "docker",
        "--claim-id",
    ] {
        // help output mentions the contract, not its arguments.
        assert!(!calls.contains(forbidden), "{forbidden}");
    }
    fs::write(&smoke, b"changed").unwrap();
    assert!(target.submit_smoke(&p).is_err());
    assert_eq!(fs::read_to_string(&calls_path).unwrap(), calls);
    for field in ["state_dir", "mode"] {
        let mut changed = value.clone();
        changed[field] = serde_json::json!("changed");
        fs::write(&identity_path, serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(target
            .install(&p)
            .unwrap_err()
            .to_string()
            .contains("部署身分不符"));
        assert_eq!(fs::read_to_string(&calls_path).unwrap(), calls);
    }
    fs::write(&identity_path, identity).unwrap();
    env.remove("THALA_IMAGE");
    let target = DirectTarget::from_environment(root, &env).unwrap();
    target.health().unwrap();
    assert!(fs::read_to_string(calls_path)
        .unwrap()
        .lines()
        .last()
        .unwrap()
        .contains("|unset|health"));
}

#[test]
fn direct_submit_timeout_stops_child() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut env = fixture(root);
    fake_ctl(root, &mut env);
    let ctl = root.join("slow");
    let script = "#!/bin/sh\necho $$ > \"${0%/*}/pid\"\nexec sleep 30\n";
    super::test_exec::write_executable_without_write_fd(&ctl, script);
    env.insert("THALA_CTL".into(), ctl.display().to_string());
    let target = DirectTarget::from_environment(root, &env).unwrap();
    let start = std::time::Instant::now();
    assert!(target
        .submit_smoke_timeout(&progress(), std::time::Duration::from_millis(100))
        .unwrap_err()
        .to_string()
        .contains("逾時"));
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    assert!(!std::process::Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .status()
        .unwrap()
        .success());
}

#[test]
fn install_identifies_direct_state_before_invoking_ctl() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut env = fixture(root);
    fake_ctl(root, &mut env);
    let target = DirectTarget::from_environment(root, &env).unwrap();
    let mut run = super::host::fresh_run();
    run.recovered_from = Some(run.id.clone());
    fs::write(root.join("journal.json"), serde_json::to_vec(&run).unwrap()).unwrap();
    target.install(&progress()).unwrap();
    let calls = fs::read_to_string(root.join("calls")).unwrap();
    assert!(calls.contains("up --fresh --intake-closed --installer-run run"));
    fs::write(root.join("installer-run"), "run\n").unwrap();
    target.install(&progress()).unwrap();
    assert!(fs::read_to_string(root.join("calls"))
        .unwrap()
        .contains("up --resume-fresh --intake-closed --installer-run run"));
    fs::write(root.join("installer-run"), "other\n").unwrap();
    let calls = fs::read(root.join("calls")).unwrap();
    assert!(target.install(&progress()).is_err());
    assert_eq!(fs::read(root.join("calls")).unwrap(), calls);
    fs::write(root.join("installer-run"), "run\n\n").unwrap();
    assert!(target.install(&progress()).is_err());
    assert_eq!(fs::read(root.join("calls")).unwrap(), calls);
    fs::remove_file(root.join("installer-run")).unwrap();
    fs::write(root.join("state.db"), "").unwrap();
    assert!(target.install(&progress()).is_err());
    assert_eq!(fs::read(root.join("calls")).unwrap(), calls);
    fs::remove_file(root.join("state.db")).unwrap();
    fs::create_dir(root.join("state")).unwrap();
    fs::write(root.join("state/volume-set.json"), "").unwrap();
    assert!(target.install(&progress()).is_err());
    assert_eq!(fs::read(root.join("calls")).unwrap(), calls);
}

#[test]
fn old_progress_without_db_identity_is_readable() {
    let value = serde_json::to_value(progress()).unwrap();
    let parsed: InstallProgressRecord = serde_json::from_value(value).unwrap();
    assert_eq!(parsed.db_identity, None);
}

#[test]
fn verify_direct_clean_state_rejects_mismatches_without_writes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut env = fixture(root);
    fake_ctl(root, &mut env);
    let target = DirectTarget::from_environment(root, &env).unwrap();
    let mut p = progress();
    p.volume_set_key = Some(super::VolumeSetKey("key1".into()));
    p.db_identity = Some("db1".into());
    fs::write(
        root.join("status.json"),
        r#"OK thala 命令完成
{"db_identity":"db1"}"#,
    )
    .unwrap();
    for invalid in [r#"{}"#, r#"{"db_identity":null}"#] {
        fs::write(root.join("status.json"), invalid).unwrap();
        assert!(target.db_identity().is_err());
    }
    fs::write(root.join("status.json"), r#"{"db_identity":"db1"}"#).unwrap();
    let inventory = |text: &str| fs::write(root.join("inventory.json"), text).unwrap();
    inventory(r#"{"intake_closed":true,"open_claims":[],"closed_claims":[{"claim_id":"smoke"}]}"#);
    target.verify_clean_state(&p).unwrap();
    let mut wrong = p.clone();
    wrong.volume_set_key = Some(super::VolumeSetKey("wrong".into()));
    assert!(target.verify_clean_state(&wrong).is_err());
    wrong = p.clone();
    wrong.db_identity = Some("wrong".into());
    assert!(target.verify_clean_state(&wrong).is_err());
    inventory(r#"{"intake_closed":false,"open_claims":[],"closed_claims":[]}"#);
    assert!(target.verify_clean_state(&p).is_err());
    inventory(r#"{"intake_closed":true,"open_claims":["other"],"closed_claims":[]}"#);
    assert!(target.verify_clean_state(&p).is_err());
    let calls = fs::read_to_string(root.join("calls")).unwrap();
    for line in calls.lines() {
        assert!(
            line.ends_with("|health")
                || line.ends_with("|volume-key")
                || line.ends_with("|exec status --runtime")
                || line.ends_with("|exec admin retire-inventory"),
            "{line}"
        );
    }
}

#[test]
fn direct_smoke_rejects_other_claims() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut env = fixture(root);
    fake_ctl(root, &mut env);
    let ctl = root.join("ctl");
    let script = fs::read_to_string(&ctl).unwrap().replace(
        r#"echo '[{"id":"smoke","closure":"done"}]'"#,
        r#"echo '[{"id":"smoke","closure":"done"},{"id":"other","closure":null}]'"#,
    );
    super::test_exec::rewrite_executable_without_write_fd(&ctl, &script);
    let target = DirectTarget::from_environment(root, &env).unwrap();
    assert!(target
        .smoke_done(&progress())
        .unwrap_err()
        .to_string()
        .contains("smoke 以外"));
    assert!(target
        .smoke_done_timeout(&progress(), std::time::Duration::from_secs(2))
        .is_err());
}

// ---- handoff_artifact（只讀取得交接產物身分）----

mod handoff_artifact {
    use super::super::host_marker_tests::{write_runtime_current, BINARY, IMAGE};
    use super::*;

    fn target(root: &Path, env: &BTreeMap<String, String>) -> DirectTarget {
        DirectTarget::from_environment(root, env).unwrap()
    }
    fn fake_docker(root: &Path, env: &mut BTreeMap<String, String>, body: &str) {
        let path = root.join("fake-docker");
        super::super::test_exec::write_executable_without_write_fd(
            &path,
            &format!("#!/bin/sh\necho \"$*\" > \"${{0%/*}}/docker-args\"\n{body}\n"),
        );
        env.insert("THALA_DOCKER".into(), path.display().to_string());
    }

    #[test]
    fn current_runtime_gives_image_and_binary_digest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let env = fixture(root);
        write_runtime_current(&root.join("runtimes"), IMAGE, BINARY);
        let artifact = target(root, &env).handoff_artifact().unwrap();
        assert_eq!(artifact.image_digest, IMAGE);
        assert_eq!(artifact.binary_digest.as_deref(), Some(BINARY));
    }

    #[test]
    fn missing_current_uses_docker_image_inspect_of_thala_image() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut env = fixture(root);
        env.insert("THALA_IMAGE".into(), "synthetic:image".into());
        fake_docker(root, &mut env, &format!("echo sha256:{IMAGE}"));
        let artifact = target(root, &env).handoff_artifact().unwrap();
        assert_eq!(artifact.image_digest, IMAGE);
        assert_eq!(artifact.binary_digest, None);
        assert_eq!(
            fs::read_to_string(root.join("docker-args")).unwrap().trim(),
            "image inspect --format {{.Id}} synthetic:image"
        );
    }

    #[test]
    fn neither_current_nor_image_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let env = fixture(root);
        assert!(target(root, &env).handoff_artifact().is_err());
    }

    #[test]
    fn malformed_ids_and_non_regular_files_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let env = fixture(root);
        let runtimes = root.join("runtimes");
        for bad in [
            "sha256:ABCDEF".to_owned(),
            IMAGE.to_owned(),
            format!("sha256:{}", IMAGE.to_uppercase().replace('1', "A")),
            format!("sha256:{IMAGE}0"),
        ] {
            write_runtime_current(&runtimes, IMAGE, BINARY);
            fs::write(
                runtimes.join("build-1/export.json"),
                serde_json::to_vec(&serde_json::json!({ "Id": bad })).unwrap(),
            )
            .unwrap();
            assert!(target(root, &env).handoff_artifact().is_err(), "{bad}");
        }
        // export.json 必須是一般檔：symlink 被拒。
        write_runtime_current(&runtimes, IMAGE, BINARY);
        let export = runtimes.join("build-1/export.json");
        let real = runtimes.join("real.json");
        fs::rename(&export, &real).unwrap();
        std::os::unix::fs::symlink(&real, &export).unwrap();
        assert!(target(root, &env).handoff_artifact().is_err());
        // binary_sha256 格式錯誤。
        write_runtime_current(&runtimes, IMAGE, "short");
        assert!(target(root, &env).handoff_artifact().is_err());
        // docker 回傳格式錯誤。
        fs::remove_file(runtimes.join("current")).unwrap();
        let mut env = env;
        env.insert("THALA_IMAGE".into(), "synthetic:image".into());
        fake_docker(root, &mut env, "echo not-an-id");
        assert!(target(root, &env).handoff_artifact().is_err());
    }
}
