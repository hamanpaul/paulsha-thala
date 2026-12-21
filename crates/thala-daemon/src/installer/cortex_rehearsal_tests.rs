//! Cortex 交接演練的隔離測試資料。
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Fixture {
    home: PathBuf,
    roots: [PathBuf; 2],
    external: PathBuf,
    retained: PathBuf,
    repo: PathBuf,
    removed_worktree: PathBuf,
    retained_worktree: PathBuf,
    marker: String,
    legacy_fragment: String,
}

fn git(home: &Path, repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn fixture(dir: &Path) -> Fixture {
    let home = dir.join("resident");
    let roots = [home.join(".cortex-a"), home.join(".cortex-b")];
    fs::create_dir_all(roots[0].join("nested/empty")).unwrap();
    fs::create_dir_all(roots[1].join("program-copy")).unwrap();
    fs::write(roots[0].join("nested/file"), b"listed").unwrap();
    fs::write(roots[1].join("program-copy/module"), b"listed").unwrap();
    let external = home.join("external");
    fs::write(&external, b"external").unwrap();
    symlink(&external, roots[0].join("link")).unwrap();
    let retained = home.join("retained");
    fs::write(&retained, b"retained").unwrap();
    let repo = home.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&home, &repo, &["init", "-q"]);
    fs::write(repo.join("tracked"), b"tracked").unwrap();
    git(&home, &repo, &["add", "tracked"]);
    git(&home, &repo, &["commit", "-qm", "fixture"]);
    git(&home, &repo, &["branch", "listed"]);
    git(&home, &repo, &["branch", "retained"]);
    git(&home, &repo, &["tag", "retained-tag"]);
    let removed_worktree = home.join("listed-worktree");
    let retained_worktree = home.join("retained-worktree");
    git(
        &home,
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            removed_worktree.to_str().unwrap(),
        ],
    );
    git(
        &home,
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            retained_worktree.to_str().unwrap(),
        ],
    );
    Fixture {
        home,
        roots,
        external,
        retained,
        repo,
        removed_worktree,
        retained_worktree,
        marker: super::host::nonce(),
        legacy_fragment: super::host::nonce(),
    }
}

#[test]
fn fixture_keeps_listed_and_retained_items_separate() {
    let dir = tempfile::tempdir().unwrap();
    let f = fixture(dir.path());
    use super::cortex_writers::WriterProbePort;
    let writer = Writer;
    assert!(writer.list_pids().unwrap().is_empty());
    assert!(writer.list_units(false).unwrap().is_empty());
    assert!(writer.list_units(true).unwrap().is_empty());
    assert_ne!(f.marker, f.legacy_fragment);
    for value in [&f.marker, &f.legacy_fragment] {
        assert!(value.len() >= 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
    assert!(f.roots.iter().all(|root| root.is_dir()));
    assert!(fs::symlink_metadata(f.roots[0].join("link"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_link(f.roots[0].join("link")).unwrap(), f.external);
    assert!(f.roots.iter().all(|root| !f.external.starts_with(root)));
    assert!(f.roots.iter().all(|root| !f.retained.starts_with(root)));
    assert!(f.roots[0].join("nested/empty").is_dir());
    assert_eq!(fs::read(f.roots[0].join("nested/file")).unwrap(), b"listed");
    assert_eq!(
        fs::read(f.roots[1].join("program-copy/module")).unwrap(),
        b"listed"
    );
    assert_eq!(fs::read(&f.external).unwrap(), b"external");
    assert_eq!(fs::read(&f.retained).unwrap(), b"retained");
    assert!(f.removed_worktree.join("tracked").exists());
    assert!(f.retained_worktree.join("tracked").exists());
    git(
        &f.home,
        &f.repo,
        &["show-ref", "--verify", "refs/heads/listed"],
    );
    git(
        &f.home,
        &f.repo,
        &["show-ref", "--verify", "refs/heads/retained"],
    );
    git(
        &f.home,
        &f.repo,
        &["show-ref", "--verify", "refs/tags/retained-tag"],
    );
}

// 演練只檢查合成資料，不能查詢主機上的 systemd 或程序。
struct Writer;

impl super::cortex_writers::WriterProbePort for Writer {
    fn inode_of(&self, _: &Path) -> Result<Option<u64>, String> {
        Ok(None)
    }
    fn proc_locks(&self) -> Result<String, String> {
        Ok(String::new())
    }
    fn list_pids(&self) -> Result<Vec<u32>, String> {
        Ok(vec![])
    }
    fn cmdline(&self, _: u32) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn list_units(&self, _: bool) -> Result<String, String> {
        Ok(String::new())
    }
}
