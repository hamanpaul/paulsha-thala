use std::path::Path;
use std::process::Stdio;

use thala_domain::ids::CommitId;

use crate::cli::{isolated_git_command, GitCli, GitCliError};
use crate::identity::output_text;

impl GitCli {
    /// 未指定時只取 HEAD 直接指向的本機分支，避免跟隨其他 symbolic ref。
    pub fn sync_target_branch(&self, requested: Option<&str>) -> Result<String, GitCliError> {
        let invalid = || GitCliError::Parse("同步目標須為合法的分支短名".into());
        let head;
        let branch = match requested {
            Some(name) => name,
            None => {
                let output = self.run_raw(["symbolic-ref", "--no-recurse", "--quiet", "HEAD"])?;
                if !output.status.success() {
                    return Err(GitCliError::Unavailable(
                        "無法從 HEAD 取得分支，請指定目標分支".into(),
                    ));
                }
                head = output_text(output.stdout, "symbolic-ref HEAD")?;
                head.trim_end_matches('\n')
                    .strip_prefix("refs/heads/")
                    .ok_or_else(invalid)?
            }
        };
        // --branch 會展開 @{-1}，故以完整 ref 檢查字面值。
        if branch.starts_with('-')
            || branch.starts_with("refs/")
            || matches!(branch, "HEAD" | "@")
            || !self
                .run_raw(["check-ref-format", &format!("refs/heads/{branch}")])?
                .status
                .success()
        {
            return Err(invalid());
        }
        Ok(branch.to_owned())
    }

