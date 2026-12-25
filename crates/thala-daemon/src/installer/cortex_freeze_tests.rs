fn freeze(draft: &std::path::Path, out: &std::path::Path) -> Result<String, super::InstallerError> {
    super::cortex_freeze::freeze(draft, out, Some(std::ffi::OsStr::new("/usr/bin:/bin")))
}

#[test]
fn rejects_missing_draft_without_output() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out.json");
    assert!(freeze(&dir.path().join("missing.json"), &out).is_err());
    assert!(!out.exists());
}

#[test]
fn freezes_inventory_deterministically_and_refuses_mismatches() {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("owner");
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(home.join("items")).unwrap();
    std::fs::write(home.join("items/file"), b"sample").unwrap();
    symlink("file", home.join("items/link")).unwrap();
    let entry = |path: &str, kind: &str| {
        serde_json::json!({
            "path": path, "kind": kind, "ownership_evidence": "test", "users": [{"user":"test", "evidence":"test"}],
            "expected_identity": "test", "delete_preconditions": "test", "removal_step": "10", "absence_check": "test"
        })
    };
    let mut config = serde_json::json!({
        "retire": {"docker":"/synthetic/docker", "git":"/synthetic/git", "backup_dir":"backup", "container":"old", "volumes":["old"], "exec_user":"core", "daemon_config":"config", "thala_cli":"thala", "core_bin":"core", "repo_dir":"repo", "preserve_dir":"/synthetic/preserve", "stop_timeout_secs":1, "consumer_links":[]},
        "readback_samples":1, "instance":"test", "systemctl":"/synthetic/systemctl", "copy_roots":[],
        "adapter": {"home":home, "disable_inventory":{"schema_version":1,"entries":[],"protected_paths":[],"content_checks":[],"legacy_command_fragments":[],"migrated_since_unix":0,"cortex_command_marker":"cortex"}, "probes":{}, "authority_roots":[], "absent_roots":[], "inventory":{"schema_version":1,"entries":[entry("~/items", "directory"),entry("~/items/file", "file"),entry("~/items/link", "symlink")]}, "identities":{}, "git":{"schema_version":1,"refs":[],"worktrees":[],"clones":[]}, "restart_period_secs":1}
    });
    let draft = dir.path().join("draft");
    let out = dir.path().join("out");
    std::fs::write(&draft, serde_json::to_vec(&config).unwrap()).unwrap();
    let digest = freeze(&draft, &out).unwrap();
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(digest, format!("{:x}", Sha256::digest(&bytes)));
    assert_eq!(
        std::fs::metadata(&out).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let result: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let (frozen, readback_digest) = super::host::read_cortex_config(&out).unwrap();
    assert_eq!(digest, readback_digest);
    let entries = super::cortex_inventory::build_executable(&frozen.adapter.inventory).unwrap();
    let steps = super::cortex_removal::plan_removal(&entries.entries, home.to_str().unwrap(), &[]).unwrap();
    for step in steps {
        let metadata = std::fs::symlink_metadata(step.path).unwrap();
        let identity = &frozen.adapter.identities[&step.id];
        assert_eq!((identity.device, identity.inode), (metadata.dev(), metadata.ino()));
    }
    assert_eq!(
        result["adapter"]["inventory"]["entries"][0]["children"],
        serde_json::json!(["~/items/file", "~/items/link"])
    );
    assert_eq!(
        result["adapter"]["inventory"]["entries"][2]["symlink"]["target"],
        "file"
    );
    let link_meta = std::fs::symlink_metadata(home.join("items/link")).unwrap();
    assert_eq!(result["adapter"]["inventory"]["entries"][2]["symlink"]["link_identity"],
        format!("dev:{}:ino:{}", link_meta.dev(), link_meta.ino()));
    assert_eq!(
        result["adapter"]["identities"].as_object().unwrap().len(),
        3
    );
    std::fs::create_dir(home.join("empty")).unwrap();
    let mut extra = config.clone();
    extra["adapter"]["inventory"]["entries"].as_array_mut().unwrap().push(entry("~/empty", "empty_directory"));
    extra["adapter"]["inventory"]["entries"][0]["children"] = serde_json::json!(["~/items/file"]);
    std::fs::write(&draft, serde_json::to_vec(&extra).unwrap()).unwrap();
    let extra_out = dir.path().join("extra");
    freeze(&draft, &extra_out).unwrap();
    let extra_result: serde_json::Value = serde_json::from_slice(&std::fs::read(extra_out).unwrap()).unwrap();
    assert_eq!(extra_result["adapter"]["inventory"]["entries"][0]["children"], serde_json::json!(["~/items/file"]));
    extra["adapter"]["inventory"]["entries"][0]["children"] = serde_json::json!(["~/items/missing"]);
    std::fs::write(&draft, serde_json::to_vec(&extra).unwrap()).unwrap();
    let missing_child = dir.path().join("missing-child");
    assert!(freeze(&draft, &missing_child).is_err());
    assert!(!missing_child.exists());
    extra["adapter"]["inventory"]["entries"][0]["children"] = serde_json::json!([]);
    extra["adapter"]["inventory"]["entries"][1]["ownership_evidence"] = serde_json::json!("");
    std::fs::write(&draft, serde_json::to_vec(&extra).unwrap()).unwrap();
    let invalid_inventory = dir.path().join("invalid-inventory");
    assert!(freeze(&draft, &invalid_inventory).is_err());
    assert!(!invalid_inventory.exists());
    extra["adapter"]["inventory"]["entries"][1]["path"] = serde_json::json!("~/missing");
    std::fs::write(&draft, serde_json::to_vec(&extra).unwrap()).unwrap();
    let missing_path = dir.path().join("missing-path");
    assert!(freeze(&draft, &missing_path).is_err());
    assert!(!missing_path.exists());
    std::fs::write(&draft, serde_json::to_vec(&config).unwrap()).unwrap();
    let out2 = dir.path().join("out2");
    freeze(&draft, &out2).unwrap();
    assert_eq!(bytes, std::fs::read(out2).unwrap());
    assert!(freeze(&draft, &out).is_err());
    assert_eq!(bytes, std::fs::read(&out).unwrap());
    symlink("items", home.join("alias")).unwrap();
    config["adapter"]["inventory"]["entries"][1]["path"] = serde_json::json!("~/alias/file");
    std::fs::write(&draft, serde_json::to_vec(&config).unwrap()).unwrap();
    let escaped = dir.path().join("escaped");
    assert!(freeze(&draft, &escaped).is_err());
    assert!(!escaped.exists());
    config["adapter"]["inventory"]["entries"][1]["path"] = serde_json::json!("~/items/file");
    std::fs::write(&draft, serde_json::to_vec(&config).unwrap()).unwrap();
    symlink(&home, dir.path().join("output-alias")).unwrap();
    let escaped_out = dir.path().join("output-alias/frozen");
    assert!(freeze(&draft, &escaped_out).is_err());
    assert!(!home.join("frozen").exists());
    let mut invalid = config.clone();
    invalid["adapter"]["inventory"]["entries"][1]["kind"] = serde_json::json!("directory");
    std::fs::write(&draft, serde_json::to_vec(&invalid).unwrap()).unwrap();
    assert!(freeze(&draft, &escaped).is_err());
    assert!(!escaped.exists());
    invalid = config.clone();
    invalid["adapter"]["inventory"]["entries"][0]["kind"] = serde_json::json!("empty_directory");
    std::fs::write(&draft, serde_json::to_vec(&invalid).unwrap()).unwrap();
    assert!(freeze(&draft, &escaped).is_err());
    assert!(!escaped.exists());
    invalid = config.clone();
    invalid["adapter"]["identities"]["unknown"] = serde_json::json!({"device": 0, "inode": 0});
    std::fs::write(&draft, serde_json::to_vec(&invalid).unwrap()).unwrap();
    assert!(freeze(&draft, &escaped).is_err());
    assert!(!escaped.exists());
    invalid = result.clone();
    let key = invalid["adapter"]["identities"].as_object().unwrap().keys().next().unwrap().clone();
    invalid["adapter"]["identities"][key]["inode"] = serde_json::json!(0);
    std::fs::write(&draft, serde_json::to_vec(&invalid).unwrap()).unwrap();
    assert!(freeze(&draft, &escaped).is_err());
    assert!(!escaped.exists());
    config["adapter"]["inventory"]["entries"][0]["git_item"] = serde_json::json!("missing-clone");
    std::fs::write(&draft, serde_json::to_vec(&config).unwrap()).unwrap();
    let missing_clone = dir.path().join("missing-clone");
    assert!(freeze(&draft, &missing_clone).is_err());
    assert!(!missing_clone.exists());
    config["adapter"]["inventory"]["entries"][0]["git_item"] = serde_json::Value::Null;
    config["adapter"]["inventory"]["entries"][2]["symlink"] =
        serde_json::json!({"target":"wrong","link_identity":""});
    std::fs::write(&draft, serde_json::to_vec(&config).unwrap()).unwrap();
    let bad = dir.path().join("bad");
    assert!(freeze(&draft, &bad).is_err());
    assert!(!bad.exists());
}

#[test]
fn freezes_git_paths_under_home_and_checks_observed_oids() {
    use std::process::Command;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("owner");
    std::fs::create_dir(&home).unwrap();
    let run = |args: &[&str]| {
        let output = Command::new("git").env_clear().env("PATH", "/usr/bin:/bin")
            .env("HOME", &home).env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "test").env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "test").env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .args(args).current_dir(&home).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    std::fs::write(home.join("jobs"), b"{}").unwrap();
    run(&["init", "-q", "repo"]);
    run(&["-C", "repo", "commit", "--allow-empty", "-qm", "fixture"]);
    run(&["-C", "repo", "update-ref", "refs/cortex/test", "HEAD"]);
    run(&["-C", "repo", "worktree", "add", "--detach", "../tree"]);
    let oid = run(&["-C", "repo", "rev-parse", "HEAD"]);
    let entry = |path: &str, kind: &str, id: &str| serde_json::json!({
        "path":path,"kind":kind,"git_item":id,"ownership_evidence":"test",
        "users":[{"user":"test","evidence":"test"}],"expected_identity":"test",
        "delete_preconditions":"test","removal_step":"10","absence_check":"test"
    });
    let mut config = serde_json::json!({
        "retire":{"docker":"/synthetic/docker","git":"/synthetic/git","backup_dir":"backup","container":"old","volumes":["old"],"exec_user":"core","daemon_config":"config","thala_cli":"thala","core_bin":"core","repo_dir":"repo","preserve_dir":"/synthetic/preserve","stop_timeout_secs":1,"consumer_links":[]},
        "readback_samples":1,"instance":"test","systemctl":"/synthetic/systemctl","copy_roots":[],
        "adapter":{"home":home,"disable_inventory":{"schema_version":1,"entries":[],"protected_paths":[],"content_checks":[],"legacy_command_fragments":[],"migrated_since_unix":0,"cortex_command_marker":"cortex"},"probes":{},"authority_roots":[],"absent_roots":[],
        "inventory":{"schema_version":1,"entries":[entry("~/repo","directory","clone"),entry("~/tree","worktree","tree"),entry("refs/cortex/test","git_ref","ref")]},"identities":{},
        "git":{"schema_version":1,"refs":[{"id":"ref","common_dir":"~/repo/.git","repo_slug":"repo","ref_name":"refs/cortex/test","oid":"","evidence":"test"}],"worktrees":[{"id":"tree","common_dir":"~/repo/.git","path":"~/tree","metadata":"tree","head_oid":"","prunable":true,"evidence":"test"}],"clones":[{"id":"clone","path":"~/repo","common_dir":"~/repo/.git","jobs_path":"~/jobs","field":"worktree","value":"~/repo"}]},"restart_period_secs":1}
    });
    let draft = dir.path().join("draft");
    let out = dir.path().join("out");
    std::fs::write(&draft, serde_json::to_vec(&config).unwrap()).unwrap();
    fn snapshot(root: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        fn collect(root: &std::path::Path, path: &std::path::Path, result: &mut std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>) {
            for child in std::fs::read_dir(path).unwrap() {
                let child = child.unwrap().path();
                let relative = child.strip_prefix(root).unwrap().to_path_buf();
                let meta = std::fs::symlink_metadata(&child).unwrap();
                let value = if meta.is_symlink() {
                    std::fs::read_link(&child).unwrap().to_string_lossy().as_bytes().to_vec()
                } else if meta.is_dir() {
                    collect(root, &child, result);
                    Vec::new()
                } else {
                    std::fs::read(&child).unwrap()
                };
                result.insert(relative, value);
            }
        }
        let mut result = std::collections::BTreeMap::new();
        collect(root, root, &mut result);
        result
    }
    let before = snapshot(&home);
    let missing_git = dir.path().join("missing-git-output");
    assert!(super::cortex_freeze::freeze(&draft, &missing_git, Some(dir.path().as_os_str())).is_err());
    assert!(!missing_git.exists());
    freeze(&draft, &out).unwrap();
    assert_eq!(snapshot(&home), before);
    let result: serde_json::Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!(result["adapter"]["git"]["refs"][0]["oid"], oid);
    assert_eq!(result["adapter"]["git"]["worktrees"][0]["head_oid"], oid);
    let git = &result["adapter"]["git"];
    assert_eq!(git["refs"][0]["common_dir"], home.join("repo/.git").to_str().unwrap());
    assert_eq!(git["worktrees"][0]["common_dir"], home.join("repo/.git").to_str().unwrap());
    assert_eq!(git["worktrees"][0]["path"], home.join("tree").to_str().unwrap());
    assert_eq!(git["clones"][0]["path"], home.join("repo").to_str().unwrap());
    assert_eq!(git["clones"][0]["value"], git["clones"][0]["path"]);
    assert_eq!(git["clones"][0]["common_dir"], home.join("repo/.git").to_str().unwrap());
    assert_eq!(git["clones"][0]["jobs_path"], home.join("jobs").to_str().unwrap());
    std::os::unix::fs::symlink(home.join("repo/.git"), home.join("linked-git")).unwrap();
    for field in ["worktrees", "clones"] {
        for (name, path) in [("missing", "~/missing-git"), ("symlink", "~/linked-git")] {
            config["adapter"]["git"][field][0]["common_dir"] = serde_json::json!(path);
            std::fs::write(&draft, serde_json::to_vec(&config).unwrap()).unwrap();
            let rejected = dir.path().join(format!("bad-{field}-{name}"));
            assert!(freeze(&draft, &rejected).is_err(), "{field}: {name}");
            assert!(!rejected.exists());
        }
        config["adapter"]["git"][field][0]["common_dir"] = serde_json::json!("~/repo/.git");
    }
    for field in ["refs", "worktrees"] {
        let key = if field == "refs" { "oid" } else { "head_oid" };
        config["adapter"]["git"][field][0][key] = serde_json::json!("0000000000000000000000000000000000000000");
        std::fs::write(&draft, serde_json::to_vec(&config).unwrap()).unwrap();
        let rejected = dir.path().join(format!("bad-{field}"));
        assert!(freeze(&draft, &rejected).is_err());
        assert!(!rejected.exists());
        config["adapter"]["git"][field][0][key] = serde_json::json!("");
    }
}

