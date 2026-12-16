use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

pub fn ctl(deployment: &str, args: &[&str]) -> Output {
    Command::new("bash")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/container/thala-ctl"
        ))
        .args(args)
        .env("THALA_DEPLOYMENT", deployment)
        .env_remove("THALA_HOST_ENV")
        .output()
        .unwrap()
}

pub fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}
