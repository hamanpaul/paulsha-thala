//! F-COP9: owner-34 permits existing login tokens; delivery stays offline and private.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Output};
use thala_domain::intervention::{
    candidate_intervention_kinds, CommandClassRecord, InterventionKind, OperatorActionRecord,
};

fn read_ops(root: &Path) -> Vec<OperatorActionRecord> {
    let path = root.join("host/audit/ops.jsonl");
    let Ok(contents) = fs::read_to_string(path) else {
        return Vec::new();
    };
    contents
        .lines()
        .map(|line| serde_json::from_str(line).expect("parse OperatorActionRecord"))
        .collect()
}

fn assert_sync_creds_ops(root: &Path, previous_count: usize) {
    let records = read_ops(root);
    assert_eq!(records.len(), previous_count + 1);

    let action = &records[previous_count];
    assert_eq!(action.command, "sync-creds");
    assert!(action.mutating);

    // §6.4 maps the recorded command to DataSupplement; the class is derived from command_map.
    let command_map = [CommandClassRecord {
        command: "sync-creds".to_owned(),
        flag_names: Vec::new(),
        kinds: BTreeSet::from([InterventionKind::DataSupplement]),
    }];
    assert_eq!(
        candidate_intervention_kinds(action, &command_map),
        BTreeSet::from([InterventionKind::DataSupplement])
    );
}

fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) {
    let path = path.as_ref();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn run(root: &Path, args: &[&str]) -> Output {
    fs::create_dir_all(root.join("host/audit")).unwrap();
    let previous_ops_count = read_ops(root).len();
    let bin = root.join("bin");
    if !bin.exists() {
        fs::create_dir(&bin).unwrap();
        // Only local filesystem tools are available; no network client or real AI CLI.
        for tool in [
            "awk", "bash", "basename", "cat", "chmod", "cp", "df", "dirname", "flock", "mkdir",
            "mktemp", "mv", "python3", "rm", "sed", "unlink",
        ] {
            symlink(Path::new("/usr/bin").join(tool), bin.join(tool)).unwrap();
        }
        let forbidden = bin.join("forbidden");
        write(
            &forbidden,
            b"#!/bin/bash\nprintf 'unexpected external command\\n' >> \"$EXTERNAL_CALLS\"\nexit 99\n",
        );
        fs::set_permissions(&forbidden, fs::Permissions::from_mode(0o700)).unwrap();
        for tool in ["gh", "copilot", "curl", "wget", "node", "nc", "ssh"] {
            symlink(&forbidden, bin.join(tool)).unwrap();
        }
        // The disk guard only probes the local container's presence.
        write(bin.join("docker"), b"#!/bin/bash\nexit 1\n");
        fs::set_permissions(bin.join("docker"), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let output = Command::new("/bin/bash")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl"))
        .args(args)
        .env_clear()
        .env("PATH", &bin)
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("home/.config"))
        .env("GH_CONFIG_DIR", root.join("home/.config/gh"))
        .env("TMPDIR", root)
        .env("EXTERNAL_CALLS", root.join("external-calls"))
        .env("THALA_HOST_ROOT", root.join("host"))
        .env("THALA_CREDENTIAL_SOURCE", root.join("source"))
        .env("THALA_CONTAINER", "thala-fixture-none")
        .env("THALA_HOST_DISK_PATHS", root)
        .env("THALA_HOST_DISK_CRITICAL_GIB", "0")
        .env("THALA_HOST_DISK_HYSTERESIS_GIB", "0")
        .output()
        .unwrap();
    assert_sync_creds_ops(root, previous_ops_count);
    assert!(!root.join("external-calls").exists());
    // Neither sync-creds nor a login client may write credential logs.
    assert!(!root.join("host/logs").exists());
    assert!(!root.join("home/.copilot/logs").exists());
    output
}

fn verdict(output: &Output, code: i32, prefix: &[u8]) {
    // Do not include output or token bytes in assertion failures.
    assert_eq!(output.status.code(), Some(code));
    assert!(output.stdout.starts_with(prefix));
    assert!(output.stderr.is_empty());
}

fn no_secret(output: &Output, secret: &[u8]) {
    let token = secret.strip_suffix(b"\n").unwrap_or(secret);
    if token.iter().any(|byte| !byte.is_ascii_whitespace()) {
        for stream in [&output.stdout, &output.stderr] {
            assert!(!stream.windows(token.len()).any(|bytes| bytes == token));
        }
    }
}

// Historical fixture name retained; m5-owner-34 supersedes its PAT-prefix requirement.
// Catches empty files and accidental shape checks on the owner's existing login.
#[test]
fn s17c_copilot_sync_creds_rejects_non_fine_grained_token_shape() {
    for token in [
        concat!("github_", "pat_fixture_01234567890123456789\n").as_bytes(),
        concat!("gh", "p_fixture_classic_0123456789").as_bytes(),
        concat!("gh", "o_fixture_oauth_0123456789\n").as_bytes(),
        concat!("gh", "u_fixture_user_0123456789").as_bytes(),
        concat!("gh", "s_fixture_app_0123456789").as_bytes(),
        concat!("gh", "r_fixture_refresh_0123456789").as_bytes(),
        b"opaque.fixture-token+/=~_\r\n",
        b"fixture token with spaces",
        b"{\n  \"token\": \"fixture_login\",\n  \"scope\": \"owner_login\"\n}\n",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write(root.join("source/copilot/token"), token);
        let output = run(root, &["sync-creds", "--harness", "copilot"]);
        no_secret(&output, token);
        verdict(&output, 0, b"OK ");
        let delivered = root.join("host/creds/copilot/token");
        assert!(fs::read(&delivered).unwrap() == token);
        assert_eq!(
            delivered.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            delivered
                .parent()
                .unwrap()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    {
        let token = b"";
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write(root.join("source/copilot/token"), token);
        let output = run(root, &["sync-creds", "--harness", "copilot"]);
        no_secret(&output, token);
        verdict(&output, 3, b"REFUSED ");
        assert!(!root.join("host/creds/copilot/token").exists());
        // Validation must precede staging a credential in its destination directory.
        assert!(!root.join("host/creds/copilot").exists());
    }
}

// Catches default-list omissions, alternate-path mistakes, and directory replacement.
#[test]
fn copilot_sync_creds_whitelist_hot_update_and_remove() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let first = b"fixture_primary_token";
    let second = b"fixture_alternate_token\n";
    write(root.join("source/copilot/token"), first);
    write(root.join("source/.copilot/token"), second);
    for path in [
        "source/copilot/config.json",
        "source/copilot/hosts.yml",
        "source/.copilot/other-token",
        "source/.config/gh/hosts.yml",
        "home/.config/gh/hosts.yml",
        "home/.copilot/token",
    ] {
        write(root.join(path), b"fixture_unrelated_secret");
    }
    let output = run(root, &["sync-creds"]);
    no_secret(&output, first);
    no_secret(&output, second);
    no_secret(&output, b"fixture_unrelated_secret");
    verdict(&output, 0, b"OK ");
    let dir = root.join("host/creds/copilot");
    let inode = dir.metadata().unwrap().ino();
    assert!(fs::read(dir.join("token")).unwrap() == first);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    assert_eq!(fs::read_dir(root.join("host/creds")).unwrap().count(), 1);

    fs::remove_file(root.join("source/copilot/token")).unwrap();
    let output = run(root, &["sync-creds", "--harness", "copilot"]);
    no_secret(&output, second);
    verdict(&output, 0, b"OK ");
    assert!(fs::read(dir.join("token")).unwrap() == second);
    assert_eq!(dir.metadata().unwrap().ino(), inode);

    write(root.join("source/.copilot/token"), b"");
    let output = run(root, &["sync-creds", "--harness", "copilot"]);
    verdict(&output, 3, b"REFUSED ");
    assert!(fs::read(dir.join("token")).unwrap() == second);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

    write(root.join("host/creds/pi/key"), b"keep_pi_credential");
    let output = run(root, &["sync-creds", "--remove", "copilot"]);
    verdict(&output, 0, b"OK ");
    assert!(!dir.join("token").exists());
    assert_eq!(dir.metadata().unwrap().ino(), inode);
    assert!(root.join("host/creds/pi/key").exists());
    verdict(
        &run(root, &["sync-creds", "--remove", "copilot"]),
        0,
        b"OK ",
    );
}

// Catches HOME/gh export fallbacks and symlinks that escape the source whitelist.
#[test]
fn copilot_sync_creds_missing_or_linked_source_is_refused_without_gh_export() {
    for relative in [None, Some("copilot/token"), Some(".copilot/token")] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let elsewhere = root.join("home/.config/gh/hosts.yml");
        write(&elsewhere, b"fixture_gh_login_secret");
        write(
            root.join("home/.copilot/token"),
            b"fixture_home_login_secret",
        );
        write(
            root.join("source/copilot/other-token"),
            b"fixture_wrong_name",
        );
        if let Some(relative) = relative {
            let link = root.join("source").join(relative);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            symlink(&elsewhere, link).unwrap();
        }
        let output = run(root, &["sync-creds", "--harness", "copilot"]);
        no_secret(&output, b"fixture_gh_login_secret");
        no_secret(&output, b"fixture_home_login_secret");
        verdict(&output, 3, b"REFUSED ");
        assert!(!root.join("host/creds/copilot/token").exists());
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root.join("home/.copilot/token"),
        b"fixture_directory_escape",
    );
    fs::create_dir(root.join("source")).unwrap();
    symlink(root.join("home/.copilot"), root.join("source/copilot")).unwrap();
    let output = run(root, &["sync-creds", "--harness", "copilot"]);
    verdict(&output, 3, b"REFUSED ");
    assert!(!root.join("host/creds/copilot/token").exists());
}