#[test]
fn freeze_cli_requires_all_arguments() {
    use clap::Parser;
    use super::host::Cli;
    for args in [
        vec!["thala-installer", "freeze"],
        vec!["thala-installer", "freeze", "--legacy", "cortex", "--draft", "draft"],
        vec!["thala-installer", "freeze", "--legacy", "cortex", "--out", "out"],
        vec!["thala-installer", "freeze", "--draft", "draft", "--out", "out"],
        vec!["thala-installer", "freeze", "--legacy", "other", "--draft", "draft", "--out", "out"],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
    assert!(Cli::try_parse_from(["thala-installer", "freeze", "--legacy", "cortex", "--draft", "draft", "--out", "out"]).is_ok());
}

#[test]
fn freeze_binary_process() {
    use sha2::{Digest, Sha256};
    use std::process::Command;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("owner");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("item"), b"fixture").unwrap();
    let draft = dir.path().join("draft");
    let out = dir.path().join("frozen");
    let state = dir.path().join("state");
    let config = serde_json::json!({
        "retire":{"docker":"/synthetic/docker","git":"/synthetic/git","backup_dir":"backup","container":"old","volumes":["old"],"exec_user":"core","daemon_config":"config","thala_cli":"thala","core_bin":"core","repo_dir":"repo","preserve_dir":"/synthetic/preserve","stop_timeout_secs":1,"consumer_links":[]},
        "readback_samples":1,"instance":"test","systemctl":"/synthetic/systemctl","copy_roots":[],
        "adapter":{"home":home,"disable_inventory":{"schema_version":1,"entries":[],"protected_paths":[],"content_checks":[],"legacy_command_fragments":[],"migrated_since_unix":0,"cortex_command_marker":"cortex"},"probes":{},"authority_roots":[],"absent_roots":[],"inventory":{"schema_version":1,"entries":[{"path":"~/item","kind":"file","ownership_evidence":"test","users":[{"user":"test","evidence":"test"}],"expected_identity":"test","delete_preconditions":"test","removal_step":"10","absence_check":"test"}]},"identities":{},"git":{"schema_version":1,"refs":[],"worktrees":[],"clones":[]},"restart_period_secs":1}
    });
    std::fs::write(&draft, serde_json::to_vec(&config).unwrap()).unwrap();
    let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug");
    let status = Command::new(env!("CARGO")).args(["build", "--offline", "-p", "thala-daemon", "--features", "test-support", "--bin", "thala-installer"]).status().unwrap();
    assert!(status.success());
    let binary = target.join("thala-installer");
    let run = |args: &[&std::ffi::OsStr]| Command::new(&binary).env_clear().env("PATH", "/usr/bin:/bin").env("HOME", &home).env("THALA_INSTALLER_STATE", &state).args(args).output().unwrap();
    let missing = run(&["freeze".as_ref()]);
    assert!(!missing.status.success());
    assert!(!out.exists());
    let rejected = run(&["freeze".as_ref(), "--legacy".as_ref(), "cortex".as_ref(), "--draft".as_ref(), dir.path().join("missing").as_os_str(), "--out".as_ref(), out.as_os_str()]);
    assert!(!rejected.status.success());
    assert!(!out.exists());
    let success = run(&["freeze".as_ref(), "--legacy".as_ref(), "cortex".as_ref(), "--draft".as_ref(), draft.as_os_str(), "--out".as_ref(), out.as_os_str()]);
    assert!(success.status.success(), "{}", String::from_utf8_lossy(&success.stderr));
    let digest = format!("{:x}", Sha256::digest(std::fs::read(&out).unwrap()));
    assert_eq!(String::from_utf8(success.stdout).unwrap(), format!("FROZEN sha256={digest} path={}\n", out.display()));
    let restricted_out = dir.path().join("restricted");
    let restricted = Command::new("/bin/sh")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .arg("-c")
        .arg("umask 0200; exec \"$@\"")
        .arg("freeze-test")
        .arg(&binary)
        .args(["freeze", "--legacy", "cortex", "--draft"])
        .arg(&draft)
        .arg("--out")
        .arg(&restricted_out)
        .output()
        .unwrap();
    assert!(restricted.status.success(), "{}", String::from_utf8_lossy(&restricted.stderr));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(restricted_out).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!state.exists());
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), 1);
}
