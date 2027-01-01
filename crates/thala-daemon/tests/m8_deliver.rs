//! 從受管分支到上游的交付（#209）。流程測試在 scripts/tests/deliver.py，這裡另測 thala-ctl 的參數與來源。
#![cfg(unix)]
#[path = "support/direct_ctl.rs"]
#[allow(dead_code)]
mod direct_ctl;
use direct_ctl::{executable, Fixture};
use std::fs;
use std::process::Command;

#[test]
fn delivery_flow() {
    let output = Command::new("python3")
        .arg("-I")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/tests/deliver.py"
        ))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn ctl_resolves_managed_source_and_passes_arguments_unchanged() {
    let f = Fixture::new();
    let r = f.tmp.path();
    let config = r.join("daemon.json");
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    value["repos"] = serde_json::json!([
        {"repo_id": "team/alpha", "repo_dir": r.join("alpha"), "target_branch": "managed"},
        {"repo_id": "team/beta", "repo_dir": r.join("beta")},
    ]);
    fs::write(&config, value.to_string()).unwrap();
    // 只攔下交付程式，其餘仍用系統的 python3。
    executable(
        &r.join("fakebin/python3"),
        &format!(
            "#!/bin/sh\ncase \"$2\" in */deliver.py) printf '%s\\n' \"$@\" > '{}/args'; echo 'REFUSED 測試'; exit 3;; esac\nexec /usr/bin/python3 \"$@\"\n",
            r.display()
        ),
    );
    let run = |args: &[&str]| {
        let output = f.run(&[&["deliver"], args].concat());
        (
            output.status.code().unwrap(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        )
    };
    let common = ["--branch", "feature/x", "--title", "標題 a; b", "--body"];
    let body = r.join("body").display().to_string();
    let with = |repo: &str, extra: &[&str]| {
        [
            &["--repo", repo][..],
            &common[..],
            &[body.as_str()][..],
            extra,
        ]
        .concat()
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>()
    };
    let call = |repo: &str, extra: &[&str]| {
        let args = with(repo, extra);
        run(&args.iter().map(String::as_str).collect::<Vec<_>>())
    };

    let (code, text) = call("team/alpha", &["--merge", "--timeout", "60"]);
    assert_eq!((code, text.trim()), (3, "REFUSED 測試"));
    let args = fs::read_to_string(r.join("args")).unwrap();
    let args = args.lines().collect::<Vec<_>>();
    let value = |flag: &str| args[args.iter().position(|arg| *arg == flag).unwrap() + 1];
    assert_eq!(value("--source"), r.join("alpha").display().to_string());
    assert_eq!(value("--ref"), "managed");
    assert_eq!(value("--title"), "標題 a; b");
    assert_eq!(value("--timeout"), "60");
    assert!(args.contains(&"--merge"));
    assert!(value("--config").ends_with("/deliver.json"));

    // 沒有固定受管分支時要明確指定，不能猜。
    assert_eq!(call("team/beta", &[]).0, 2);
    assert_eq!(call("team/beta", &["--ref", "main"]).0, 3);
    let (code, text) = call("team/other", &[]);
    assert_eq!(code, 3, "{text}");
    assert!(text.starts_with("REFUSED 沒有登記"), "{text}");
    assert_eq!(
        call("team/other", &["--from", "/tmp/x", "--ref", "dev"]).0,
        3
    );
    assert_eq!(run(&["--repo", "team/alpha"]).0, 2);
    assert_eq!(run(&["--unknown"]).0, 2);
}
