//! `thala-m5-fake-freeze` command line: usage, environment and config refusals, and one bundle
//! from a temporary managed repo (WP17-15, r19 ruling 4(a)).

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_thala-m5-fake-freeze");
const STAMP: &str = "20261029T000000Z";

struct Site {
    root: PathBuf,
    repo: PathBuf,
    config: PathBuf,
    tree: String,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn git(site_root: &Path, repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", site_root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", site_root.join("empty.gitconfig"))
        .env("GIT_AUTHOR_NAME", "Test Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .output()
        .expect("run git");
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn site(name: &str) -> Site {
    let root = std::env::temp_dir().join(format!(
        "thala-m5-fake-freeze-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(root.join("empty.gitconfig"), "").unwrap();
    git(&root, &repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("input.txt"), "fake freeze fixture\n").unwrap();
    git(&root, &repo, &["add", "input.txt"]);
    git(&root, &repo, &["commit", "-q", "-m", "base"]);
    let tip = git(&root, &repo, &["rev-parse", "HEAD"]);
    for branch in ["refs/heads/m5-trial", "refs/heads/m5-inject"] {
        git(&root, &repo, &["update-ref", branch, &tip]);
    }
    let tree = git(&root, &repo, &["rev-parse", "HEAD^{tree}"]);
    let config = root.join("daemon.json");
    std::fs::write(
        &config,
        // R105-F10：daemon 的 tier 表必須與 fixture 量測名單同源（J14 精確比對）。
        json!({"capability_tiers": fixture_tier_set()}).to_string(),
    )
    .unwrap();
    Site {
        root,
        repo,
        config,
        tree,
    }
}

fn fixture_tier_set() -> Value {
    let template: Value = serde_json::from_slice(
        &std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docker/tests/fixtures/m5-fault-gate/freeze-template.json"),
        )
        .unwrap(),
    )
    .unwrap();
    template["measurement_input"]["tier_set"].clone()
}

fn templates() -> Vec<u8> {
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/tests/fixtures/m5-fault-gate");
    let read = |name: &str| -> Value {
        serde_json::from_slice(&std::fs::read(fixtures.join(name)).unwrap()).unwrap()
    };
    serde_json::to_vec(&json!({
        "freeze": read("freeze-template.json"),
        "price_table": read("price-table.json"),
        "signoffs": read("signoffs.json"),
    }))
    .unwrap()
}

fn run(site: &Site, args: &[&str], source_tree: Option<&str>, stdin: &[u8]) -> Output {
    let mut command = Command::new(BIN);
    command
        .args(args)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &site.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(tree) = source_tree {
        command.env("THALA_BUILD_SOURCE_TREE", tree);
    }
    let mut child = command.spawn().expect("spawn generator");
    let mut child_stdin = child.stdin.take().unwrap();
    if !stdin.is_empty() {
        match child_stdin.write_all(stdin) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::BrokenPipe => {}
            Err(error) => panic!("write generator stdin: {error}"),
        }
    }
    drop(child_stdin);
    child.wait_with_output().unwrap()
}

fn full_args(site: &Site) -> Vec<String> {
    vec![
        "--repo-dir".into(),
        site.repo.to_string_lossy().into_owned(),
        "--config".into(),
        site.config.to_string_lossy().into_owned(),
        "--preflight-stamp".into(),
        STAMP.into(),
    ]
}

#[test]
fn m5_fake_freeze_cli_writes_bundle_for_the_container_tip() {
    let site = site("ok");
    let args = full_args(&site);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run(&site, &args, Some(&site.tree), &templates());
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let bundle: Value = serde_json::from_slice(&output.stdout).unwrap();
    let tip = git(&site.root, &site.repo, &["rev-parse", "HEAD"]);
    assert_eq!(bundle["freeze.json"]["base_commit"], json!(tip));
    assert_eq!(
        bundle["freeze.json"]["tier_set_revision"],
        json!("m5-owner-63")
    );
    assert_eq!(
        bundle[format!("preflight-{STAMP}.json").as_str()]["ready"],
        json!(true)
    );
    assert_eq!(
        bundle["fake-bundle.json"]["generator"],
        json!("thala-m5-fake-freeze")
    );
}

#[test]
fn m5_fake_freeze_cli_refuses_usage_environment_and_config_gaps() {
    let site = site("refused");
    let args = full_args(&site);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    for usage in [
        &args[..4],
        &[args.as_slice(), &["--extra"]].concat()[..],
        &[args.as_slice(), &["--config", "again"]].concat()[..],
    ] {
        let output = run(&site, usage, Some(&site.tree), &templates());
        assert_eq!(output.status.code(), Some(2), "{usage:?}");
        assert!(output.stdout.is_empty());
    }
    for (tree, stdin) in [
        (None, templates()),
        (Some("unknown"), templates()),
        (Some(site.tree.as_str()), b"not json".to_vec()),
        (Some(site.tree.as_str()), b"{}".to_vec()),
    ] {
        let output = run(&site, &args, tree, &stdin);
        assert_eq!(output.status.code(), Some(3), "{tree:?}");
        assert!(output.stdout.is_empty());
    }
    std::fs::write(&site.config, "{}").unwrap();
    let output = run(&site, &args, Some(&site.tree), &templates());
    assert_eq!(output.status.code(), Some(3));
    std::fs::remove_file(&site.config).unwrap();
    let output = run(&site, &args, Some(&site.tree), &templates());
    assert_eq!(output.status.code(), Some(4));
    assert!(output.stdout.is_empty());
}
