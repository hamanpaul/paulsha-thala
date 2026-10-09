use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::cli::GitCli;
use thala_domain::ids::{CommitId, TreeId};

#[derive(Debug)]
pub struct RepoFixture {
    pub dir: TempDir,
    pub cli: GitCli,
}

impl RepoFixture {
    pub fn init(autocrlf: bool) -> RepoFixture {
        let dir = tempfile::tempdir().expect("create git fixture temp directory");
        let global_dir = tempfile::tempdir().expect("create git config temp directory");
        let git_bin = std::env::var_os("THALA_GIT_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("git"));
        let global = global_dir.path().join("empty-global-config");
        fs::write(&global, []).expect("write empty global git config");
        run_git(
            &git_bin,
            dir.path(),
            &global,
            &[
                OsString::from("-c"),
                OsString::from("init.defaultBranch=main"),
                OsString::from("init"),
            ],
            &[],
        );
        configure_repo(&git_bin, dir.path(), &global, autocrlf);
        fs::write(
            dir.path().join(".gitattributes"),
            b"* text=auto\n*.bin -text\n",
        )
        .expect("write fixed fixture attributes");
        run_git(
            &git_bin,
            dir.path(),
            &global,
            &[
                OsString::from("add"),
                OsString::from("--"),
                OsString::from(".gitattributes"),
            ],
            &[],
        );
        run_git(
            &git_bin,
            dir.path(),
            &global,
            &[
                OsString::from("commit"),
                OsString::from("--allow-empty"),
                OsString::from("-m"),
                OsString::from("fixture attributes"),
            ],
            &fixture_identity_env(),
        );
        let cli = GitCli::open(dir.path()).expect("open git fixture");
        RepoFixture { dir, cli }
    }

    pub fn commit_file(&self, path: &str, bytes: &[u8], message: &str) -> CommitId {
        let path_buf = PathBuf::from(path);
        let absolute_path = if path_buf.is_absolute() {
            path_buf
        } else {
            self.dir.path().join(&path_buf)
        };
        if let Some(parent) = absolute_path.parent() {
            fs::create_dir_all(parent).expect("create fixture file parent directory");
        }
        fs::write(&absolute_path, bytes).expect("write fixture file");
        self.run([
            OsString::from("add"),
            OsString::from("--"),
            path.replace('\\', "/").into(),
        ]);
        self.run([
            OsString::from("commit"),
            OsString::from("--allow-empty"),
            OsString::from("-m"),
            message.into(),
        ]);
        let output = self.run([OsString::from("rev-parse"), OsString::from("HEAD")]);
        CommitId::from(
            String::from_utf8(output.stdout)
                .expect("fixture commit id is UTF-8")
                .trim()
                .to_owned(),
        )
    }

    pub fn branch(&self, name: &str, at: &CommitId) {
        self.run([
            OsString::from("update-ref"),
            OsString::from(format!("refs/heads/{name}")),
            at.as_ref().into(),
        ]);
    }

    pub fn gc_prune_now(&self) {
        self.run([
            OsString::from("reflog"),
            OsString::from("expire"),
            OsString::from("--expire=now"),
            OsString::from("--expire-unreachable=now"),
            OsString::from("--all"),
        ]);
        self.run([
            OsString::from("-c"),
            OsString::from("gc.reflogExpire=now"),
            OsString::from("-c"),
            OsString::from("gc.reflogExpireUnreachable=now"),
            OsString::from("gc"),
            OsString::from("--prune=now"),
        ]);
    }

    pub fn tree_readable(&self, tree: &TreeId) -> bool {
        let tree_expr = format!("{}^{{tree}}", tree.as_ref());
        if !self
            .cli
            .run_raw([
                OsString::from("cat-file"),
                OsString::from("-e"),
                tree_expr.into(),
            ])
            .is_ok_and(|output| output.status.success())
        {
            return false;
        }
        let output = match self.cli.run_raw([
            OsString::from("ls-tree"),
            OsString::from("-r"),
            OsString::from("-z"),
            OsString::from("--full-tree"),
            tree.as_ref().into(),
        ]) {
            Ok(output) if output.status.success() => output,
            _ => return false,
        };
        for record in output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|item| !item.is_empty())
        {
            let Some((metadata, _path)) = split_once_byte(record, b'\t') else {
                return false;
            };
            let Some(oid) = metadata.split(|byte| *byte == b' ').nth(2) else {
                return false;
            };
            let Ok(oid) = std::str::from_utf8(oid) else {
                return false;
            };
            match self.cli.run_raw([
                OsString::from("cat-file"),
                OsString::from("-e"),
                OsString::from(oid),
            ]) {
                Ok(output) if output.status.success() => {}
                _ => return false,
            }
        }
        true
    }

