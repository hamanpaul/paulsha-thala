//! 單一帳號容器（#193）的主機端腳本。真容器流程在 `docker/tests/m7_shared.sh`。
#![cfg(target_os = "linux")]

#[path = "support/direct_ctl.rs"]
#[allow(dead_code)]
mod direct_ctl;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

const IMAGE: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const RUNTIME: &str = "img-aaaaaaaaaaaaaaaa";

/// 假 docker 逐行記下參數，並以 `$ROOT/state` 模擬容器狀態。
fn fixture(state: &str) -> direct_ctl::Fixture {
    let f = direct_ctl::Fixture::new();
    let root = f.tmp.path();
    for dir in ["config", "data/state", "runtimes"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(
        root.join("config/daemon.json"),
        format!(
            r#"{{"paths":{{"program_root":"/opt/thala","state_dir":"{0}/data/state","runtime_root":"{0}/data/claim","release_root":"{0}/data/releases"}},"repo_dir":"{0}/data/git/repo"}}"#,
            root.display()
        ),
    )
    .unwrap();
    let runtime = root.join("runtimes").join(RUNTIME);
    fs::create_dir_all(&runtime).unwrap();
    fs::write(
        runtime.join("export.json"),
        format!(r#"{{"Id":"{IMAGE}"}}"#),
    )
    .unwrap();
    std::os::unix::fs::symlink(RUNTIME, root.join("runtimes/current")).unwrap();
    fs::write(root.join("state"), state).unwrap();
    let owner = root.join("config/daemon.json").display().to_string();
    fs::write(root.join("owner"), owner).unwrap();
    direct_ctl::executable(
        &root.join("fakebin/docker"),
        &format!(
            r#"#!/bin/sh
for arg in "$@"; do printf '%s\n' "$arg"; done >> '{0}/docker'
echo -- >> '{0}/docker'
case "$1" in
  ps) [ ! -e '{0}/down' ] || exit 1; [ ! -s '{0}/state' ] || printf '%s|%s\n' "$(cat '{0}/state')" "$(cat '{0}/owner')" ;;
  run) case "$*" in *" -d "*) echo running > '{0}/state' ;; esac; [ "$2" != --rm ] || exit 100 ;;
  exec) for arg in "$@"; do case "$arg" in */.inbox-*) cp "${{arg#--file=}}" '{0}/received' ;; esac; done; exit 100 ;;
esac
"#,
            root.display()
        ),
    );
    f
}

fn run(f: &direct_ctl::Fixture, args: &[&str]) -> Output {
    let root = f.tmp.path();
    f.command(args)
        .env("THALA_DEPLOYMENT", "container-shared")
        .env("THALA_HOST_ROOT", root)
        .env("THALA_DIRECT_CONFIG", root.join("config/daemon.json"))
        .env("THALA_DIRECT_RUN_DIR", "/run/thala")
        .output()
        .unwrap()
}

fn docker(f: &direct_ctl::Fixture) -> Vec<Vec<String>> {
    fs::read_to_string(f.tmp.path().join("docker"))
        .unwrap_or_default()
        .split("--\n")
        .filter(|call| !call.is_empty())
        .map(|call| call.lines().map(str::to_owned).collect())
        .collect()
}

fn uid_gid() -> String {
    let id = |flag| {
        String::from_utf8(Command::new("id").arg(flag).output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_owned()
    };
    format!("{}:{}", id("-u"), id("-g"))
}

#[test]
fn container_uses_the_deployment_account_without_any_capability() {
    let f = fixture("");
    let out = run(&f, &["exec", "status"]);
    assert!(out.status.success(), "{out:?}");
    let calls = docker(&f);
    let run_call = calls.iter().find(|call| call[0] == "run").unwrap();
    let has = |value: &str| run_call.iter().any(|arg| arg == value);
    assert!(has("--cap-drop=ALL") && has("--read-only") && has("no-new-privileges"));
    assert!(!run_call.iter().any(|arg| arg.starts_with("--cap-add")));
    let user = run_call.iter().position(|arg| arg == "--user").unwrap();
    assert_eq!(run_call[user + 1], uid_gid());
    // 設定與資料在兩邊使用同一路徑，且只掛這兩個可寫目錄。
    let root = f.tmp.path().display().to_string();
    for dir in ["config", "data"] {
        assert!(has(&format!("type=bind,src={root}/{dir},dst={root}/{dir}")));
    }
    assert_eq!(
        run_call.iter().filter(|a| a.starts_with("type=")).count(),
        3
    );
    // 停止時的查詢使用一次性容器，不連網。
    assert!(has("--rm") && has("none") && has(IMAGE));
}

#[test]
fn running_container_receives_copies_of_host_files_and_leaves_nothing_behind() {
    let f = fixture("running\n");
    let request = f.tmp.path().join("request.json");
    fs::write(&request, "{\"claim\":\"a\"}").unwrap();
    let joined = format!("--file={}", request.display());
    for args in [
        &["exec", "submit", "--file", request.to_str().unwrap()][..],
        &["exec", "submit", &joined][..],
    ] {
        let _ = fs::remove_file(f.tmp.path().join("received"));
        let out = run(&f, args);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            fs::read_to_string(f.tmp.path().join("received")).unwrap(),
            "{\"claim\":\"a\"}"
        );
    }
    let calls = docker(&f);
    let submit = calls
        .iter()
        .rfind(|call| call[0] == "exec" && call.iter().any(|arg| arg == "submit"))
        .unwrap();
    assert!(!submit.iter().any(|arg| arg == request.to_str().unwrap()));
    assert!(fs::read_dir(f.tmp.path().join("data"))
        .unwrap()
        .all(|entry| entry.unwrap().file_name() == "state"));
}

