use std::process::{Command, Output};

pub fn ctl(deployment: &str, args: &[&str]) -> Output {
    Command::new("bash")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/container/thala-ctl"))
        .args(args)
        .env("THALA_DEPLOYMENT", deployment)
        .env_remove("THALA_HOST_ENV")
        .output()
        .unwrap()
}
