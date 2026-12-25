//! WP14d J8/J11 host regressions: execute shipping bash; fake only Docker/installer.
#![cfg(unix)]
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};

fn executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}
fn scripts() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container")
}
fn combined(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}
fn verdicts(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|l| {
            ["OK ", "REFUSED ", "FAILED "]
                .iter()
                .any(|p| l.starts_with(p))
        })
        .collect()
}
const DOCKER: &str = r#"#!/usr/bin/env python3
import os, sys, json
from pathlib import Path
root=Path(os.environ['THALA_HOST_ROOT']); args=sys.argv[1:]
with open(root/'calls', 'a') as f: f.write('docker '+ ' '.join(args)+'\n')
if args[0]=='inspect':
    name=args[-1]
    if '--format' not in args: sys.exit(0 if (root/name).exists() else 1)
    fmt=args[args.index('--format')+1]
    if 'installer-run' in fmt: print(os.environ.get('LABEL','rb-j8'))
    elif 'Running' in fmt: print('false' if (root/'stopped').exists() else 'true')
    else: print('new:image')
elif args[0]=='stop': (root/'stopped').touch()
elif args[0]=='image':
    if 'thala.control-evidence' in ' '.join(args): print('m5-control-2')
    elif 'json .Config.Labels' in ' '.join(args): print('{"thala.daemon-protocol":"1","thala.monitor-wire":"2","thala.schema-range":"5..=5"}')
    else: print('old-id')
elif args[0]=='volume': print('rb-j8')
elif args[0]=='rename': (root/args[1]).rename(root/args[2])
elif args[0]=='rm': (root/args[-1]).unlink(missing_ok=True)
elif args[0]=='run' and '--entrypoint' in args and args[args.index('--entrypoint')+1]=='/opt/thala/bin/thala-daemon' and '--build-info' in args: print('{"daemon_protocol":1,"monitor_wire":2,"schema_contract":{"range":{"readable_min":5,"readable_max":5,"writable_min":5,"writable_max":5},"migration_target":5}}')
elif args[0]=='run': print('restore details')
# M5 v8：rollback 停止容器前的共用物件權限正規化（thala_ctl_normalize_shared_objects）；其他 exec 仍視為未預期。
elif args[0]=='exec' and 'thala-normalize' in args: print('normalized=0')
else: sys.exit(1)
"#;
const CTL: &str = r#"#!/usr/bin/env python3
import os,sys
from pathlib import Path
root=Path(os.environ['THALA_HOST_ROOT']); args=sys.argv[1:]
with open(root/'calls','a') as f: f.write('ctl '+ ' '.join(args)+'\n')
if args[0] in ('preflight','disk-guard'):
    if os.environ.get('FAIL')=='preflight': print('FAILED preflight'); sys.exit(4)
elif args[0]=='volume-key': print('OK volume_set=vk-j8 state=complete')
elif args[0]=='up':
    if args[1:] != ['--resume-fresh','--installer-run','rb-j8','--expect-volume-key','vk-j8']:
        print('FAILED up 需要 resume、原 label 與 key'); sys.exit(2)
    (root/'thala-runtime').write_text('replacement')
    if os.environ.get('FAIL')=='up': print('FAILED old image failed'); sys.exit(5)
elif args[:4]==['exec','drain','--reason','upgrade']: print('opened=true')
elif args==['m5','rc-subset']: pass
elif args==['exec','trial','freeze','status']: print('none')
elif args[:3]==['exec','doctor','--strict']:
    if os.environ.get('FAIL')=='doctor': print('FAILED strict'); sys.exit(3)
elif args[:3]==['exec','drain','--reopen']:
    if os.environ.get('FAIL')=='reopen': print('FAILED reopen'); sys.exit(4)