#[test]
fn local_repo_source_is_sent_as_a_bundle_but_urls_and_ids_are_unchanged() {
    let f = fixture("running\n");
    let source = f.tmp.path().join("beta");
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .arg("-C")
            .arg(f.tmp.path())
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
    };
    git(&["init", "-q", "-b", "main", "beta"]);
    git(&["-C", "beta", "commit", "-q", "--allow-empty", "-m", "one"]);
    let out = run(
        &f,
        &[
            "repo",
            "add",
            "--repo",
            "team/beta",
            source.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let received = f.tmp.path().join("received");
    let heads = Command::new("git")
        .args(["bundle", "list-heads"])
        .arg(&received)
        .output()
        .unwrap();
    let heads = String::from_utf8(heads.stdout).unwrap();
    assert!(heads.contains("HEAD") && heads.contains("refs/heads/main"));

    fs::remove_file(&received).unwrap();
    let url = "https://example.invalid/beta.git";
    assert!(run(&f, &["sync-target", "--repo", "team/beta", url])
        .status
        .success());
    assert!(!received.exists());
    let calls = docker(&f);
    let sync = calls
        .iter()
        .rfind(|call| call.iter().any(|arg| arg == "sync-target"))
        .unwrap();
    assert!(sync.iter().any(|arg| arg == url) && sync.iter().any(|arg| arg == "team/beta"));
}

#[test]
fn remote_names_are_not_mistaken_for_folders() {
    let f = fixture("running\n");
    fs::create_dir(f.tmp.path().join("origin")).unwrap();
    let out = f
        .command(&["sync-target", "--repo", "team/beta", "origin"])
        .current_dir(f.tmp.path())
        .env("THALA_DEPLOYMENT", "container-shared")
        .env(
            "THALA_DIRECT_CONFIG",
            f.tmp.path().join("config/daemon.json"),
        )
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(!f.tmp.path().join("received").exists());
}

#[test]
fn unknown_or_foreign_container_is_never_treated_as_stopped() {
    for case in ["down", "owner"] {
        let f = fixture("running\n");
        fs::write(f.tmp.path().join(case), "other").unwrap();
        for command in ["down", "health", "up"] {
            let args: &[&str] = match command {
                "down" => &["down", "--crash"],
                "up" => &["up", "--resume-fresh"],
                _ => &["health"],
            };
            let out = run(&f, args);
            assert!(!out.status.success(), "{case} {command}: {out:?}");
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(
                text.starts_with("FAILED") || text.starts_with("REFUSED"),
                "{text}"
            );
        }
        assert!(docker(&f)
            .iter()
            .all(|call| !["rm", "stop", "kill"].contains(&call[0].as_str())));
        // 也不可另開一次性容器操作同一份資料。
        assert!(!run(&f, &["exec", "status"]).status.success());
        assert!(!docker(&f)
            .iter()
            .any(|call| call[0] == "run" && call.iter().any(|arg| arg == "thala-ctl")));
    }
}

#[test]
fn interrupted_command_removes_the_copied_files() {
    let f = fixture("running\n");
    let root = f.tmp.path().to_owned();
    let request = root.join("request.json");
    fs::write(&request, "{}").unwrap();
    // 容器內的命令卡住時中斷主機端的 thala-ctl。
    let body = fs::read_to_string(root.join("fakebin/docker")).unwrap();
    direct_ctl::executable(
        &root.join("fakebin/docker"),
        &body.replace("/received' ;;", "/received'; exec sleep 30 ;;"),
    );
    let mut child = Command::new("setsid")
        .arg("bash")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/container/thala-ctl"
        ))
        .args(["exec", "submit", "--file"])
        .arg(&request)
        .env_clear()
        .env("PATH", format!("{}/fakebin:/usr/bin:/bin", root.display()))
        .env("HOME", &root)
        .env("USER", "test")
        .env("THALA_DEPLOYMENT", "container-shared")
        .env("THALA_HOST_ROOT", &root)
        .env("THALA_DIRECT_CONFIG", root.join("config/daemon.json"))
        .env("THALA_DIRECT_RUN_DIR", "/run/thala")
        .env("THALA_DIRECT_RUNTIMES", root.join("runtimes"))
        .env("THALA_DIRECT_UNIT", "thala-test.service")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let wait = |ready: &dyn Fn() -> bool| {
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !ready() {
            assert!(std::time::Instant::now() < limit);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    wait(&|| root.join("received").exists());
    // 與終端機的 Ctrl-C 相同，送給整個程序群組。
    let group = format!("-{}", child.id());
    assert!(Command::new("kill")
        .args(["-s", "TERM", "--", &group])
        .status()
        .unwrap()
        .success());
    child.wait().unwrap();
    wait(&|| {
        fs::read_dir(root.join("data"))
            .unwrap()
            .all(|entry| entry.unwrap().file_name() == "state")
    });
}

#[test]
fn commands_of_the_isolated_container_are_refused() {
    let f = fixture("running\n");
    for command in [
        "exec-root",
        "replace",
        "m5",
        "upgrade-image",
        "rollback-image",
    ] {
        let out = run(&f, &[command]);
        assert_eq!(out.status.code(), Some(2), "{command}: {out:?}");
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("FAILED"));
    }
}

