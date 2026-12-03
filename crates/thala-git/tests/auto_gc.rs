#[path = "../src/git_env.rs"]
mod git_env;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn git(repo: &Path, args: &[&str], input: Option<&[u8]>) -> std::process::Output {
    let mut command = Command::new("git");
    git_env::remove_inherited_git_state(&mut command);
    command
        .current_dir(repo)
        .args(args)
        .env("HOME", repo)
        .env("XDG_CONFIG_HOME", repo.join("xdg"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", repo.join("empty-config"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    if let Some(input) = input {
        child.stdin.take().unwrap().write_all(input).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn setup(repo: &Path) {
    git(repo, &["init", "-q"], None);
    git(repo, &["config", "user.name", "test"], None);
    git(
        repo,
        &["config", "user.email", "test@example.invalid"],
        None,
    );
    git(repo, &["config", "gc.autoDetach", "false"], None);
    for n in 0..51 {
        let content = format!("object {n}");
        let hash = git(
            repo,
            &["hash-object", "-w", "--stdin"],
            Some(content.as_bytes()),
        );
        git(
            repo,
            &[
                "pack-objects",
                "--quiet",
                &format!(".git/objects/pack/pack-{n}"),
            ],
            Some(&hash.stdout),
        );
    }
}

#[test]
fn auto_gc_is_disabled_for_thala_but_runs_in_control() {
    for isolated in [false, true] {
        let root = tempfile::tempdir().unwrap();
        setup(root.path());
        let args = ["commit", "--allow-empty", "-m", "test"];
        if isolated {
            let (mut cmd, _config) =
                git_env::isolated_git_command("git", root.path(), args, &[]).unwrap();
            let output = cmd.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        } else {
            git(root.path(), &args, None);
        }
        let packs = root.path().join(".git/objects/info/packs");
        assert_eq!(
            packs.exists(),
            !isolated,
            "control must trigger gc; Thala must not"
        );
    }
}

#[test]
fn isolated_git_overrides_repository_maintenance_configuration() {
    let root = tempfile::tempdir().unwrap();
    git(root.path(), &["init", "-q"], None);
    for (key, value, expected) in [
        ("gc.auto", "6700", "0"),
        ("maintenance.auto", "true", "false"),
    ] {
        git(root.path(), &["config", key, value], None);
        let (mut command, _config) =
            git_env::isolated_git_command("git", root.path(), ["config", "--get", key], &[])
                .unwrap();
        let output = command.output().unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
    }
}
