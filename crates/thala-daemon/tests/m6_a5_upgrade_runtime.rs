#![cfg(unix)]
#[path = "support/direct_ctl.rs"]
#[allow(dead_code)]
mod direct_ctl;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::process::Output;

#[path = "m6_a5_upgrade_runtime/config_diff.rs"]
mod config_diff;

const OLD: &str = "img-aaaaaaaaaaaaaaaa";
const NEW: &str = "img-bbbbbbbbbbbbbbbb";

fn run(case: &str) -> (direct_ctl::Fixture, Output) {
    run_with_entry(case, false)
}

fn run_with_entry(case: &str, entry: bool) -> (direct_ctl::Fixture, Output) {
    run_configured(case, entry, |_| {})
}

fn run_configured(
    case: &str,
    entry: bool,
    configure: impl FnOnce(&Path),
) -> (direct_ctl::Fixture, Output) {
    let f = direct_ctl::Fixture::new();
    let root = f.tmp.path();
    let runtimes = root.join("runtimes");
    for id in [OLD, NEW] {
        let dir = runtimes.join(id).join("thala");
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::create_dir_all(dir.join("builtin-release")).unwrap();
        fs::write(dir.join("bin/thala"), "").unwrap();
        fs::write(dir.join("bin/thala-core"), "").unwrap();
        fs::write(dir.join("harness-versions.json"), "{}").unwrap();
        fs::write(
            dir.join("builtin-release/manifest.json"),
            r#"{"release":"1234567890abcdef"}"#,
        )
        .unwrap();
        fs::write(
            runtimes.join(id).join("export.json"),
            format!("{{\"Id\":\"sha256:{}\"}}", "b".repeat(64)),
        )
        .unwrap();
    }
    symlink(
        if case == "same" { NEW } else { OLD },
        runtimes.join("current"),
    )
    .unwrap();
    fs::create_dir_all(root.join("release/old-release")).unwrap();
    symlink("old-release", root.join("release/current")).unwrap();
    direct_ctl::executable(
        &root.join("release/old-release/thala-core"),
        "#!/bin/sh\necho backup >> \"$LOG\"\n[ \"$CASE\" != backup ] || exit 1\ntouch \"$2\"\n",
    );
    fs::write(
        root.join("daemon.json"),
        format!(
            r#"{{"paths":{{"state_dir":"{0}","release_root":"{0}/release"}}}}"#,
            root.display()
        ),
    )
    .unwrap();
    direct_ctl::executable(&root.join("fakebin/docker"), "#!/bin/sh\necho docker >> \"$LOG\"\ncase \"$*\" in *Labels*) echo '{}';; *) printf 'sha256:'; printf '%064d' 0 | tr 0 b;; esac\n");
    direct_ctl::executable(
        &root.join("ctl"),
        r##"#!/bin/sh
echo "$*" >> "$LOG"
case "$*" in
'disk-guard') echo checked;;
'exec trial freeze status') if [ "$CASE" = freeze ]; then echo active; else echo none; fi;;
'exec drain --reason upgrade'*) [ "$CASE" != drain ] || exit 5; if [ "$CASE" = replaced_during_wait ]; then touch "$MARK"; fi; if [ "$CASE" = unowned ]; then printf "OK 命令完成\n  opened=false\n"; else printf "OK 命令完成\n  opened=true\n  opened_seq=7\n"; fi;;
'exec drain --reopen --expect-seq 7') if [ "$CASE" = changed ] || [ "$CASE" = replaced_during_wait ]; then echo REFUSED; exit 3; fi;;
'exec drain status --json') n=7; if { [ "$CASE" = changed ] || [ "$CASE" = replaced_during_wait ]; } && [ -f "$MARK" ]; then n=8; fi; touch "$MARK"; echo "{\"gates\":[{\"reason\":\"drain\",\"closed_seq\":null,\"opened_seq\":$n}]}";;
'up --resume-fresh') [ "$CASE" != up ] || exit 4;;
'exec doctor --strict') [ "$CASE" != doctor ] || exit 4;;
'exec doctor --json') echo '{"doctor":"failed"}';;
esac
"##,
    );
    fs::write(
        root.join("export.py"),
        r#"import os,sys,json
p=os.environ['THALA_DIRECT_RUNTIMES']; case=os.environ['CASE']; log=os.environ['LOG']
with open(log,'a') as f: f.write(sys.argv[1]+'\n')
if sys.argv[1]=='export':
 if case=='export': sys.exit(1)
 if case=='id':
  with open(p+'/img-bbbbbbbbbbbbbbbb/export.json','w') as f: json.dump({'Id':'wrong'},f)
 print(p+'/img-bbbbbbbbbbbbbbbb')
else:
 os.unlink(p+'/current'); os.symlink(sys.argv[-1],p+'/current')
"#,
    )
    .unwrap();
    let script = format!(
        r#"source '{0}/scripts/container/thala-ctl.d/common.sh'
source '{0}/scripts/container/thala-ctl.d/direct.sh'
source '{0}/scripts/container/thala-ctl.d/upgrade-runtime.sh'
thala_ctl_direct_preflight_check() {{ echo preflight >> "$LOG"; }}
thala_ctl_direct_systemctl() {{ echo "systemctl $*" >> "$LOG"; }}
thala_ctl_direct_wait_stopped() {{ echo stopped >> "$LOG"; }}
thala_ctl_wait_release_settled() {{ echo "settled $*" >> "$LOG"; case "$CASE" in settle4) return 4;; settle5) return 5;; esac; }}
thala_ctl_direct_upgrade_runtime image
"#,
        env!("CARGO_MANIFEST_DIR").to_owned() + "/../.."
    );
    let mut command = std::process::Command::new("bash");
    if entry {
        let source =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container");
        let dest = root.join("container");
        fs::create_dir_all(dest.join("thala-ctl.d")).unwrap();
        fs::create_dir_all(root.join("direct")).unwrap();
        fs::copy(
            source.join("../direct/config-diff.py"),
            root.join("direct/config-diff.py"),
        )
        .unwrap();
        fs::copy(source.join("thala-ctl"), dest.join("thala-ctl")).unwrap();
        for file in fs::read_dir(source.join("thala-ctl.d")).unwrap() {
            let file = file.unwrap();
            if file.path().extension().is_some_and(|ext| ext == "sh") {
                fs::copy(file.path(), dest.join("thala-ctl.d").join(file.file_name())).unwrap();
            }
        }
        fs::write(
            dest.join("thala-ctl.d/zz-test.sh"),
            r#"
thala_ctl_direct_preflight_check() { :; }
thala_ctl_direct_systemctl() { :; }
thala_ctl_direct_wait_stopped() { :; }
thala_ctl_wait_release_settled() { :; }
"#,
        )
        .unwrap();
        command
            .arg(dest.join("thala-ctl"))
            .args(["upgrade-runtime", "image"]);
    } else {
        command.arg("-c").arg(script);
    }
    configure(root);
    let output = command
        .env_clear()
        .env("PATH", format!("{}/fakebin:/usr/bin:/bin", root.display()))
        .env("THALA_DEPLOYMENT", "direct")
        .env("THALA_DIRECT_RUNTIMES", &runtimes)
        .env("THALA_DIRECT_CONFIG", root.join("daemon.json"))
        .env("THALA_DIRECT_RUN_DIR", root.join("run"))
        .env("THALA_HOST_ROOT", root)
        .env("HOME", root)
        .env("THALA_DIRECT_UNIT", "thala-test.service")
        .env("THALA_DIRECT_EXPORT_SCRIPT", root.join("export.py"))
        .env("THALA_CTL", root.join("ctl"))
        .env("THALA_CTL_DIR", root)
        .env("CASE", case)
        .env("LOG", root.join("log"))
        .env("MARK", root.join("mark"))
        .output()
        .unwrap();
    (f, output)
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}
fn log(f: &direct_ctl::Fixture) -> String {
    fs::read_to_string(f.tmp.path().join("log")).unwrap()
}

