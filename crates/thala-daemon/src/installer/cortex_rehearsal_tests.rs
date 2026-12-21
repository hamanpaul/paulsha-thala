//! Cortex 交接演練的隔離測試資料。
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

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
    systemctl: PathBuf,
    python: PathBuf,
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
    let systemctl = dir.join("systemctl");
    fs::write(
        &systemctl,
        r##"#!/bin/sh
case "$2" in
  show)
    if [ -f "${0%/*}/service-disabled" ]; then
      printf 'UnitFileState=disabled\nActiveState=inactive\nMainPID=0\n'
    else
      printf 'UnitFileState=enabled\nActiveState=active\nMainPID=0\n'
    fi ;;
  disable) : > "${0%/*}/service-disabled" ;;
  *) exit 1 ;;
esac
"##,
    )
    .unwrap();
    fs::set_permissions(&systemctl, fs::Permissions::from_mode(0o700)).unwrap();
    let python = dir.join("python");
    fs::write(&python, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&python, fs::Permissions::from_mode(0o700)).unwrap();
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
        systemctl,
        python,
    }
}

#[test]
fn fixture_keeps_listed_and_retained_items_separate() {
    let dir = tempfile::tempdir().unwrap();
    let f = fixture(dir.path());
    let config: super::cortex::CortexInstallConfigRecord = serde_json::from_value(serde_json::json!({
        "retire": {"docker":dir.path().join("docker"), "git":dir.path().join("git"), "backup_dir":"backup", "container":"old", "volumes":["volume-a", "volume-b"], "exec_user":"core", "daemon_config":"config", "thala_cli":"thala", "core_bin":"core", "repo_dir":"repo", "preserve_dir":dir.path().join("preserve"), "stop_timeout_secs":1, "consumer_links":[]},
        "readback_samples": 1, "instance":"test", "systemctl":f.systemctl, "copy_roots":[f.roots[1]],
        "adapter": {"home":f.home, "disable_inventory":{"schema_version":1,"entries":[],"protected_paths":[],"content_checks":[],"legacy_command_fragments":[f.legacy_fragment],"migrated_since_unix":0,"cortex_command_marker":f.marker}, "probes":{}, "authority_roots":[], "absent_roots":[], "inventory":{"schema_version":1}, "identities":{}, "git":{"schema_version":1,"refs":[],"worktrees":[],"clones":[]}, "restart_period_secs":1}
    })).unwrap();
    let _adapter = factory(config, &dir.path().join("journal.json"), Rc::default());
    let volumes = vec!["volume-a".to_owned(), "volume-b".to_owned()];
    let mut retire = RetireHost {
        running: true,
        volumes: volumes.clone(),
        ..Default::default()
    };
    let plan = super::retire::retire_plan("old", &volumes).unwrap();
    let mut journal = super::retire_exec::RetireMemoryJournalRecord::default();
    super::retire_exec::retire_before_irreversible(&mut retire, &mut journal, &plan, "test", 1)
        .unwrap();
    super::retire_exec::retire_irreversible(&mut retire, &mut journal, &plan, &volumes, true)
        .unwrap();
    assert!(retire.removed && retire.volumes.is_empty());
    assert!(retire.calls.borrow().contains(&"stop_container".to_owned()));
    use super::cortex_writers::WriterProbePort;
    let writer = Writer;
    assert!(writer.list_pids().unwrap().is_empty());
    assert!(writer.list_units(false).unwrap().is_empty());
    assert!(writer.list_units(true).unwrap().is_empty());
    let status = Command::new(&f.systemctl)
        .args(["--user", "show"])
        .output()
        .unwrap();
    assert!(status.status.success());
    assert!(String::from_utf8(status.stdout)
        .unwrap()
        .contains("ActiveState=active"));
    assert!(Command::new(&f.systemctl)
        .args(["--user", "disable"])
        .status()
        .unwrap()
        .success());
    let status = Command::new(&f.systemctl)
        .args(["--user", "show"])
        .output()
        .unwrap();
    assert!(String::from_utf8(status.stdout)
        .unwrap()
        .contains("ActiveState=inactive"));
    assert!(!Command::new(&f.python).status().unwrap().success());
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

// 退役替身只記錄測試資料，不呼叫主機上的 Docker。
#[derive(Default)]
struct RetireHost {
    calls: Rc<RefCell<Vec<String>>>,
    running: bool,
    removed: bool,
    volumes: Vec<String>,
}

impl super::retire_exec::RetireHostPort for RetireHost {
    fn close_intake(&mut self) -> Result<(), String> {
        self.calls.borrow_mut().push("close_intake".into());
        Ok(())
    }
    fn facts(&mut self) -> Result<super::retire::RetireFactsRecord, String> {
        self.calls.borrow_mut().push("facts".into());
        Ok(super::retire::RetireFactsRecord {
            intake_closed: Some(true),
            open_claims: Some(0),
            active_attempts: Some(0),
            unreconciled_git_operations: Some(0),
            merge_queue_entries: Some(0),
        })
    }
    fn preserve(
        &mut self,
        retain: i64,
    ) -> Result<super::retire::PreservationManifestRecord, String> {
        self.calls.borrow_mut().push("preserve".into());
        let file = |path: &str| super::retire::PreservedFileRecord {
            path: path.into(),
            sha256: "a".repeat(64),
            bytes: 1,
        };
        Ok(super::retire::PreservationManifestRecord {
            db_backup: file("db"),
            git_bundle: file("bundle"),
            container_config: file("config"),
            bundle_refs: vec![],
            evidence_files: vec![],
            retain_until_unix: retain,
        })
    }
    fn expected_refs(&mut self) -> Result<Vec<super::retire::PreservedRefRecord>, String> {
        Ok(vec![])
    }
    fn expected_evidence(&mut self) -> Result<Vec<String>, String> {
        Ok(vec![])
    }
    fn min_retain_until_unix(&mut self) -> Result<i64, String> {
        Ok(10)
    }
    fn closed_claims(&mut self) -> Result<Vec<super::retire::ReadbackCandidateRecord>, String> {
        self.calls.borrow_mut().push("closed_claims".into());
        Ok(vec![])
    }
    fn readback(
        &mut self,
        sample: &super::retire::ReadbackCandidateRecord,
        _: &super::retire::PreservationManifestRecord,
    ) -> Result<super::retire::ReadbackResultRecord, String> {
        self.calls.borrow_mut().push("readback".into());
        Ok(super::retire::ReadbackResultRecord {
            claim_id: sample.claim_id.clone(),
            candidate_ok: true,
            evidence_ok: true,
        })
    }
    fn set_restart_no(&mut self) -> Result<(), String> {
        self.calls.borrow_mut().push("set_restart_no".into());
        Ok(())
    }
    fn stop_container(&mut self) -> Result<(), String> {
        self.calls.borrow_mut().push("stop_container".into());
        self.running = false;
        Ok(())
    }
    fn container_running(&mut self) -> Result<Option<bool>, String> {
        self.calls.borrow_mut().push("container_running".into());
        Ok((!self.removed).then_some(self.running))
    }
    fn restart_policy(&mut self) -> Result<Option<String>, String> {
        Ok((!self.removed).then(|| "no".into()))
    }
    fn switch_consumers(&mut self) -> Result<(), String> {
        self.calls.borrow_mut().push("switch_consumers".into());
        Ok(())
    }
    fn restore_restart_policy(&mut self, _: &str) -> Result<(), String> {
        self.calls
            .borrow_mut()
            .push("restore_restart_policy".into());
        Ok(())
    }
    fn start_container(&mut self) -> Result<(), String> {
        self.calls.borrow_mut().push("start_container".into());
        self.running = true;
        Ok(())
    }
    fn restore_consumers(&mut self) -> Result<(), String> {
        self.calls.borrow_mut().push("restore_consumers".into());
        Ok(())
    }
    fn reopen_intake(&mut self) -> Result<(), String> {
        self.calls.borrow_mut().push("reopen_intake".into());
        Ok(())
    }
    fn remove_container(&mut self) -> Result<(), String> {
        self.calls.borrow_mut().push("remove_container".into());
        self.removed = true;
        Ok(())
    }
    fn existing_volumes(&mut self) -> Result<Vec<String>, String> {
        Ok(self.volumes.clone())
    }
    fn remove_volume(&mut self, name: &str) -> Result<(), String> {
        self.calls
            .borrow_mut()
            .push(format!("remove_volume:{name}"));
        self.volumes.retain(|volume| volume != name);
        Ok(())
    }
}

// 真實檔案與 Git adapter 搭配隔離的程序及退役探測。
fn factory(
    config: super::cortex::CortexInstallConfigRecord,
    journal: &Path,
    calls: Rc<RefCell<Vec<String>>>,
) -> Box<dyn super::LegacyAdapterPort> {
    use super::cortex::CortexLegacy;
    use super::cortex_disable_exec::SystemHostOpsPort;
    use super::cortex_git_exec::CommandGitPort;
    use super::cortex_removal_exec::GitTrackedFilesPort;
    use super::replacement_journal::FileReplacementJournal;
    use super::retire_stage::RetiringLegacy;

    let volumes = config.retire.volumes.clone();
    let plan = super::retire::retire_plan(&config.retire.container, &volumes).unwrap();
    let inner = CortexLegacy {
        host: RefCell::new(SystemHostOpsPort::new(
            config.systemctl,
            config.adapter.home.clone(),
            config.copy_roots,
        )),
        config: config.adapter,
        writer: Writer,
        journal: RefCell::new(FileReplacementJournal::new(journal.to_path_buf())),
        git: CommandGitPort,
        tracked: GitTrackedFilesPort,
        removal_journal: RefCell::new(FileReplacementJournal::new(journal.to_path_buf())),
    };
    Box::new(RetiringLegacy {
        inner,
        port: RefCell::new(RetireHost {
            calls,
            running: true,
            volumes: volumes.clone(),
            ..Default::default()
        }),
        journal: RefCell::new(FileReplacementJournal::new(journal.to_path_buf())),
        plan,
        fixed_volumes: volumes,
        seed: config.instance,
        sample_count: config.readback_samples,
    })
}
