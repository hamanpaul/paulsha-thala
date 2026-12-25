#![cfg(unix)]
#[path = "support/direct_ctl.rs"]
#[allow(dead_code)]
mod direct_ctl;
use direct_ctl::{executable, Fixture};
use std::fs;
use std::process::Output;

fn fixture() -> Fixture {
    let f = Fixture::new();
    let p = f.tmp.path();
    fs::create_dir_all(p.join("cgroup/unit")).unwrap();
    fs::write(p.join("cgroup/unit/cgroup.procs"), "").unwrap();
    fs::write(p.join("daemon.json"), format!(r#"{{"paths":{{"program_root":"{0}/program","state_dir":"{0}","state_db":"{0}/state.db","runtime_root":"{0}","release_root":"{0}"}},"repo_dir":"{0}","docker_api_reachable_ack":true}}"#, p.display())).unwrap();
    executable(
        &p.join("fakebin/systemctl"),
        &format!("#!/bin/sh\necho \"$*\" >> '{0}/systemctl'\ncase \"$2\" in kill) test ! -e '{0}/slow-kill' || sleep 2; test ! -e '{0}/kill-fail';; show) test ! -e '{0}/slow-show' || sleep 2; case \"$4\" in ActiveState) echo inactive;; *) echo /unit;; esac;; is-active) echo inactive; exit 3;; stop) test ! -e '{0}/slow-stop' || sleep 2; test ! -e '{0}/stop-fail';; esac\n", p.display()),
    );
    executable(&p.join("program/bin/thala"), &format!("#!/bin/sh\necho \"$*\" >> '{0}/calls'\ncase \"$*\" in 'drain --reason down') echo opened=true; test ! -e '{0}/drain-fail';; 'drain status --json') if test -e '{0}/busy'; then echo '{{\"active_jobs\":1}}'; elif test -e '{0}/release'; then echo '{{\"gates\":[{{\"reason\":\"release_switch\",\"closed_seq\":null}}]}}'; else echo '{{}}'; fi;; esac\n", p.display()));
    f
}
// 停止期限以整數秒計算，1 秒可能跨秒後立即到期；預期成功的情境使用寬鬆期限。
fn run(f: &Fixture, args: &[&str]) -> Output {
    run_with_stop_timeout(f, args, "30")
}
fn run_with_stop_timeout(f: &Fixture, args: &[&str], stop_timeout_secs: &str) -> Output {
    f.command(args).env("THALA_TEST_CGROUP_ROOT", f.tmp.path().join("cgroup")).env("THALA_STOP_TIMEOUT_SECS", stop_timeout_secs).env("THALA_PREFLIGHT_PROBE", "euid=1000\nlinger=yes\ncontrollers=memory,pids\nrun_fs=tmpfs\nrun_owner=yes\nrun_mode=0700\ntools=ok\nstate_fs=ext4\ndocker_api=unreachable").env("THALA_TEST_FREE_BYTES", "999999999999").output().unwrap()
}
fn system(f: &Fixture) -> String {
    fs::read_to_string(f.tmp.path().join("systemctl")).unwrap_or_default()
}
fn output(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}
#[test]
fn normal_and_refusals() {
    let f = fixture();
    let o = run(&f, &["down"]);
    assert!(o.status.success(), "{}", output(&o));
    assert!(system(&f).contains("--user stop"));
    assert!(!f.tmp.path().join("docker").exists());
    for name in ["busy", "release", "drain-fail"] {
        let f = fixture();
        fs::write(f.tmp.path().join(name), "").unwrap();
        let o = run(&f, &["down"]);
        assert_eq!(o.status.code(), Some(3), "{}", output(&o));
        assert!(!system(&f).contains("--user stop"));
        if name != "drain-fail" {
            assert!(f.calls().contains("drain --reopen --reason down"));
        }
    }
}
#[test]
fn timeout_and_stop_failure_reopen() {
    for name in ["busy-cgroup", "stop-fail"] {
        let f = fixture();
        if name == "busy-cgroup" {
            fs::write(f.tmp.path().join("cgroup/unit/cgroup.procs"), "123\n").unwrap();
        } else {
            fs::write(f.tmp.path().join(name), "").unwrap();
        }
        let o = run_with_stop_timeout(&f, &["restart"], "1");
        assert_eq!(o.status.code(), Some(5), "{}", output(&o));
        assert!(f.calls().contains("drain --reopen --reason down"));
        assert!(!system(&f).contains("--user start"));
    }
}
#[test]
fn crash_kills_before_stop_and_restart_starts() {
    let f = fixture();
    fs::write(f.tmp.path().join("drain-fail"), "").unwrap();
    let o = run(&f, &["down", "--crash"]);
    assert!(o.status.success(), "{}", output(&o));
    assert!(output(&o).contains("C8-C"));
    let s = system(&f);
    assert!(s.find("--user kill -s KILL").unwrap() < s.find("--user stop").unwrap());
    let f = fixture();
    fs::write(
        f.tmp.path().join("volume-set.json"),
        r#"{"key":"actual","state":"ready"}"#,
    )
    .unwrap();
    fs::write(f.tmp.path().join("installer-run"), "run1\n").unwrap();
    let o = run(&f, &["restart"]);
    assert!(o.status.success(), "{}", output(&o));
    assert!(system(&f).contains("--user start"));
    assert!(f.calls().contains("health"));
}

#[test]
fn crash_continues_after_kill_failure() {
    let f = fixture();
    fs::write(f.tmp.path().join("kill-fail"), "").unwrap();
    let o = run(&f, &["down", "--crash"]);
    assert!(o.status.success(), "{}", output(&o));
    assert!(system(&f).contains("--user stop"));
    assert!(output(&o).contains("kill"));
}

#[test]
fn stop_deadline_includes_stop_and_queries() {
    for marker in ["slow-stop", "slow-show"] {
        let f = fixture();
        fs::write(f.tmp.path().join(marker), "").unwrap();
        let o = run_with_stop_timeout(&f, &["down"], "1");
        assert_eq!(o.status.code(), Some(5), "{marker}: {}", output(&o));
        assert!(f.calls().contains("drain --reopen --reason down"));
    }
}

#[test]
fn crash_slow_kill_obeys_stop_deadline_and_reopens() {
    let f = fixture();
    fs::write(f.tmp.path().join("slow-kill"), "").unwrap();
    let o = run_with_stop_timeout(&f, &["down", "--crash"], "1");
    assert_eq!(o.status.code(), Some(5), "{}", output(&o));
    assert!(output(&o).contains("C8-C"));
    assert!(f.calls().contains("drain --reopen --reason down"));
    assert!(!system(&f).contains("--user stop"));
}
