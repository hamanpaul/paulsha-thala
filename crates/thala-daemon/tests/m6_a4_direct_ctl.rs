#![cfg(unix)]

#[path = "support/direct_ctl.rs"]
mod direct_ctl;

#[test]
fn direct_help_and_invalid_deployment() {
    let help = direct_ctl::ctl("direct", &["--help"]);
    assert!(help.status.success());
    let text = String::from_utf8(help.stdout).unwrap();
    assert!(text.contains("upgrade-runtime rollback-runtime"));
    assert!(!text.contains("exec-root"));
    let invalid = direct_ctl::ctl("invalid", &["up"]);
    assert_eq!(invalid.status.code(), Some(2));
}

#[test]
fn direct_exec_uses_configured_program_and_environment() {
    use std::fs;
    use std::process::Command;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let bin = root.join("program/bin");
    fs::create_dir_all(&bin).unwrap();
    let config = root.join("daemon.json");
    fs::write(
        &config,
        format!(
            r#"{{"paths":{{"program_root":"{}"}}}}"#,
            root.join("program").display()
        ),
    )
    .unwrap();
    direct_ctl::executable(&bin.join("thala"), "#!/bin/sh\nprintf '%s\\n' \"$*\" \"$THALA_CONFIG\" \"$THALA_RUN_DIR\" \"$PATH\" \"$LANG\"\n");
    let output = Command::new("bash")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/container/thala-ctl"
        ))
        .args(["exec", "status", "--runtime"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root)
        .env("USER", "test")
        .env("THALA_DEPLOYMENT", "direct")
        .env("THALA_HOST_ROOT", root)
        .env("THALA_DIRECT_CONFIG", &config)
        .env("THALA_DIRECT_RUN_DIR", root.join("run"))
        .env("THALA_DIRECT_RUNTIMES", root.join("runtimes"))
        .env("THALA_DIRECT_UNIT", "thala-test.service")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("status --runtime"));
    assert!(text.contains(config.to_str().unwrap()));
    assert!(text.contains(root.join("run").to_str().unwrap()));
    assert!(text.contains(root.join("runtimes/current/thala/bin").to_str().unwrap()));
    assert!(text.contains("C.UTF-8"));
}