#[test]
fn preflight_refuses_a_container_that_still_has_capabilities() {
    let f = fixture("");
    for (cap, code) in [("0000000000000000", 0), ("00000000000000eb", 3)] {
        let out = f
            .command(&["preflight"])
            .env("THALA_DEPLOYMENT", "container-shared")
            .env("THALA_HOST_ROOT", f.tmp.path())
            .env(
                "THALA_DIRECT_CONFIG",
                f.tmp.path().join("config/daemon.json"),
            )
            .env(
                "THALA_PREFLIGHT_PROBE",
                format!("api=ok\nhidepid=0\ncap={cap}\nsocks=0"),
            )
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{cap}: {out:?}");
    }
}

#[test]
fn environment_file_requires_every_data_path_under_one_directory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("config")).unwrap();
    let config = root.join("config/daemon.json");
    let write = |git: &str, extra: &str| {
        fs::write(
            &config,
            format!(
                r#"{{"deployment":"local","same_uid_execution_enabled":true,"managed_release":true,"paths":{{"program_root":"/opt/thala","credential_cache_dir":"/run/thala/cred","state_dir":"{0}/data/state","import_quarantine_root":"{git}"}}{extra}}}"#,
                root.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
        Command::new("python3")
            .args([
                "-I",
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../scripts/direct/ctl-env.py"
                ),
            ])
            .args(["write", "--container", "--instance", "demo", "--config"])
            .arg(&config)
            .arg("--runtimes-dir")
            .arg(root.join("runtimes"))
            .output()
            .unwrap()
    };
    let refused = write("/srv/elsewhere", "");
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("import_quarantine_root"));
    let inside = format!("{}/data/git/import", root.display());
    for (extra, name) in [
        (r#","repo_dir":"/srv/one""#, "repo_dir"),
        (
            r#","repos":[{"repo_id":"team/beta","repo_dir":"/srv/two"}]"#,
            "repos.team/beta",
        ),
        (
            r#","monitor_consumer":{"endpoint":"/run/other/monitor.sock"}"#,
            "monitor_consumer.endpoint",
        ),
    ] {
        let refused = write(&inside, extra);
        assert!(!refused.status.success(), "{name}");
        assert!(String::from_utf8_lossy(&refused.stderr).contains(name));
    }
    let accepted = write(&inside, "");
    assert!(accepted.status.success(), "{accepted:?}");
    // ctl.env 會由主機執行，不可放在掛進容器的目錄。
    let env = fs::read_to_string(root.join("ctl.env")).unwrap();
    assert!(!root.join("config/ctl.env").exists());
    assert!(env.starts_with("THALA_DEPLOYMENT=container-shared\n"));
    assert!(env.contains("THALA_DIRECT_RUN_DIR=/run/thala\n"));
}
