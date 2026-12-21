#![cfg(unix)]

#[path = "support/direct_ctl.rs"]
#[allow(dead_code)]
mod direct_ctl;
use direct_ctl::{executable, Fixture};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::process::Output;

fn fixture() -> Fixture {
    let f = Fixture::new();
    let p = f.tmp.path();
    fs::set_permissions(p, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir_all(p.join("runtimes/img-aaaaaaaaaaaaaaaa")).unwrap();
    symlink("img-aaaaaaaaaaaaaaaa", p.join("runtimes/current")).unwrap();
    fs::create_dir(p.join("creds")).unwrap();
    fs::set_permissions(p.join("creds"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(p.join("daemon.json"), format!(r#"{{"paths":{{"program_root":"{0}/program","state_dir":"{0}","credential_source_dir":"{0}/creds","state_db":"{0}/state.db","runtime_root":"{0}","release_root":"{0}"}},"repo_dir":"{0}","docker_api_reachable_ack":true}}"#, p.display())).unwrap();
    executable(&p.join("fakebin/systemctl"), &format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{0}/systemctl'\ncase \"$2\" in cat) test ! -e '{0}/missing';; is-active) test -e '{0}/active';; start) test ! -e '{0}/create-marker' || echo '{{\"key\":\"actual\",\"state\":\"ready\"}}' > '{0}/volume-set.json';; esac\n", p.display()));
    executable(&p.join("program/bin/thala"), &format!("#!/bin/sh\necho \"$*\" >> '{0}/calls'\nif [ \"$1\" = health ]; then\n n=0; test ! -f '{0}/count' || n=$(cat '{0}/count'); n=$((n+1)); echo $n > '{0}/count'\n test ! -e '{0}/always-fail' || exit 1\n test $n -gt 2 || test ! -e '{0}/delayed' || exit 1\n test ! -e '{0}/delayed' || exit 2\n exit 0\nfi\nexit 0\n", p.display()));
    f
}
fn run(f: &Fixture, args: &[&str]) -> Output {
    f.command(args).env("THALA_PREFLIGHT_PROBE", "euid=1000\nlinger=yes\ncontrollers=memory,pids\nrun_fs=tmpfs\nrun_owner=yes\nrun_mode=0700\ntools=ok\nstate_fs=ext4\ndocker_api=unreachable").env("THALA_TEST_FREE_BYTES", "999999999999").env("THALA_HEALTH_TIMEOUT_SECS", "1").output().unwrap()
}
fn marker(f: &Fixture) {
    fs::write(f.tmp.path().join("installer-run"), "one\n").unwrap();
    fs::write(
        f.tmp.path().join("volume-set.json"),
        r#"{"key":"actual","state":"ready"}"#,
    )
    .unwrap();
}
fn starts(f: &Fixture) -> usize {
    fs::read_to_string(f.tmp.path().join("systemctl"))
        .unwrap_or_default()
        .lines()
        .filter(|s| s.contains(" start "))
        .count()
}
fn result(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn fresh_starts_and_records_installer() {
    let f = fixture();
    fs::write(f.tmp.path().join("create-marker"), "").unwrap();
    let o = run(
        &f,
        &[
            "up",
            "--fresh",
            "--intake-closed",
            "--installer-run",
            "run1",
        ],
    );
    assert!(o.status.success(), "{}", result(&o));
    assert_eq!(starts(&f), 1);
    assert_eq!(
        fs::read_to_string(f.tmp.path().join("installer-run"))
            .unwrap()
            .trim(),
        "run1"
    );
    assert_eq!(
        fs::metadata(f.tmp.path().join("installer-run"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(result(&o).contains("OK unit=thala-test.service volume_set=actual state=ready"));
}
#[test]
fn fresh_refuses_existing_deployment_or_missing_unit() {
    for file in ["state.db", "volume-set.json", "active"] {
        let f = fixture();
        fs::write(f.tmp.path().join(file), "").unwrap();
        let o = run(&f, &["up", "--fresh"]);
        assert_eq!(o.status.code(), Some(3), "{}: {}", file, result(&o));
        assert!(result(&o).contains("部署已有狀態或 unit 已啟動"));
        assert_eq!(starts(&f), 0);
    }
}
#[test]
fn resume_checks_installer_and_existing_key_before_start() {
    let f = fixture();
    fs::write(f.tmp.path().join("installer-run"), "one\n").unwrap();
    let o = run(&f, &["up", "--resume-fresh", "--installer-run", "two"]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(starts(&f), 0);
    marker(&f);
    let o = run(
        &f,
        &[
            "up",
            "--resume-fresh",
            "--installer-run",
            "one",
            "--expect-volume-key",
            "wrong",
        ],
    );
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(starts(&f), 0);
    let o = run(&f, &["up", "--resume-fresh", "--installer-run", "one"]);
    assert!(o.status.success(), "{}", result(&o));
    assert_eq!(starts(&f), 1);
    let o = run(&f, &["up", "--resume-fresh"]);
    assert!(o.status.success(), "{}", result(&o));
}
#[test]
fn active_resume_waits_and_post_start_key_is_checked() {
    let f = fixture();
    marker(&f);
    fs::write(f.tmp.path().join("active"), "").unwrap();
    let o = run(&f, &["up", "--resume-fresh"]);
    assert!(o.status.success(), "{}", result(&o));
    assert_eq!(starts(&f), 0);
    assert!(f.calls().contains("health"));
    let f = fixture();
    fs::write(f.tmp.path().join("create-marker"), "").unwrap();
    let o = run(
        &f,
        &["up", "--resume-fresh", "--expect-volume-key", "wrong"],
    );
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(starts(&f), 1);
}
#[test]
fn health_polling_accepts_degraded_and_times_out() {
    let f = fixture();
    marker(&f);
    fs::write(f.tmp.path().join("delayed"), "").unwrap();
    let o = f.command(&["up", "--resume-fresh"]).env("THALA_PREFLIGHT_PROBE", "euid=1000\nlinger=yes\ncontrollers=memory,pids\nrun_fs=tmpfs\nrun_owner=yes\nrun_mode=0700\ntools=ok\nstate_fs=ext4\ndocker_api=unreachable").env("THALA_TEST_FREE_BYTES", "999999999999").env("THALA_HEALTH_TIMEOUT_SECS", "5").output().unwrap();
    assert!(o.status.success(), "{}", result(&o));
    assert_eq!(
        fs::read_to_string(f.tmp.path().join("count"))
            .unwrap()
            .trim(),
        "3"
    );
    let f = fixture();
    marker(&f);
    fs::write(f.tmp.path().join("always-fail"), "").unwrap();
    let o = run(&f, &["up", "--resume-fresh"]);
    assert_eq!(o.status.code(), Some(5), "{}", result(&o));
}

#[test]
fn resume_refuses_unidentified_existing_state() {
    for file in ["state.db", "volume-set.json"] {
        let f = fixture();
        fs::write(f.tmp.path().join(file), "").unwrap();
        let o = run(&f, &["up", "--resume-fresh"]);
        assert_eq!(o.status.code(), Some(3), "{file}: {}", result(&o));
        assert_eq!(starts(&f), 0);
    }
    let f = fixture();
    let o = run(&f, &["up", "--resume-fresh", "--installer-run", "one"]);
    assert_eq!(o.status.code(), Some(3), "{}", result(&o));
    assert_eq!(starts(&f), 0);
}