    /// 僅匯入物件。先取得上游指定分支的完整物件名，再按該值抓取，
    /// 即使中斷也不會留下暫存 ref、reflog 或改寫 FETCH_HEAD。
    pub fn fetch_target(
        &self,
        branch: &str,
        source: Option<&str>,
    ) -> Result<CommitId, GitCliError> {
        let reference = format!("refs/heads/{}", self.sync_target_branch(Some(branch))?);
        let name = source.unwrap_or("origin");
        if name.trim().is_empty() || name.starts_with('-') || name.contains(['\n', '\r', '\0']) {
            return Err(GitCliError::Parse("請指定有效的同步來源".into()));
        }
        // 快轉判斷與後續 job 必須看見相同的原始歷史。
        let grafts = self.run(["rev-parse", "--git-path", "info/grafts"])?;
        let path = output_text(grafts.stdout, "info/grafts")?;
        if std::env::var_os("GIT_GRAFT_FILE").is_some()
            || std::env::var_os("GIT_SHALLOW_FILE").is_some()
            || !self.for_each_ref("refs/replace/")?.is_empty()
            || self
                .repo_dir
                .join(path.trim_end_matches('\n'))
                .try_exists()
                .map_err(|e| GitCliError::Unavailable(e.to_string()))?
        {
            return Err(GitCliError::Unavailable(
                "Git 設定或替換物件會改寫歷史，無法確認快轉".into(),
            ));
        }

        // 先以呼叫者的工作目錄解析路徑。命名 remote 只取 URL，不套用其 refspec。
        let source =
            if let Some(path) = source.and_then(|value| Path::new(value).canonicalize().ok()) {
                path.into_os_string()
            } else if name.contains(':') {
                name.into()
            } else {
                let url = self
                    .run(["remote", "get-url", "--", name])
                    .map_err(|_| GitCliError::Unavailable("找不到同步來源".into()))?;
                output_text(url.stdout, "remote get-url")?
                    .trim_end_matches('\n')
                    .into()
            };
        let name = source.to_string_lossy();
        let remote = name.contains(':') && !name.starts_with("file:") && !name.starts_with('/');
        let transfer = |args: &[&str], want: &str| -> Result<Vec<u8>, GitCliError> {
            let failure = || GitCliError::Command {
                command: args[0].into(),
                stderr: "無法取得上游分支，請檢查來源、分支與存取權限".into(),
            };
            let (mut command, _config) =
                isolated_git_command(&self.git_bin, &self.repo_dir, args, &[])
                    .map_err(|_| failure())?;
            if remote {
                // 僅連線時沿用操作人的 Git 設定與 credential helper。
                for key in [
                    "HOME",
                    "XDG_CONFIG_HOME",
                    "GIT_CONFIG_GLOBAL",
                    "GIT_CONFIG_NOSYSTEM",
                ] {
                    if let Some(value) = std::env::var_os(key) {
                        command.env(key, value);
                    } else {
                        command.env_remove(key);
                    }
                }
            }
            for (key, _) in std::env::vars_os() {
                if key.as_encoded_bytes().starts_with(b"GIT_TRACE") {
                    command.env_remove(key);
                }
            }
            // Git 的參數與錯誤輸出可能含憑證，兩者都不帶入錯誤訊息。
            let output = command
                .env("GIT_ALLOW_PROTOCOL", "file:git:ssh:http:https")
                .env("GIT_NO_REPLACE_OBJECTS", "1")
                .args(["--"])
                .arg(&source)
                .arg(want)
                .stderr(Stdio::null())
                .output()
                .map_err(|_| failure())?;
            if !output.status.success() {
                return Err(failure());
            }
            Ok(output.stdout)
        };
        // ls-remote 也會比對 ref 尾段，必須再核對完整名稱。
        let listing = transfer(&["ls-remote", "--refs"], &reference)?;
        let listing = output_text(listing, "ls-remote")?;
        let mut matches = listing
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(_, name)| *name == reference);
        let Some((oid, _)) = matches.next() else {
            return Err(GitCliError::Unavailable(format!("上游沒有 {reference}")));
        };
        if matches.next().is_some()
            || !matches!(oid.len(), 40 | 64)
            || !oid.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(GitCliError::Parse("上游分支的物件名無效或不唯一".into()));
        }
        transfer(
            &[
                "fetch",
                "--refmap=",
                "--no-write-fetch-head",
                "--no-tags",
                "--no-prune",
                "--no-recurse-submodules",
                "--no-write-commit-graph",
                "--no-auto-maintenance",
            ],
            oid,
        )?;
        let commit = CommitId::from(oid);
        if !self.commit_object_exists(&commit)? {
            return Err(GitCliError::Unavailable("上游 commit 不存在".into()));
        }
        Ok(commit)
    }

    /// 只在拒絕快轉時統計兩端各自多出的提交。
    pub fn target_difference(
        &self,
        old: &CommitId,
        new: &CommitId,
    ) -> Result<(u64, u64), GitCliError> {
        let range = format!("{old}...{new}");
        let output = self.run([
            "rev-list",
            "--left-right",
            "--count",
            "--end-of-options",
            &range,
        ])?;
        let counts = output_text(output.stdout, "rev-list")?;
        counts
            .trim()
            .split_once('\t')
            .and_then(|(left, right)| Some((left.parse().ok()?, right.parse().ok()?)))
            .ok_or_else(|| GitCliError::Parse("無法判讀分支差異".into()))
    }

    pub fn fsck_target(&self) -> Result<(), GitCliError> {
        self.run(["fsck", "--full", "--no-dangling"]).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use crate::fixture::RepoFixture;
    use std::fs;

    #[test]
    fn branch_requires_literal_short_name_or_symbolic_head() {
        let repo = RepoFixture::init(false);
        let git = &repo.cli;
        assert_eq!(git.sync_target_branch(None).unwrap(), "main");
        git.run(["switch", "-c", "topic/test"]).unwrap();
        assert_eq!(git.sync_target_branch(None).unwrap(), "topic/test");
        for name in [
            "",
            "HEAD",
            "refs/heads/main",
            "@{-1}",
            "-x",
            "a..b",
            "a:b",
            "*",
        ] {
            assert!(git.sync_target_branch(Some(name)).is_err(), "{name}");
        }
        git.run(["switch", "--detach"]).unwrap();
        assert!(git.sync_target_branch(None).is_err());
        assert_eq!(git.sync_target_branch(Some("main")).unwrap(), "main");
    }

    #[test]
    fn fetch_only_imports_objects_for_local_bundle_url_and_named_remote() {
        let upstream = RepoFixture::init(false);
        let tip = upstream.commit_file("new", b"new", "new");
        upstream.cli.run(["tag", "tagged"]).unwrap();
        upstream
            .cli
            .run(["bundle", "create", "sync.bundle", "--all"])
            .unwrap();
        let path = upstream.dir.path().to_str().unwrap();
        for source in [
            path.to_owned(),
            format!("{path}/sync.bundle"),
            format!("file://{path}"),
            "origin".into(),
        ] {
            let repo = RepoFixture::init(false);
            let git = &repo.cli;
            git.run(["remote", "add", "origin", path]).unwrap();
            git.run([
                "config",
                "remote.origin.fetch",
                "+refs/heads/*:refs/heads/*",
            ])
            .unwrap();
            git.run(["config", "fetch.prune", "true"]).unwrap();
            git.run(["config", "core.logAllRefUpdates", "always"])
                .unwrap();
            let dir = repo.dir.path().join(".git");
            fs::write(dir.join("FETCH_HEAD"), "existing").unwrap();
            let config = fs::read(dir.join("config")).unwrap();
            let refs = git.for_each_ref("").unwrap();
            let logs = git.run(["reflog", "show", "--all"]).unwrap().stdout;
            assert!(!git.commit_object_exists(&tip).unwrap());
            for _ in 0..2 {
                assert_eq!(git.fetch_target("main", Some(&source)).unwrap(), tip);
                assert_eq!(git.for_each_ref("").unwrap(), refs);
                assert_eq!(git.run(["reflog", "show", "--all"]).unwrap().stdout, logs);
                assert_eq!(fs::read(dir.join("config")).unwrap(), config);
                assert_eq!(fs::read(dir.join("FETCH_HEAD")).unwrap(), b"existing");
            }
            assert_eq!(git.read_blob_at(&tip, "new").unwrap().unwrap(), b"new");
        }
    }

    #[test]
    fn caller_paths_and_remote_config_use_an_isolated_test_home() {
        // 在獨立子程序模擬操作人的 HOME、工作目錄與殘留的 Git 環境。
        if let Ok(oid) = std::env::var("THALA_TEST_SYNC_OID") {
            for source in ["relative", "https://upstream.invalid/repo"] {
                let repo = RepoFixture::init(false);
                let tip = repo.cli.fetch_target("main", Some(source)).unwrap();
                assert_eq!(tip.as_ref(), oid);
                assert!(repo.cli.commit_object_exists(&tip).unwrap());
            }
            return;
        }

        let upstream = RepoFixture::init(false);
        let tip = upstream.commit_file("remote", b"remote", "remote");
        let home = tempfile::tempdir().unwrap();
        let path = upstream.dir.path();
        std::os::unix::fs::symlink(path, home.path().join("relative")).unwrap();
        fs::write(
            home.path().join(".gitconfig"),
            format!(
                "[url \"file://{}\"]\n\tinsteadOf = https://upstream.invalid/repo\n",
                path.display()
            ),
        )
        .unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "sync_target::tests::caller_paths_and_remote_config_use_an_isolated_test_home",
            ])
            .current_dir(home.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", home.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_DIR", home.path().join("absent"))
            .env("GIT_OBJECT_DIRECTORY", home.path().join("absent"))
            .env("THALA_TEST_SYNC_OID", tip.as_ref())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn rejects_false_branch_history_override_and_unsafe_source() {
        let upstream = RepoFixture::init(false);
        upstream.cli.run(["tag", "refs/heads/fake"]).unwrap();
        let repo = RepoFixture::init(false);
        let git = &repo.cli;
        let source = upstream.dir.path().to_str().unwrap();
        assert!(git.fetch_target("fake", Some(source)).is_err());
        for invalid in ["", "--all", "file:///missing/synthetic-secret"] {
            let err = git.fetch_target("main", Some(invalid)).unwrap_err();
            assert!(!format!("{err:?}").contains("synthetic-secret"));
        }
        repo.commit_file("next", b"next", "next");
        git.run(["replace", "HEAD", "HEAD^"]).unwrap();
        assert!(git.fetch_target("main", Some(source)).is_err());
    }

    #[test]
    fn fsck_accepts_locked_worktree_and_detects_missing_blob() {
        let repo = RepoFixture::init(false);
        let git = &repo.cli;
        git.run(["repack", "-ad"]).unwrap();
        let pack = fs::read_dir(repo.dir.path().join(".git/objects/pack"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(pack.with_extension("keep"), "").unwrap();
        repo.commit_file("file", b"data", "data");
        git.run(["worktree", "add", "--lock", "--detach", "linked", "HEAD"])
            .unwrap();
        git.fsck_target().unwrap();
        let blob = String::from_utf8(git.run(["rev-parse", "HEAD:file"]).unwrap().stdout).unwrap();
        let (prefix, name) = blob.trim().split_at(2);
        fs::remove_file(repo.dir.path().join(".git/objects").join(prefix).join(name)).unwrap();
        assert!(git.fsck_target().is_err());
    }
}