    pub fn clone_shallow(&self) -> RepoFixture {
        let dir = tempfile::tempdir().expect("create shallow clone directory");
        let global_dir = tempfile::tempdir().expect("create shallow clone config directory");
        let global = global_dir.path().join("empty-global-config");
        fs::write(&global, []).expect("write empty global git config");
        let git_bin = self.cli.git_bin.clone();
        let mut source_path = self.dir.path().to_string_lossy().replace('\\', "/");
        if cfg!(windows) && !source_path.starts_with('/') {
            source_path.insert(0, '/');
        }
        let source_url = format!("file://{source_path}");
        let autocrlf = self
            .cli
            .run([
                OsString::from("config"),
                OsString::from("--get"),
                OsString::from("core.autocrlf"),
            ])
            .ok()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .unwrap_or_else(|| "false".into());
        run_git(
            &git_bin,
            dir.path(),
            &global,
            &[
                OsString::from("-c"),
                OsString::from(format!("core.autocrlf={autocrlf}")),
                OsString::from("clone"),
                OsString::from("--depth"),
                OsString::from("1"),
                OsString::from("--branch"),
                OsString::from("main"),
                OsString::from(source_url),
                dir.path().as_os_str().to_os_string(),
            ],
            &[],
        );
        configure_repo(&git_bin, dir.path(), &global, autocrlf == "true");
        let cli = GitCli::open(dir.path()).expect("open shallow git clone");
        RepoFixture { dir, cli }
    }

    fn run<I, S>(&self, args: I) -> std::process::Output
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let output = self
            .cli
            .run_raw_with_env(args, &fixture_identity_env())
            .expect("run fixture git command");
        assert!(
            output.status.success(),
            "git fixture command failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }
}

fn configure_repo(git_bin: &Path, repo: &Path, global: &Path, autocrlf: bool) {
    let autocrlf = if autocrlf { "true" } else { "false" };
    for (key, value) in [
        ("user.name", "thala"),
        ("user.email", "thala@example.invalid"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", autocrlf),
    ] {
        run_git(
            git_bin,
            repo,
            global,
            &[
                OsString::from("config"),
                OsString::from(key),
                OsString::from(value),
            ],
            &[],
        );
    }
}

fn run_git(
    git_bin: &Path,
    repo: &Path,
    global: &Path,
    args: &[OsString],
    extra_env: &[(&str, OsString)],
) -> std::process::Output {
    let mut command = std::process::Command::new(git_bin);
    command
        .current_dir(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", global)
        .env("HOME", repo)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0");
    for (key, value) in extra_env {
        command.env(key, value);
    }
    let output = command.output().expect("spawn fixture git command");
    assert!(
        output.status.success(),
        "git fixture command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn fixture_identity_env() -> [(&'static str, OsString); 6] {
    [
        ("GIT_AUTHOR_NAME", "thala".into()),
        ("GIT_AUTHOR_EMAIL", "thala@example.invalid".into()),
        ("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z".into()),
        ("GIT_COMMITTER_NAME", "thala".into()),
        ("GIT_COMMITTER_EMAIL", "thala@example.invalid".into()),
        ("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z".into()),
    ]
}

fn split_once_byte(bytes: &[u8], delimiter: u8) -> Option<(&[u8], &[u8])> {
    let index = bytes.iter().position(|byte| *byte == delimiter)?;
    Some((&bytes[..index], &bytes[index + 1..]))
}
