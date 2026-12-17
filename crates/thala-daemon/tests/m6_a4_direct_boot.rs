#![cfg(unix)]
#[path = "support/direct_ctl.rs"]
#[allow(dead_code)]
mod direct_ctl;
use direct_ctl::Fixture;

#[test]
fn fresh_without_runtime_or_image_is_refused() {
    let f = Fixture::new();
    let output = f.run(&["up", "--fresh"]);
    assert_eq!(
        output.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("THALA_IMAGE"));
}

#[test]
fn existing_runtime_refuses_insecure_state_before_install() {
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};
    let f = Fixture::new();
    let root = f.tmp.path();
    fs::create_dir_all(root.join("runtimes/img-aaaaaaaaaaaaaaaa")).unwrap();
    symlink("img-aaaaaaaaaaaaaaaa", root.join("runtimes/current")).unwrap();
    fs::create_dir(root.join("state")).unwrap();
    fs::set_permissions(root.join("state"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        root.join("daemon.json"),
        format!(
            r#"{{"paths":{{"state_dir":"{0}/state","credential_source_dir":"{0}/creds"}}}}"#,
            root.display()
        ),
    )
    .unwrap();
    let output = f.run(&["up", "--fresh"]);
    assert_eq!(
        output.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(!root.join("creds").exists());
}