else: print('unexpected ctl '+str(args)); sys.exit(9)
print('OK inner')
"#;
fn rollback(failure: &str, label: &str) -> (tempfile::TempDir, Output) {
    let root = tempfile::tempdir().unwrap();
    executable(&root.path().join("docker"), DOCKER);
    executable(&root.path().join("ctl"), CTL);
    fs::write(root.path().join("thala-runtime"), "original").unwrap();
    fs::write(root.path().join("image-upgrade.json"), r#"{"previous_image":"old:image","image":"new:image","backup":"before.sqlite","force":false}"#).unwrap();
    fs::write(root.path().join("latest-state.db"), b"latest measurement").unwrap();
    fs::write(root.path().join("ops-receipts.json"), b"latest receipt").unwrap();
    if failure == "stopped" {
        fs::write(root.path().join("ready-job"), "ready").unwrap();
        let down = Command::new("bash")
            .args(["-c", r#"source "$1/down.sh"; thala_ctl_exec_raw() { if [[ "$*" == *status* ]]; then echo '{"active_jobs":0,"pending_git_operations":0,"gates":[{"reason":"drain","origin":"down","closed_seq":null}]}'; else echo opened=true; fi; }; thala_ctl_ok() { echo "OK $*"; }; thala_ctl_down"#, "fixture"])
            .arg(scripts().join("thala-ctl.d"))
            .env("THALA_CONTAINER", "thala-runtime")
            .env("THALA_HOST_ROOT", root.path())
            .env("PATH", format!("{}:{}", root.path().display(), std::env::var("PATH").unwrap()))
            .output().unwrap();
        assert!(down.status.success(), "{}", combined(&down));
        assert!(root.path().join("stopped").exists());
    }
    let output = Command::new("bash")
        .arg(scripts().join("thala-ctl.d/rollback-image.sh"))
        .args(["old:image", "--accept-loss"])
        .env(
            "PATH",
            format!(
                "{}:{}",
                root.path().display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .env("THALA_HOST_ROOT", root.path())
        .env("THALA_CTL", root.path().join("ctl"))
        .env("THALA_CONTAINER", "thala-runtime")
        .env("FAIL", failure)
        .env("LABEL", label)
        .env_remove("THALA_HOST_ENV")
        .output()
        .unwrap();
    (root, output)
}
#[test]
fn s17c_9_j8_rollback_resumes_original_volumes_then_doctor_and_reopens() {
    let (root, out) = rollback("", "rb-j8");
    assert!(out.status.success(), "{}", combined(&out));
    let calls = fs::read_to_string(root.path().join("calls")).unwrap();
    assert!(calls.contains("--expect-volume-key vk-j8"), "{calls}");
    let strict = calls
        .find("ctl exec doctor --strict")
        .expect("strict doctor");
    let reopen = calls.find("ctl exec drain --reopen").expect("reopen");
    assert!(strict < reopen);
    assert_eq!(
        fs::read_to_string(root.path().join("thala-runtime")).unwrap(),
        "replacement"
    );
}
#[test]
fn rollback_preserves_ops_receipts() {
    let (root, out) = rollback("", "rb-j8");
    assert!(out.status.success(), "{}", combined(&out));
    assert_eq!(
        fs::read(root.path().join("latest-state.db")).unwrap(),
        b"latest measurement"
    );
    assert_eq!(
        fs::read(root.path().join("ops-receipts.json")).unwrap(),
        b"latest receipt"
    );
    let calls = fs::read_to_string(root.path().join("calls")).unwrap();
    assert!(
        !calls.contains("volume restore-backup"),
        "image rollback must not invoke disaster restore: {calls}"
    );
}

#[test]
fn s17c_9_j8_rollback_failed_old_image_restores_original_container() {
    let (root, out) = rollback("up", "rb-j8");
    assert!(!out.status.success());
    assert_eq!(
        fs::read_to_string(root.path().join("thala-runtime")).unwrap(),
        "original",
        "{}",
        combined(&out)
    );
    assert!(!fs::read_to_string(root.path().join("calls"))
        .unwrap()
        .contains("--reopen"));
}
#[test]
fn s17c_9_j8_rollback_preflight_or_missing_label_never_removes_container() {
    for (failure, label) in [("preflight", "rb-j8"), ("", "")] {
        let (root, out) = rollback(failure, label);
        assert!(!out.status.success(), "{}", combined(&out));
        assert_eq!(
            fs::read_to_string(root.path().join("thala-runtime")).unwrap(),
            "original"
        );
        let calls = fs::read_to_string(root.path().join("calls")).unwrap();
        assert!(
            !calls.contains("docker rm") && !calls.contains("docker rename"),
            "{calls}"
        );
    }
}
#[test]
fn s17c_9_j8_rollback_strict_failure_keeps_gate_closed_and_preserves_original_container() {
    let (root, out) = rollback("doctor", "rb-j8");
    assert!(!out.status.success());
    let calls = fs::read_to_string(root.path().join("calls")).unwrap();
    assert!(calls.contains("ctl exec doctor --strict"), "{calls}");
    assert!(!calls.contains("--reopen"));
    assert!(calls.contains("docker stop"));
    assert!(!calls.contains("docker rm thala-runtime-rollback-previous"));
    let prev = root.path().join("thala-runtime-rollback-previous");
    assert!(
        prev.exists(),
        "rollback-previous container must be preserved"
    );
    assert_eq!(fs::read_to_string(&prev).unwrap(), "original");
    assert!(combined(&out).contains("rollback-previous"));
}
#[test]
fn s17c_9_j8_rollback_reopen_failure_stops_replacement_and_preserves_original_container() {
    let (root, out) = rollback("reopen", "rb-j8");
    assert!(!out.status.success());
    let calls = fs::read_to_string(root.path().join("calls")).unwrap();
    assert!(calls.contains("ctl exec drain --reopen"), "{calls}");
    assert!(calls.contains("docker stop"));
    assert!(!calls.contains("docker rm thala-runtime-rollback-previous"));
    let prev = root.path().join("thala-runtime-rollback-previous");
    assert!(
        prev.exists(),
        "rollback-previous container must be preserved"
    );
    assert_eq!(fs::read_to_string(&prev).unwrap(), "original");
    assert!(combined(&out).contains("rollback-previous"));
}
#[test]
fn c9_j11_replace_has_one_truthful_conclusion_for_each_action() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("bin")).unwrap();
    executable(&root.path().join("bin/thala-installer"), "#!/usr/bin/env bash\necho 'OK inner installer verdict'\necho journal-details\nexit \"$INSTALLER_RC\"\n");
    // 假 docker 置於 PATH 前端並明確指定不存在的容器名：ops hook 不得連到真 docker／正式容器（A-02）。
    executable(
        &root.path().join("bin/docker"),
        "#!/usr/bin/env bash\nprintf '%s\\n' \"$*\" >> \"${DOCKER_LOG:?}\"\nexit 1\n",
    );
    for (args, rc, needle) in [
        (vec!["replace", "status"], 0, "status"),
        (vec!["replace", "abort"], 0, "abort"),
        (vec!["replace", "--dry-run"], 0, "dry-run"),
        (vec!["replace", "run"], 0, "完成"),
        (vec!["replace", "resume", "--recover"], 0, "完成"),
        (vec!["replace", "bad"], 2, "FAILED"),
        (vec!["replace", "run"], 3, "REFUSED"),
    ] {
        let out = Command::new("bash")
            .arg(scripts().join("thala-ctl"))
            .args(args)
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    root.path().join("bin").display(),
                    std::env::var("PATH").unwrap()
                ),
            )
            .env("THALA_HOST_ROOT", root.path())
            .env("THALA_CONTAINER", "thala-hermetic-none")
            .env("DOCKER_LOG", root.path().join("docker.log"))
            .env("INSTALLER_RC", rc.to_string())
            .env_remove("THALA_HOST_ENV")
            .output()
            .unwrap();
        let text = combined(&out);
        assert_eq!(out.status.code(), Some(rc), "{text}");
        let lines = verdicts(&text);
        assert_eq!(lines.len(), 1, "{text}");
        assert!(lines[0].contains(needle), "{text}");
        assert!(text.contains("journal-details"));
    }
    let docker_log = fs::read_to_string(root.path().join("docker.log")).unwrap_or_default();
    assert!(!docker_log.contains("thala-runtime"), "{docker_log}");
}
#[test]
fn j1_build_failure_preserves_diagnostic_tail() {
    let root = tempfile::tempdir().unwrap();
    let ctl_dir = root.path().join("scripts/container");
    fs::create_dir_all(&ctl_dir).unwrap();
    fs::create_dir(root.path().join("docker")).unwrap();
    executable(
        &root.path().join("docker/build.sh"),
        "#!/usr/bin/env bash\necho compiler-error-evidence >&2\nexit 1\n",
    );
    executable(
        &root.path().join("git"),
        "#!/usr/bin/env bash\nif [[ \"$*\" == *rev-parse* ]]; then echo abcdef; fi\n",
    );
    let out=Command::new("bash").args(["-c", r#"source "$1/common.sh"; source "$1/build.sh"; thala_ctl_disk_guard_check() { :; }; THALA_CTL_DIR="$2"; thala_ctl_build --tag fixture"#, "test"])
        .arg(scripts().join("thala-ctl.d")).arg(ctl_dir)
        .env("THALA_HOST_ROOT",root.path())
        .env("PATH",format!("{}:{}",root.path().display(),std::env::var("PATH").unwrap()))
        .output().unwrap();
    assert_eq!(out.status.code(), Some(4));
    assert!(
        combined(&out).contains("compiler-error-evidence"),
        "{}",
        combined(&out)
    );
}

#[test]
fn rollback_after_normal_down_refuses_before_ready_job_can_launch() {
    let (root, output) = rollback("stopped", "rb-j8");
    let text = combined(&output);
    assert_eq!(
        fs::read_to_string(root.path().join("ready-job")).unwrap(),
        "ready"
    );
    assert_eq!(output.status.code(), Some(3), "{text}");
    assert!(text.contains("維護 Drain"), "{text}");
    let calls = fs::read_to_string(root.path().join("calls")).unwrap();
    for forbidden in [
        "ctl up",
        "docker start",
        "docker rename",
        "ctl exec doctor",
        "ctl m5 rc-subset",
        "--reopen",
    ] {
        assert!(!calls.contains(forbidden), "{calls}");
    }
    assert_eq!(
        fs::read_to_string(root.path().join("thala-runtime")).unwrap(),
        "original"
    );
}
