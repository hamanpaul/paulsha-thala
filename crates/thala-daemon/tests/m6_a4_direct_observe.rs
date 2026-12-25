#![cfg(unix)]
#[path = "support/direct_ctl.rs"]
#[allow(dead_code)]
mod direct_ctl;
use direct_ctl::{executable, Fixture};
use std::fs;

fn setup() -> Fixture {
    let f = Fixture::new();
    let r = f.tmp.path();
    executable(&r.join("program/bin/thala"), &format!("#!/bin/sh\nprintf '%s %s\\n' \"$*\" \"$THALA_RUN_DIR\" >> '{0}/calls'\ncase \"$*\" in health) echo health-detail; exit \"$(cat '{0}/health-code')\";; doctor) echo doctor-detail; exit \"$(cat '{0}/doctor-code')\";; 'admin check-config') exit \"$(cat '{0}/check-code')\";; 'drain status --json') echo '{{\"gates\":[{{\"reason\":\"host_disk_low\",\"closed_seq\":null}}]}}';; esac\n", r.display()));
    for (name, value) in [
        ("health-code", "0"),
        ("doctor-code", "0"),
        ("check-code", "0"),
        ("unit-state", "active"),
        ("journal-code", "0"),
    ] {
        fs::write(r.join(name), value).unwrap();
    }
    executable(
        &r.join("fakebin/systemctl"),
        &format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{0}/systemctl'\ncase \"$2\" in is-active) [ \"$3\" = --quiet ] && exit 0; cat '{0}/unit-state';; show) printf 'ActiveState=active\\nSubState=running\\nNRestarts=0\\nMemoryCurrent=123\\nTasksCurrent=4\\n';; esac\n", r.display()),
    );
    executable(&r.join("fakebin/journalctl"), &format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{0}/journal'\necho journal-detail\nexit \"$(cat '{0}/journal-code')\"\n", r.display()));
    f
}
fn output(f: &Fixture, args: &[&str], code: i32, prefix: &str) -> String {
    let o = f.run(args);
    let s = String::from_utf8_lossy(&o.stdout).to_string();
    assert_eq!(
        o.status.code(),
        Some(code),
        "stdout={s} stderr={}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(s.starts_with(prefix), "{s}");
    s
}
#[test]
fn health_mapping_and_environment() {
    let f = setup();
    let r = f.tmp.path();
    for (state, code, exit, expected) in [
        ("active", "0", 0, "OK thala=0 unit=active"),
        ("active", "2", 3, "REFUSED thala=2 unit=active"),
        ("active", "1", 4, "FAILED thala=1 unit=active"),
        ("inactive", "0", 4, "FAILED thala=0 unit=inactive"),
    ] {
        fs::write(r.join("unit-state"), state).unwrap();
        fs::write(r.join("health-code"), code).unwrap();
        assert!(output(&f, &["health"], exit, expected).contains("health-detail"));
    }
    assert!(f.calls().contains(&format!("health {}/run", r.display())));
    assert!(!r.join("docker").exists());
}
#[test]
fn logs_and_failure() {
    let f = setup();
    let r = f.tmp.path();
    output(&f, &["logs", "--since", "2h"], 0, "OK logs");
    assert_eq!(
        fs::read_to_string(r.join("journal")).unwrap().trim(),
        "--user -u thala-test.service --no-pager --since 2h"
    );
    fs::write(r.join("journal-code"), "1").unwrap();
    output(&f, &["logs"], 4, "FAILED");
    output(&f, &["logs", "--since"], 2, "");
}
#[test]
fn doctor_and_signals() {
    let f = setup();
    let r = f.tmp.path();
    let s = output(&f, &["doctor"], 0, "OK doctor");
    for v in [
        "ActiveState=active",
        "SubState=running",
        "NRestarts=0",
        "MemoryCurrent=123",
        "TasksCurrent=4",
        "avail=",
    ] {
        assert!(s.contains(v), "{s}");
    }
    assert!(!r.join("docker").exists());
    fs::write(r.join("doctor-code"), "3").unwrap();
    output(&f, &["doctor"], 3, "REFUSED");
    fs::write(r.join("check-code"), "3").unwrap();
    output(&f, &["reload"], 3, "REFUSED");
    assert!(!fs::read_to_string(r.join("systemctl"))
        .unwrap()
        .contains("kill"));
    fs::write(r.join("check-code"), "0").unwrap();
    output(&f, &["reload"], 0, "OK reload");
    output(&f, &["init-reset"], 0, "OK init-reset");
    let calls = fs::read_to_string(r.join("systemctl")).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|s| *s == "--user kill -s HUP --kill-whom=main thala-test.service")
            .count(),
        2
    );
}