#[test]
fn success_records_and_switches_in_order() {
    let (f, out) = run("success");
    assert!(
        out.status.success(),
        "{} {}",
        text(&out),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = text(&out);
    assert!(stdout.starts_with(&format!("OK runtime={NEW}")), "{stdout}");
    assert!(stdout.lines().skip(1).all(|l| l.starts_with("  ")));
    let calls = log(&f);
    let mut pos = 0;
    for step in [
        "disk-guard",
        "preflight",
        "docker",
        "export",
        "exec trial freeze status",
        "exec drain --reason upgrade",
        "backup",
        "systemctl stop",
        "stopped",
        "switch-current",
        "up --resume-fresh",
        "settled",
        "exec doctor --strict",
        "exec drain --reopen --expect-seq 7",
    ] {
        pos += calls[pos..]
            .find(step)
            .unwrap_or_else(|| panic!("missing {step}: {calls}"))
            + step.len();
    }
    let record = f.tmp.path().join("runtime-upgrade.json");
    assert_eq!(
        fs::metadata(&record).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let v: serde_json::Value = serde_json::from_slice(&fs::read(record).unwrap()).unwrap();
    assert_eq!(v["previous_runtime"], OLD);
    assert_eq!(v["runtime"], NEW);
    assert_eq!(v["previous_release"], "old-release");
    assert_eq!(v["drain_owned"], true);
    assert_eq!(v["drain_opened_seq"], 7);
    assert_eq!(
        fs::read_link(f.tmp.path().join("runtimes/current"))
            .unwrap()
            .to_str()
            .unwrap(),
        NEW
    );
}

#[test]
fn failures_before_stop_preserve_current() {
    for case in ["export", "id", "same", "freeze", "drain", "backup"] {
        let (f, out) = run(case);
        assert!(!out.status.success(), "{case}");
        assert!(!log(&f).contains("systemctl stop"), "{case}");
        assert_eq!(
            fs::read_link(f.tmp.path().join("runtimes/current"))
                .unwrap()
                .to_str()
                .unwrap(),
            if case == "same" { NEW } else { OLD }
        );
        assert!(
            !f.tmp.path().join("runtime-upgrade.json").exists(),
            "{case}"
        );
    }
}

#[test]
fn failures_after_stop_preserve_drain() {
    for case in ["up", "settle4", "settle5", "doctor"] {
        let (f, out) = run(case);
        assert_eq!(out.status.code(), Some(4), "{case}: {}", text(&out));
        assert!(text(&out).contains("備份=runtime-upgrade-"));
        assert!(text(&out).contains("rollback-runtime"));
        assert!(!log(&f).contains("exec drain --reopen"));
        assert_eq!(
            fs::read_link(f.tmp.path().join("runtimes/current"))
                .unwrap()
                .to_str()
                .unwrap(),
            NEW
        );
        if case == "doctor" {
            assert!(String::from_utf8_lossy(&out.stderr).contains("doctor\":\"failed"));
        }
    }
}

#[test]
fn drain_owned_by_others_or_changed_is_preserved() {
    for case in ["unowned", "changed"] {
        let (f, out) = run(case);
        assert!(out.status.success(), "{case}: {}", text(&out));
        assert!(text(&out).contains("保留"));
        assert_eq!(
            log(&f).contains("exec drain --reopen --expect-seq 7"),
            case == "changed"
        );
    }
}

#[test]
fn entry_success_handles_owned_drain() {
    let (_, out) = run_with_entry("success", true);
    assert!(
        out.status.success(),
        "{} {}",
        text(&out),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn entry_preserves_doctor_json_on_stderr() {
    let (_, out) = run_with_entry("doctor", true);
    assert_eq!(out.status.code(), Some(4), "{}", text(&out));
    assert!(text(&out).starts_with("FAILED"), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("doctor\":\"failed"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn gate_replaced_during_drain_wait_is_preserved() {
    let (f, out) = run("replaced_during_wait");
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("保留"));
    assert!(log(&f).contains("exec drain --reopen --expect-seq 7"));
}
