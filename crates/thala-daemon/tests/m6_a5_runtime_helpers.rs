#![cfg(unix)]
#![allow(dead_code)]
#[path = "support/direct_ctl.rs"]
mod direct_ctl;

use std::{fs, os::unix::fs::symlink, process::Output};
const ID: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const BUILD: &str = "img-0123456789abcdef";
fn run(f: &direct_ctl::Fixture, code: &str) -> Output {
    let root = f.tmp.path();
    std::process::Command::new("bash")
        .arg("-c")
        .arg(format!(
            "source '{}'\n{code}",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../scripts/container/thala-ctl.d/direct.sh"
            )
        ))
        .env_clear()
        .env("PATH", format!("{}/fakebin:/usr/bin:/bin", root.display()))
        .env("HOME", root)
        .env("THALA_DIRECT_RUNTIMES", root.join("runtimes"))
        .output()
        .unwrap()
}
fn setup(f: &direct_ctl::Fixture) {
    let dir = f.tmp.path().join("runtimes").join(BUILD);
    fs::create_dir_all(dir.join("thala/bin")).unwrap();
    fs::create_dir_all(dir.join("thala/builtin-release")).unwrap();
    fs::write(dir.join("export.json"), format!("{{\"Id\":\"{ID}\"}}")).unwrap();
    for file in [
        "thala/bin/thala",
        "thala/bin/thala-core",
        "thala/harness-versions.json",
    ] {
        fs::write(dir.join(file), "{}").unwrap();
    }
    fs::write(
        dir.join("thala/builtin-release/manifest.json"),
        "{\"release\":\"0123456789abcdef\"}",
    )
    .unwrap();
}
#[test]
fn switch_current_validate_release() {
    let f = direct_ctl::Fixture::new();
    setup(&f);
    let root = f.tmp.path().join("runtimes");
    let out = run(&f, &format!("thala_ctl_runtime_switch {BUILD}"));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"none\n");
    assert_eq!(
        run(&f, &format!("thala_ctl_runtime_switch {BUILD}")).stdout,
        format!("{BUILD}\n").as_bytes()
    );
    assert_eq!(
        run(&f, "thala_ctl_runtime_current").stdout,
        format!("{BUILD}\n").as_bytes()
    );
    assert!(run(&f, &format!("thala_ctl_runtime_validate {BUILD}"))
        .status
        .success());
    assert!(
        run(&f, &format!("thala_ctl_runtime_builtin_release {BUILD}"))
            .status
            .success()
    );
    assert!(!run(&f, "thala_ctl_runtime_switch img-1111111111111111")
        .status
        .success());
    assert_eq!(
        fs::read_link(root.join("current"))
            .unwrap()
            .to_str()
            .unwrap(),
        BUILD
    );
    for target in ["/absolute", "a/b"] {
        fs::remove_file(root.join("current")).unwrap();
        symlink(target, root.join("current")).unwrap();
        assert!(!run(&f, "thala_ctl_runtime_current").status.success());
    }
    fs::remove_file(root.join("current")).unwrap();
    assert!(!run(&f, "thala_ctl_runtime_current").status.success());
    let dir = root.join(BUILD);
    fs::write(
        dir.join("thala/builtin-release/manifest.json"),
        "{\"release\":\"ABC\"}",
    )
    .unwrap();
    assert!(
        !run(&f, &format!("thala_ctl_runtime_builtin_release {BUILD}"))
            .status
            .success()
    );
    for file in [
        "thala/bin/thala",
        "thala/bin/thala-core",
        "thala/harness-versions.json",
        "thala/builtin-release/manifest.json",
        "export.json",
    ] {
        let p = dir.join(file);
        let contents = fs::read(&p).unwrap();
        fs::remove_file(&p).unwrap();
        assert!(
            !run(&f, &format!("thala_ctl_runtime_validate {BUILD}"))
                .status
                .success(),
            "{file}"
        );
        fs::write(p, contents).unwrap();
    }
    fs::write(dir.join("export.json"), "invalid").unwrap();
    assert!(!run(&f, &format!("thala_ctl_runtime_validate {BUILD}"))
        .status
        .success());
}
#[test]
fn export_contract() {
    let f = direct_ctl::Fixture::new();
    setup(&f);
    direct_ctl::executable(
        &f.tmp.path().join("fakebin/docker"),
        &format!("#!/bin/sh\necho '{ID}'\n"),
    );
    assert_eq!(
        run(&f, "thala_ctl_runtime_build_id image").stdout,
        format!("{BUILD}\n").as_bytes()
    );
    let script = f.tmp.path().join("export.py");
    let invoke = || {
        run(
            &f,
            &format!(
                "THALA_DIRECT_EXPORT_SCRIPT='{}' thala_ctl_runtime_export image",
                script.display()
            ),
        )
    };
    fs::write(
        &script,
        format!(
            "print({:?})\n",
            f.tmp
                .path()
                .join("runtimes")
                .join(BUILD)
                .display()
                .to_string()
        ),
    )
    .unwrap();
    let out = invoke();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, format!("{BUILD}\n").as_bytes());
    for body in [
        "print('wrong')",
        "print('one\\ntwo')",
        "raise SystemExit(1)",
    ] {
        fs::write(&script, body).unwrap();
        let out = invoke();
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
    fs::write(
        &script,
        format!(
            "print({:?})\n",
            f.tmp
                .path()
                .join("runtimes")
                .join(BUILD)
                .display()
                .to_string()
        ),
    )
    .unwrap();
    fs::write(
        f.tmp
            .path()
            .join("runtimes")
            .join(BUILD)
            .join("export.json"),
        "{\"Id\":\"wrong\"}",
    )
    .unwrap();
    assert!(!invoke().status.success());
}
