#![cfg(unix)]
#[path = "support/direct_ctl.rs"]
#[allow(dead_code)]
mod direct_ctl;

use std::fs;
use std::os::unix::fs::symlink;
use std::process::Command;

const OLD: &str = "img-aaaaaaaaaaaaaaaa";
const NEW: &str = "img-bbbbbbbbbbbbbbbb";

fn run(case: &str) -> (direct_ctl::Fixture, std::process::Output) {
    let f = direct_ctl::Fixture::new();
    let root = f.tmp.path();
    let runtimes = root.join("runtimes");
    let old = runtimes.join(OLD).join("thala");
    fs::create_dir_all(old.join("bin")).unwrap();
    fs::create_dir_all(old.join("builtin-release")).unwrap();
    fs::create_dir_all(root.join("backups")).unwrap();
    fs::create_dir_all(root.join("release")).unwrap();
    fs::write(old.join("bin/thala-core"), "").unwrap();
    direct_ctl::executable(
        &old.join("bin/thala"),
        r##"#!/bin/sh
printf 'old-program user=%s args=%s\n' "$USER" "$*" >> "$LOG"
[ "$CASE" != restore-fail ]
"##,
    );
    fs::write(old.join("harness-versions.json"), "{}").unwrap();
    fs::write(
        old.join("builtin-release/manifest.json"),
        r#"{"release":"1234567890abcdef"}"#,
    )
    .unwrap();
    fs::write(runtimes.join(OLD).join("export.json"), "{}").unwrap();
    fs::write(root.join("backups/b.sqlite"), "backup").unwrap();
    symlink(
        if case == "old-active" {
            OLD
        } else if case == "third" {
            "img-cccccccccccccccc"
        } else {
            NEW
        },
        runtimes.join("current"),
    )
    .unwrap();
    symlink("build-new", root.join("release/current")).unwrap();
    fs::write(root.join("daemon.json"), format!(r#"{{"paths":{{"state_dir":"{0}","state_db":"{0}/state.db","release_root":"{0}/release","program_root":"{0}/program"}}}}"#, root.display())).unwrap();
    fs::write(root.join("runtime-upgrade.json"), format!(r#"{{"previous_runtime":"{OLD}","runtime":"{NEW}","image":"i","image_id":"i","backup":"b.sqlite","previous_release":"r","drain_owned":{},"drain_opened_seq":7,"force":false,"created_unix":1}}"#, case != "unowned")).unwrap();
    let db = rusqlite::Connection::open(root.join("state.db")).unwrap();
    db.execute_batch("CREATE TABLE dispatch_gates (reason TEXT, origin TEXT, opened_seq INTEGER, closed_seq INTEGER); INSERT INTO dispatch_gates VALUES ('drain', 'upgrade', 9, NULL);").unwrap();
    if case == "other-origin" {
        db.execute("UPDATE dispatch_gates SET origin='operator'", [])
            .unwrap();
    }
    match case {
        "missing-record" => fs::remove_file(root.join("runtime-upgrade.json")).unwrap(),
        "missing-backup" => fs::remove_file(root.join("backups/b.sqlite")).unwrap(),
        _ => (),
    }
    if case == "missing-runtime" {
        fs::remove_file(runtimes.join(OLD).join("export.json")).unwrap();
    }
    direct_ctl::executable(
        &root.join("fakebin/systemctl"),
        "#!/bin/sh\necho inactive\nexit 3\n",
    );
    direct_ctl::executable(
        &root.join("ctl"),
        r##"#!/bin/sh
 echo "$*" >> "$LOG"
 case "$*" in
 'restore-backup '*) echo "restore-root=$THALA_RESTORE_PROGRAM_ROOT user=$USER" >> "$LOG"; exec bash "$REAL_CTL" "$@";;
 'up --resume-fresh') if [ "$CASE" != bad-release ]; then
   printf 'before-daemon %s %s\n' "$(readlink "$RELEASE/current")" "$(stat -c %i "$RELEASE/current")" >> "$LOG"
   ln -sfn build-1234567890abcdef "$RELEASE/current"
   printf 'after-daemon %s %s\n' "$(readlink "$RELEASE/current")" "$(stat -c %i "$RELEASE/current")" >> "$LOG"
 fi;;
 'exec drain status --json') echo '{"gates":[{"reason":"drain","origin":"upgrade","closed_seq":null,"opened_seq":9}]}' ;;
 esac
"##,
    );
    let script = format!(
        r#"source '{0}/scripts/container/thala-ctl.d/common.sh'
source '{0}/scripts/container/thala-ctl.d/direct.sh'
source '{0}/scripts/container/thala-ctl.d/rollback-runtime.sh'
thala_ctl_direct_systemctl() {{ echo "systemctl $*" >> "$LOG"; if [[ "$1" == is-active ]]; then if [[ "$CASE" == stopped ]]; then echo inactive; return 3; else echo active; fi; fi; }}
thala_ctl_direct_wait_stopped() {{ echo stopped >> "$LOG"; }}
thala_ctl_runtime_switch() {{ echo switch >> "$LOG"; ln -sfn "$1" "$THALA_DIRECT_RUNTIMES/current"; }}
thala_ctl_wait_release_settled() {{ echo "settled $*" >> "$LOG"; [[ "$CASE" != settle-fail ]]; }}
if [[ "$CASE" == consume-fail ]]; then eval "$(declare -f thala_ctl_runtime_upgrade_record | sed '1s/thala_ctl_runtime_upgrade_record/thala_ctl_runtime_upgrade_record_original/')"; thala_ctl_runtime_upgrade_record() {{ [[ "$1" != consume ]] || return 1; thala_ctl_runtime_upgrade_record_original "$@"; }}; fi
if [[ "$CASE" == force ]]; then thala_ctl_direct_rollback_runtime --force; else thala_ctl_direct_rollback_runtime; fi
rc=$?
if [[ "$CASE" == retry ]]; then thala_ctl_direct_rollback_runtime; else exit "$rc"; fi
"#,
        env!("CARGO_MANIFEST_DIR").to_owned() + "/../.."
    );
    let before_runtime = fs::read_link(runtimes.join("current")).unwrap();
    let before_release = fs::read_link(root.join("release/current")).unwrap();
    let before_record = fs::read(root.join("runtime-upgrade.json")).ok();
    let before_backup = fs::read(root.join("backups/b.sqlite")).ok();
    let before_db = fs::read(root.join("state.db")).unwrap();
    let output = Command::new("bash")
        .arg("-c")
        .arg(script)
        .env_clear()
        .env("PATH", format!("{}/fakebin:/usr/bin:/bin", root.display()))
        .env("THALA_HOST_ROOT", root)
        .env("THALA_DIRECT_RUN_DIR", root.join("run"))
        .env(
            "REAL_CTL",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../scripts/container/thala-ctl"
            ),
        )
        .env("HOME", root)
        .env("THALA_CTL", root.join("ctl"))
        .env("THALA_DIRECT_RUNTIMES", &runtimes)
        .env("THALA_DIRECT_CONFIG", root.join("daemon.json"))
        .env("THALA_DIRECT_UNIT", "thala-test.service")
        .env("THALA_DEPLOYMENT", "direct")
        .env("LOG", root.join("log"))
        .env("RELEASE", root.join("release"))
        .env("CASE", case)
        .output()
        .unwrap();
    if matches!(
        case,
        "missing-record" | "missing-runtime" | "missing-backup" | "third" | "old-active"
    ) {
        assert_eq!(
            fs::read_link(runtimes.join("current")).unwrap(),
            before_runtime
        );
        assert_eq!(
            fs::read_link(root.join("release/current")).unwrap(),
            before_release
        );
        assert_eq!(
            fs::read(root.join("runtime-upgrade.json")).ok(),
            before_record
        );
        assert_eq!(fs::read(root.join("backups/b.sqlite")).ok(), before_backup);
        assert_eq!(fs::read(root.join("state.db")).unwrap(), before_db);
    }
    (f, output)
}

