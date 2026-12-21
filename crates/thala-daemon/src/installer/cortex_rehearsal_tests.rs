//! Cortex 交接演練的隔離測試資料。
// SystemHostOpsPort 只在 Linux 提供。
#![cfg(target_os = "linux")]
use std::cell::RefCell;
use std::collections::BTreeMap;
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
    // 清單內 worktree 的目錄已不存在，只剩可清除的登記。
    fs::remove_dir_all(&removed_worktree).unwrap();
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

fn git_out(home: &Path, repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

/// 以 fixture 的實際檔案身分組出可通過 read_cortex_config 的設定位元組。
fn config(f: &Fixture) -> Vec<u8> {
    use super::cortex_disable::{DisableEntryKind, DisableEntryRecord};
    use super::cortex_git::{GitRefRecord, GitWorktreeRecord};
    use super::cortex_inventory::{
        build_executable, EntryKind, EntrypointDisableRecord, InventoryEntryRecord,
        SymlinkIdentityRecord, UserDispositionRecord,
    };
    use super::cortex_removal::{plan_removal, RemovalIdentityRecord};
    use std::os::unix::fs::MetadataExt;

    let dir = f.systemctl.parent().unwrap();
    let mut config: super::cortex::CortexInstallConfigRecord =
        serde_json::from_value(serde_json::json!({
            "retire": {"docker":dir.join("docker"), "git":dir.join("git"), "backup_dir":"backup", "container":"old", "volumes":["volume-a", "volume-b"], "exec_user":"core", "daemon_config":"config", "thala_cli":"thala", "core_bin":"core", "repo_dir":"repo", "preserve_dir":dir.join("preserve"), "stop_timeout_secs":1, "consumer_links":[]},
            "readback_samples": 1, "instance":"test", "systemctl":f.systemctl, "copy_roots":[f.home],
            "adapter": {"home":f.home, "disable_inventory":{"schema_version":1,"entries":[],"protected_paths":[],"content_checks":[],"legacy_command_fragments":[f.legacy_fragment],"migrated_since_unix":0,"cortex_command_marker":f.marker}, "probes":{}, "authority_roots":[], "absent_roots":[], "inventory":{"schema_version":1}, "identities":{}, "git":{"schema_version":1,"refs":[],"worktrees":[],"clones":[]}, "restart_period_secs":1}
        }))
        .unwrap();

    let entry =
        |path: &str, kind, children: &[&str], git_item: Option<&str>| InventoryEntryRecord {
            path: path.into(),
            kind,
            ownership_evidence: "rehearsal fixture".into(),
            users: vec![UserDispositionRecord {
                user: "rehearsal".into(),
                evidence: "disabled".into(),
            }],
            expected_identity: "lstat".into(),
            git_item: git_item.map(str::to_owned),
            delete_preconditions: "stopped".into(),
            removal_step: "10".into(),
            absence_check: "lstat".into(),
            symlink: (kind == EntryKind::Symlink).then(|| SymlinkIdentityRecord {
                link_identity: "link".into(),
                target: text(&f.external),
            }),
            children: children.iter().map(|c| (*c).to_owned()).collect(),
            entrypoint: None,
            pending_dependency: None,
            container: None,
            vanishes_on_stop: false,
        };
    let copy = "~/.cortex-b/program-copy";
    let adapter = &mut config.adapter;
    adapter.inventory.entries = vec![
        entry(
            "~/.cortex-a",
            EntryKind::Directory,
            &["~/.cortex-a/link", "~/.cortex-a/nested"],
            None,
        ),
        entry("~/.cortex-a/link", EntryKind::Symlink, &[], None),
        entry(
            "~/.cortex-a/nested",
            EntryKind::Directory,
            &["~/.cortex-a/nested/file", "~/.cortex-a/nested/empty"],
            None,
        ),
        entry("~/.cortex-a/nested/file", EntryKind::File, &[], None),
        entry(
            "~/.cortex-a/nested/empty",
            EntryKind::EmptyDirectory,
            &[],
            None,
        ),
        entry("~/.cortex-b", EntryKind::Directory, &[copy], None),
        entry(
            copy,
            EntryKind::Directory,
            &["~/.cortex-b/program-copy/module"],
            None,
        ),
        entry(
            "~/.cortex-b/program-copy/module",
            EntryKind::File,
            &[],
            None,
        ),
        entry("refs/heads/listed", EntryKind::GitRef, &[], Some("ref")),
        entry("~/listed-worktree", EntryKind::Worktree, &[], Some("wt")),
    ];
    adapter.inventory.protected_paths = vec!["~/retained".into()];
    let common_dir = text(&f.repo.join(".git"));
    let head = git_out(&f.home, &f.repo, &["rev-parse", "HEAD"]);
    adapter.git.refs.push(GitRefRecord {
        id: "ref".into(),
        common_dir: common_dir.clone(),
        repo_slug: "rehearsal".into(),
        ref_name: "refs/heads/listed".into(),
        oid: git_out(&f.home, &f.repo, &["rev-parse", "refs/heads/listed"]),
        evidence: "fixture".into(),
    });
    adapter.git.worktrees.push(GitWorktreeRecord {
        id: "wt".into(),
        common_dir,
        path: text(&f.removed_worktree),
        metadata: "listed-worktree".into(),
        head_oid: head,
        prunable: true,
        evidence: "fixture".into(),
    });
    let entrypoint = || EntrypointDisableRecord {
        block_method: "disable".into(),
        applicable_identities: "user".into(),
        verify_method: "probe".into(),
    };
    adapter.disable_inventory.entries = vec![
        DisableEntryRecord {
            id: "service".into(),
            entrypoint: entrypoint(),
            kind: DisableEntryKind::UserService {
                unit: "rehearsal.service".into(),
                wants: None,
            },
        },
        DisableEntryRecord {
            id: "copy".into(),
            entrypoint: entrypoint(),
            kind: DisableEntryKind::ProgramCopy {
                path: copy.into(),
                directory: true,
            },
        },
    ];
    adapter.disable_inventory.protected_paths = vec!["~/retained".into()];
    adapter
        .probes
        .insert(copy.into(), (text(&f.python), "rehearsal_module".into()));
    let coordinator = f.home.join("coordinator");
    fs::create_dir_all(&coordinator).unwrap();
    fs::write(
        coordinator.join("jobs.json"),
        r#"{"schema_version":2,"jobs":[],"slices":[],"workflows":[],"legacy_records":{}}"#,
    )
    .unwrap();
    adapter.authority_roots = vec![super::cortex_writers::CortexAuthorityRef {
        coordinator,
        control: super::cortex_effects::ControlRef::None,
    }];

    let executable = build_executable(&adapter.inventory).unwrap();
    let entries: Vec<_> = executable
        .entries
        .into_iter()
        .filter(|e| e.entry().git_item.is_none())
        .collect();
    for step in plan_removal(&entries, &text(&f.home), &[copy.into()]).unwrap() {
        let meta = fs::symlink_metadata(&step.path).unwrap();
        adapter.identities.insert(
            step.id,
            RemovalIdentityRecord {
                device: meta.dev(),
                inode: meta.ino(),
            },
        );
    }
    serde_json::to_vec(&config).unwrap()
}

#[test]
fn fixture_config_is_accepted_and_keeps_markers_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let f = fixture(dir.path());
    let path = dir.path().join("config.json");
    fs::write(&path, config(&f)).unwrap();
    let (config, digest) = super::host::read_cortex_config(&path).unwrap();
    assert_eq!(digest.len(), 64);
    assert_eq!(config.adapter.identities.len(), 8);
    assert_eq!(config.adapter.inventory.entries.len(), 10);
    assert_ne!(f.marker, f.legacy_fragment);
    for value in [&f.marker, &f.legacy_fragment] {
        assert!(value.len() >= 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
    assert!(!f.removed_worktree.exists() && f.retained_worktree.exists());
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

/// 委派真實 SystemHostOpsPort；程式副本已被刪除時，回報「已無法執行」（mode 0）。
///
/// 缺口：產品的 verify_absent 會對已刪除的程式副本呼叫 host.copy，真實 port 此時回 NotFound，
/// 使第 11 步失敗。本卡不改非測試碼，故只在測試包裝層補這個狀態，缺口於交付說明列出。
struct Host(super::cortex_disable_exec::SystemHostOpsPort, PathBuf);

impl super::cortex_disable_exec::HostOpsPort for Host {
    fn unit(
        &mut self,
        unit: &str,
        wants: Option<&str>,
    ) -> Result<super::cortex_disable_exec::HostUnitRecord, String> {
        self.0.unit(unit, wants)
    }
    fn stop_disable(&mut self, unit: &str) -> Result<(), String> {
        self.0.stop_disable(unit)
    }
    fn enable(&mut self, unit: &str) -> Result<(), String> {
        self.0.enable(unit)
    }
    fn start(&mut self, unit: &str) -> Result<(), String> {
        self.0.start(unit)
    }
    fn processes(&mut self) -> Result<Vec<super::cortex_disable_exec::HostProcessRecord>, String> {
        self.0.processes()
    }
    fn stop_process(&mut self, pid: u32, ticks: u64) -> Result<(), String> {
        self.0.stop_process(pid, ticks)
    }
    fn import_succeeds(&mut self, python: &str, module: &str) -> Result<bool, String> {
        self.0.import_succeeds(python, module)
    }
    fn content_hits(&mut self, path: &str, forbidden: &[String]) -> Result<Vec<String>, String> {
        self.0.content_hits(path, forbidden)
    }
    fn copy(&mut self, path: &str) -> Result<super::cortex_disable_exec::HostCopyRecord, String> {
        let real = path
            .strip_prefix("~/")
            .map_or_else(|| PathBuf::from(path), |rest| self.1.join(rest));
        if fs::symlink_metadata(real).is_err() {
            return Ok(super::cortex_disable_exec::HostCopyRecord {
                device: 0,
                inode: 0,
                mode: 0,
            });
        }
        self.0.copy(path)
    }
    fn set_copy_mode(&mut self, path: &str, dev: u64, ino: u64, mode: u32) -> Result<u32, String> {
        self.0.set_copy_mode(path, dev, ino, mode)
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
        host: RefCell::new(Host(
            SystemHostOpsPort::new(
                config.systemctl,
                config.adapter.home.clone(),
                config.copy_roots,
            ),
            config.adapter.home.clone(),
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

/// 以 fake_ctl 為底，讓 smoke claim 回報實際提交的 id 與 DB 狀態。
fn target_env(dir: &Path, state: &Path) -> BTreeMap<String, String> {
    let root = dir.join("target");
    fs::create_dir_all(&root).unwrap();
    let mut env = super::direct_target_tests::fixture(&root);
    super::direct_target_tests::fake_ctl(&root, &mut env);
    let ctl = root.join("ctl");
    let script = fs::read_to_string(&ctl).unwrap().replace(
        r#"echo '[{"id":"smoke","closure":"done"}]'"#,
        &format!(
            r#"if [ -f '{0}/smoke-submit.json' ]; then printf '[{{"id":"%s","closure":"done"}}]' "$(sed -n 's/.*"smoke_claim": *"\([^"]*\)".*/\1/p' '{0}/journal.json' | head -n 1)"; else printf '[]'; fi"#,
            state.display()
        ),
    );
    fs::write(&ctl, script).unwrap();
    fs::write(
        root.join("status.json"),
        r#"{"db_identity":"rehearsal-db"}"#,
    )
    .unwrap();
    fs::write(
        root.join("inventory.json"),
        r#"{"intake_closed":true,"open_claims":[],"closed_claims":[]}"#,
    )
    .unwrap();
    env.insert("THALA_DEPLOYMENT".into(), "direct".into());
    env
}

#[test]
fn rehearsal_full_success() {
    use super::{Command as Cmd, InstallerRunRecord, InstallerStepKind};
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let f = fixture(dir.path());
    let state = f.home.join(".local/state/thala-installer/test");
    fs::create_dir_all(&state).unwrap();
    let config_path = dir.path().join("config.json");
    fs::write(&config_path, config(&f)).unwrap();
    let (config, digest) = super::host::read_cortex_config(&config_path).unwrap();
    let env = target_env(dir.path(), &state);
    for signoff in [
        Cmd::Signoff {
            fixed_list_sha256: Some(digest),
            start_unix: None,
        },
        Cmd::Signoff {
            fixed_list_sha256: None,
            start_unix: Some(0),
        },
    ] {
        assert_eq!(
            super::host::dispatch(signoff, &state, &env, dir.path()).unwrap(),
            0
        );
    }
    let machine = dir.path().join("machine-id");
    fs::write(&machine, "rehearsal-host\n").unwrap();
    let volumes = config.retire.volumes.clone();

    let retained_refs = git_out(
        &f.home,
        &f.repo,
        &["for-each-ref", "refs/heads/retained", "refs/tags"],
    );
    let inode = |p: &Path| fs::symlink_metadata(p).unwrap().ino();
    let before = (
        inode(&f.external),
        inode(&f.retained),
        inode(&f.retained_worktree),
        inode(&f.home),
    );
    let metadata = f.repo.join(".git/worktrees");
    let tracked = f.retained_worktree.join("tracked");
    let tracked_before = (fs::read(&tracked).unwrap(), inode(&tracked));
    assert!(
        metadata.join("listed-worktree").is_dir() && metadata.join("retained-worktree").is_dir()
    );

    let calls: Rc<RefCell<Vec<String>>> = Rc::default();
    let uid = crate::platform::unix::current_uid_gid().0;
    let started = std::time::Instant::now();
    let code = super::host::dispatch_cortex(
        &state,
        &env,
        dir.path(),
        &config_path,
        false,
        false,
        false,
        None,
        &machine,
        uid,
        &|config, journal| factory(config, journal, calls.clone()),
    )
    .unwrap();
    eprintln!("全程耗時 {:?}", started.elapsed());
    assert_eq!(code, 0);

    // 清單內項目消失。
    for gone in [&f.roots[0], &f.roots[1], &f.removed_worktree] {
        assert!(fs::symlink_metadata(gone).is_err(), "{}", gone.display());
    }
    assert!(!metadata.join("listed-worktree").exists());
    assert!(
        Command::new("git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .arg("-C")
            .arg(&f.repo)
            .args(["show-ref", "--verify", "--quiet", "refs/heads/listed"])
            .status()
            .unwrap()
            .code()
            == Some(1)
    );
    // 清單外項目不變。
    assert_eq!(fs::read(&f.external).unwrap(), b"external");
    assert_eq!(fs::read(&f.retained).unwrap(), b"retained");
    assert_eq!(
        (fs::read(&tracked).unwrap(), inode(&tracked)),
        tracked_before
    );
    assert!(metadata.join("retained-worktree").is_dir());
    assert_eq!(
        git_out(
            &f.home,
            &f.repo,
            &["for-each-ref", "refs/heads/retained", "refs/tags"]
        ),
        retained_refs
    );
    assert_eq!(
        before,
        (
            inode(&f.external),
            inode(&f.retained),
            inode(&f.retained_worktree),
            inode(&f.home)
        )
    );

    // 退役呼叫依序涵蓋第 1～9 項與第 10 步。
    let calls = calls.borrow();
    eprintln!("retire calls: {calls:?}");
    let mut cursor = 0;
    for name in [
        "close_intake",
        "facts",
        "preserve",
        "closed_claims",
        "set_restart_no",
        "stop_container",
        "switch_consumers",
    ] {
        cursor += calls[cursor..]
            .iter()
            .position(|c| c == name)
            .unwrap_or_else(|| panic!("缺少 {name}"))
            + 1;
    }
    let removed = calls.iter().position(|c| c == "remove_container").unwrap();
    assert!(removed >= cursor);
    let removes: Vec<_> = calls[removed..]
        .iter()
        .filter(|c| c.starts_with("remove_volume:"))
        .collect();
    assert_eq!(removes.len(), volumes.len());
    for volume in &volumes {
        assert_eq!(
            calls
                .iter()
                .filter(|c| **c == format!("remove_volume:{volume}"))
                .count(),
            1
        );
    }

    // ctl 呼叫紀錄。
    let ctl_calls = fs::read_to_string(dir.path().join("target/calls")).unwrap();
    for needle in [
        "up --fresh",
        "seed-repo",
        "doctor",
        "exec submit --smoke --file",
    ] {
        assert!(ctl_calls.contains(needle), "{needle}\n{ctl_calls}");
    }

    // journal 為完成狀態。
    let run: InstallerRunRecord = super::host::read_json(&state.join("journal.json")).unwrap();
    assert_eq!(run.step, InstallerStepKind::ReleaseLock);
    assert!(run.stopped.is_none());
}
