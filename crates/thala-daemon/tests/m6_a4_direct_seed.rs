#![cfg(unix)]
#[path = "support/direct_ctl.rs"]
mod direct_ctl;

use direct_ctl::Fixture;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
fn config(f: &Fixture, dest: &Path) {
    fs::write(
        f.tmp.path().join("daemon.json"),
        format!(
            "{{\"repo_dir\":{},\"core_uid\":null}}",
            serde_json::to_string(dest.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();
}
fn source(f: &Fixture) -> std::path::PathBuf {
    let src = f.tmp.path().join("source");
    fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q"]);
    git(
        &src,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "initial",
        ],
    );
    src
}
fn run(f: &Fixture, src: &Path, extra: &[&str]) -> std::process::Output {
    let mut args = vec!["seed-repo", src.to_str().unwrap()];
    args.extend_from_slice(extra);
    f.run(&args)
}
#[test]
fn direct_seed_sources_and_refusals() {
    let f = Fixture::new();
    assert!(direct_ctl::ctl("invalid", &["--help"])
        .status
        .code()
        .is_some());
    assert!(f.calls().is_empty());
    let src = source(&f);
    let bundle = f.tmp.path().join("source.bundle");
    git(
        &src,
        &["bundle", "create", bundle.to_str().unwrap(), "HEAD"],
    );
    let dest = f.tmp.path().join("nested/repo");
    config(&f, &dest);
    let out = run(&f, &bundle, &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("CLONED"));
    assert_eq!(git(&dest, &["config", "--get", "gc.auto"]), "0");
    assert_eq!(
        git(&dest, &["config", "--get", "maintenance.auto"]),
        "false"
    );
    let find = Command::new("find")
        .arg(dest.join(".git/objects"))
        .args(["-type", "f", "!", "-perm", "0444"])
        .output()
        .unwrap();
    assert!(find.stdout.is_empty());
    println!("gc.auto: {}", git(&dest, &["config", "--get", "gc.auto"]));
    println!(
        "非 0444 的 objects 一般檔：{}",
        String::from_utf8_lossy(&find.stdout)
    );
    assert_eq!(
        fs::metadata(dest.join(".git/config"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o644
    );
    assert_eq!(
        fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert!(!f.tmp.path().join("docker").exists());
    git(&dest, &["config", "gc.auto", "1"]);
    git(&dest, &["config", "maintenance.auto", "true"]);
    assert!(String::from_utf8_lossy(&run(&f, &bundle, &["--if-same"]).stdout).contains("SAME"));
    assert_eq!(git(&dest, &["config", "--get", "gc.auto"]), "0");
    assert_eq!(
        git(&dest, &["config", "--get", "maintenance.auto"]),
        "false"
    );
    assert_eq!(run(&f, &bundle, &[]).status.code(), Some(3));
    git(
        &src,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "next",
        ],
    );
    let out = run(&f, &src, &["--if-same"]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let second = f.tmp.path().join("second");
    config(&f, &second);
    assert!(run(&f, &src, &[]).status.success());
    let link = f.tmp.path().join("link");
    symlink(f.tmp.path(), &link).unwrap();
    config(&f, &link.join("unsafe"));
    assert_eq!(run(&f, &src, &[]).status.code(), Some(3));
    assert!(!f.tmp.path().join("unsafe").exists());
    config(&f, &f.tmp.path().join("nested/../unsafe"));
    assert_eq!(run(&f, &src, &[]).status.code(), Some(3));
    assert!(!f.tmp.path().join("unsafe").exists());
    config(&f, Path::new("relative"));
    assert_eq!(run(&f, &src, &[]).status.code(), Some(3));
}

#[test]
fn container_receives_shared_python_on_stdin() {
    let f = Fixture::new();
    let root = f.tmp.path();
    fs::create_dir(root.join("config")).unwrap();
    direct_ctl::executable(&root.join("fakebin/docker"), &format!("#!/bin/sh\ncase \"$1\" in volume) exit 0;; run) printf '%s\\n' \"$@\" > '{0}/args'; cat > '{0}/stdin'; echo 'repo=/git/repo CLONED';; esac\n", root.display()));
    let out = f
        .command(&["seed-repo", "https://example.invalid/repo", "--if-same"])
        .env("THALA_DEPLOYMENT", "container")
        .env("THALA_IMAGE", "test-image")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        fs::read(root.join("stdin")).unwrap(),
        fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/container/thala-ctl.d/seed-repo.py"
        ))
        .unwrap()
    );
    let args = fs::read_to_string(root.join("args")).unwrap();
    assert!(args.contains("test-image\n-\n1\n0\nhttps://example.invalid/repo\n"));
    assert!(args.contains("type=volume,src=thala-git,dst=/git"));
}

fn commit(dir: &Path, message: &str) {
    git(
        dir,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            message,
        ],
    );
}

#[test]
fn seed_creates_local_branches_for_every_source_branch() {
    let f = Fixture::new();
    let src = f.tmp.path().join("multi-src");
    fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "dev"]);
    commit(&src, "base");
    git(&src, &["branch", "main"]);
    git(&src, &["checkout", "-q", "main"]);
    commit(&src, "main-only");
    git(&src, &["checkout", "-q", "dev"]);
    let dev = git(&src, &["rev-parse", "dev"]);
    let main = git(&src, &["rev-parse", "main"]);
    assert_ne!(dev, main);
    let bundle = f.tmp.path().join("multi.bundle");
    git(
        &src,
        &[
            "bundle",
            "create",
            bundle.to_str().unwrap(),
            "HEAD",
            "dev",
            "main",
        ],
    );
    let dest = f.tmp.path().join("multi-dest");
    config(&f, &dest);
    let out = run(&f, &bundle, &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(git(&dest, &["rev-parse", "refs/heads/dev"]), dev);
    assert_eq!(git(&dest, &["rev-parse", "refs/heads/main"]), main);
    assert_eq!(git(&dest, &["symbolic-ref", "--short", "HEAD"]), "dev");
    assert_eq!(git(&dest, &["rev-parse", "HEAD"]), dev);
    let heads = git(
        &dest,
        &["for-each-ref", "--format=%(refname)", "refs/heads"],
    );
    assert_eq!(heads, "refs/heads/dev\nrefs/heads/main");

    // --if-same 重跑不新增或移動分支。
    git(&dest, &["update-ref", "-d", "refs/heads/main"]);
    let out = run(&f, &bundle, &["--if-same"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("SAME"));
    let heads = git(
        &dest,
        &["for-each-ref", "--format=%(refname)", "refs/heads"],
    );
    assert_eq!(heads, "refs/heads/dev");
}

#[test]
fn seed_with_head_and_single_branch_keeps_only_head_branch() {
    let f = Fixture::new();
    let src = source(&f);
    let branch = git(&src, &["symbolic-ref", "--short", "HEAD"]);
    let bundle = f.tmp.path().join("single.bundle");
    git(
        &src,
        &[
            "bundle",
            "create",
            bundle.to_str().unwrap(),
            "HEAD",
            &branch,
        ],
    );
    let dest = f.tmp.path().join("single-dest");
    config(&f, &dest);
    assert!(run(&f, &bundle, &[]).status.success());
    let heads = git(
        &dest,
        &["for-each-ref", "--format=%(refname)", "refs/heads"],
    );
    assert_eq!(heads, format!("refs/heads/{branch}"));
    assert_eq!(
        git(&dest, &["rev-parse", "HEAD"]),
        git(&src, &["rev-parse", "HEAD"])
    );
}