#[test]
fn rollback_success_and_safety() {
    for case in ["active", "stopped", "unowned", "other-origin", "force"] {
        let (f, out) = run(case);
        assert!(
            out.status.success(),
            "{case}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let log = fs::read_to_string(f.tmp.path().join("log")).unwrap();
        assert!(
            log.contains("restore-backup b.sqlite --accept-loss"),
            "{log}"
        );
        assert!(
            log.contains("old-program user=operator args=volume restore-backup"),
            "{log}"
        );
        assert!(!f.calls().contains("volume restore-backup"));
        let before = log
            .lines()
            .find(|line| line.starts_with("before-daemon "))
            .unwrap();
        let after = log
            .lines()
            .find(|line| line.starts_with("after-daemon "))
            .unwrap();
        assert!(before.contains("build-new"));
        assert!(after.contains("build-1234567890abcdef"));
        assert_ne!(
            before.split_whitespace().last(),
            after.split_whitespace().last()
        );
        assert!(log.contains(&format!(
            "restore-root={}/runtimes/{OLD}/thala user=operator",
            f.tmp.path().display()
        )));
        assert_eq!(
            log.contains("exec drain --reason upgrade"),
            case != "stopped"
        );
        assert_eq!(
            log.contains("exec drain --reopen"),
            case != "unowned" && case != "other-origin"
        );
        if case == "force" {
            assert!(!log.contains("--wait"));
        }
        if case != "stopped" {
            let mut offset = 0;
            for step in [
                "exec drain --reason upgrade",
                "systemctl stop",
                "stopped",
                "restore-backup b.sqlite",
                "switch",
                "up --resume-fresh",
                "settled 1234567890abcdef",
                "exec doctor --strict",
            ] {
                offset += log[offset..]
                    .find(step)
                    .unwrap_or_else(|| panic!("缺少 {step}: {log}"))
                    + step.len();
            }
        }
        assert!(!f.tmp.path().join("runtime-upgrade.json").exists());
    }
}

#[test]
fn rollback_refuses_and_preserves_state() {
    for case in [
        "missing-record",
        "missing-runtime",
        "missing-backup",
        "third",
        "old-active",
    ] {
        let (f, out) = run(case);
        assert_eq!(
            out.status.code(),
            Some(3),
            "{case}: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            !f.tmp.path().join("log").exists()
                || !fs::read_to_string(f.tmp.path().join("log"))
                    .unwrap()
                    .contains("stop ")
        );
    }
}

#[test]
fn rollback_failures_do_not_reopen() {
    for case in ["restore-fail", "settle-fail", "bad-release"] {
        let (f, out) = run(case);
        assert_eq!(
            out.status.code(),
            Some(4),
            "{case}: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let log = fs::read_to_string(f.tmp.path().join("log")).unwrap();
        assert!(!log.contains("--reopen"));
        if case == "restore-fail" {
            assert!(!log.contains("switch"));
            assert!(!log.contains("up --resume-fresh"));
        }
    }
}

#[test]
fn consumed_record_refuses_repeated_rollback() {
    let (f, out) = run("retry");
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stdout).contains("REFUSED"));
    let log = fs::read_to_string(f.tmp.path().join("log")).unwrap();
    assert_eq!(log.matches("restore-backup b.sqlite").count(), 1);
}

#[test]
fn failed_record_consumption_keeps_drain_closed() {
    let (f, out) = run("consume-fail");
    assert_eq!(out.status.code(), Some(4));
    let log = fs::read_to_string(f.tmp.path().join("log")).unwrap();
    assert!(!log.contains("--reopen"), "{log}");
}
