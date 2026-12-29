//! Cortex 交接演練的隔離測試資料。
// SystemHostOpsPort 只在 Linux 提供。
#![cfg(target_os = "linux")]
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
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
    super::test_exec::write_executable_without_write_fd(
        &systemctl,
        r##"#!/bin/sh
echo "$@" >> "${0%/*}/systemctl.log"
case "$2" in
  show)
    # restart-flag 由測試在第 9 步建立，模擬入口被重新啟用。
    if [ -f "${0%/*}/restart-flag" ] || [ ! -f "${0%/*}/service-disabled" ]; then
      printf 'UnitFileState=enabled\nActiveState=active\nMainPID=0\n'
    else
      printf 'UnitFileState=disabled\nActiveState=inactive\nMainPID=0\n'
    fi ;;
  disable)
    # late-work 內的檔案在第一次 disable 時才出現在 coordinator，
    # 模擬第一次掃描之後、入口停用之前建立的新工作。
    if [ -d "${0%/*}/late-work" ]; then
      for late in "${0%/*}"/late-work/*; do
        [ -e "$late" ] && mv -f "$late" "${0%/*}/resident/coordinator/"
      done
    fi
    : > "${0%/*}/service-disabled" ;;
  enable) rm -f "${0%/*}/service-disabled" ;;
  start) : ;;
  *) exit 1 ;;
esac
"##,
    );
    let python = dir.join("python");
    super::test_exec::write_executable_without_write_fd(&python, "#!/bin/sh\nexit 1\n");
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
            "post_install": {"target_branch": "main", "integration_gate_revision": 3, "gate_timeout_secs": 3600, "agent_parallelism": 2}, "readback_samples": 1, "instance":"test", "systemctl":f.systemctl, "copy_roots":[f.home],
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
            rewritten_until_stop: false,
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
        owner_rulings: Vec::new(),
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
    // intake 目前是否關閉；facts 回報此狀態，abort 才會依原狀重新開啟。
    intake_closed: bool,
    volumes: Vec<String>,
    // 設為真時，對指定 volume 的下一次 remove_volume 回 Err 並清除旗標。
    fault: Option<(String, Rc<Cell<bool>>)>,
}

impl super::retire_exec::RetireHostPort for RetireHost {
    fn close_intake(&mut self) -> Result<(), String> {
        self.calls.borrow_mut().push("close_intake".into());
        self.intake_closed = true;
        Ok(())
    }
    fn facts(&mut self) -> Result<super::retire::RetireFactsRecord, String> {
        self.calls.borrow_mut().push("facts".into());
        Ok(super::retire::RetireFactsRecord {
            intake_closed: Some(self.intake_closed),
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
        Ok(vec![super::retire::ReadbackCandidateRecord {
            claim_id: "rehearsal-claim".into(),
            ship_ref: None,
        }])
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
        self.intake_closed = false;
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
        if let Some((target, flag)) = &self.fault {
            if target == name && flag.replace(false) {
                return Err("故障注入：remove_volume".into());
            }
        }
        self.volumes.retain(|volume| volume != name);
        Ok(())
    }
}

// 真實檔案與 Git adapter 搭配隔離的程序及退役探測。
fn factory(
    config: super::cortex::CortexInstallConfigRecord,
    journal: &Path,
    calls: Rc<RefCell<Vec<String>>>,
    fault: Rc<Cell<bool>>,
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
            fault: volumes.first().map(|v| (v.clone(), fault)),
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
    // runtime instance id 隨 restart 次數改變（第 14 步重啟後必須不同）。
    let script = script.replace(
        r#"cat "${0%/*}/status.json""#,
        r#"printf '{"db_identity":"rehearsal-db","runtime_instance_id":"instance-%s"}' "$(cat "${0%/*}/restart-count" 2>/dev/null || echo 0)""#,
    );
    super::test_exec::rewrite_executable_without_write_fd(&ctl, &script);
    fs::write(
        root.join("facts.json"),
        serde_json::to_vec(&super::host_post_install_tests::matching_facts(
            &super::host_post_install_tests::sample_expected(),
        ))
        .unwrap(),
    )
    .unwrap();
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
    // 交接證據與 current runtime（第 15 步與刪除前核對需要）。
    fs::create_dir_all(state).unwrap();
    super::host_marker_tests::write_evidence(state);
    super::host_marker_tests::write_runtime_current(
        &root.join("runtimes"),
        super::host_marker_tests::IMAGE,
        super::host_marker_tests::BINARY,
    );
    env
}

#[test]
fn rehearsal_full_success() {
    let _windows = super::tests::RestartWindows::expect(1);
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
    let loose_refs = [
        f.repo.join(".git/refs/heads/retained"),
        f.repo.join(".git/refs/tags/retained-tag"),
    ];
    let loose_before: Vec<_> = loose_refs
        .iter()
        .map(|p| (fs::read(p).unwrap(), inode(p)))
        .collect();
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
        &|config, journal| factory(config, journal, calls.clone(), Rc::default()),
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
    let loose_after: Vec<_> = loose_refs
        .iter()
        .map(|p| (fs::read(p).unwrap(), inode(p)))
        .collect();
    assert_eq!(loose_after, loose_before);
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
        "readback",
        "set_restart_no",
        "stop_container",
        "container_running",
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
        "post-install-facts --target-branch main",
    ] {
        assert!(ctl_calls.contains(needle), "{needle}\n{ctl_calls}");
    }
    // 第 14 步恰好重啟一次。
    assert_eq!(
        ctl_calls
            .lines()
            .filter(|l| l.ends_with("|restart"))
            .count(),
        1,
        "{ctl_calls}"
    );

    // journal 為完成狀態。
    let run: InstallerRunRecord = super::host::read_json(&state.join("journal.json")).unwrap();
    assert_eq!(run.step, InstallerStepKind::ReleaseLock);
    assert!(run.stopped.is_none());
    // 第 15 步寫入交接 marker，journal 記有其 sha256。
    let marker = super::handoff::read_marker(&state).unwrap().unwrap();
    assert_eq!(
        run.install_progress.unwrap().handoff_marker_sha256,
        super::handoff::marker_file_sha256(&state).unwrap()
    );
    drop(marker);
}

// ---- 之三 b：第 10 步故障續跑、第 9 步停止後 abort、交付程序替身 ----

type Snapshot = BTreeMap<PathBuf, (u64, u32, Vec<u8>)>;

/// 遞迴記錄 inode、權限位元與內容（symlink 記錄連結目標，不跟隨）。
fn snapshot(paths: &[&Path]) -> Snapshot {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    fn walk(path: &Path, out: &mut Snapshot) {
        let meta = fs::symlink_metadata(path).unwrap();
        let body = if meta.file_type().is_symlink() {
            fs::read_link(path).unwrap().as_os_str().as_bytes().to_vec()
        } else if meta.is_file() {
            fs::read(path).unwrap()
        } else {
            Vec::new()
        };
        out.insert(path.to_path_buf(), (meta.ino(), meta.mode(), body));
        if meta.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                walk(&entry.unwrap().path(), out);
            }
        }
    }
    let mut out = Snapshot::new();
    for path in paths {
        walk(path, &mut out);
    }
    out
}

/// 清單外項目：不屬於 cortex 清冊，任何步驟都不得更動。
fn outside_paths(f: &Fixture) -> Vec<PathBuf> {
    vec![
        f.external.clone(),
        f.retained.clone(),
        f.repo.join("tracked"),
        f.retained_worktree.clone(),
        f.repo.join(".git/worktrees/retained-worktree"),
        f.repo.join(".git/refs/heads/retained"),
        f.repo.join(".git/refs/tags/retained-tag"),
    ]
}

/// 已簽核的演練環境：每個測試各自一個暫存目錄。
struct Rehearsal {
    dir: tempfile::TempDir,
    f: Fixture,
    state: PathBuf,
    config_path: PathBuf,
    env: BTreeMap<String, String>,
    machine: PathBuf,
    uid: u32,
}

impl Rehearsal {
    fn new() -> Self {
        use super::Command as Cmd;
        let dir = tempfile::tempdir().unwrap();
        let f = fixture(dir.path());
        let state = f.home.join(".local/state/thala-installer/test");
        fs::create_dir_all(&state).unwrap();
        let config_path = dir.path().join("config.json");
        fs::write(&config_path, config(&f)).unwrap();
        let (_, digest) = super::host::read_cortex_config(&config_path).unwrap();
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
        Self {
            dir,
            f,
            state,
            config_path,
            env,
            machine,
            uid: crate::platform::unix::current_uid_gid().0,
        }
    }

    fn dispatch(
        &self,
        recover: bool,
        abort: bool,
        calls: &Rc<RefCell<Vec<String>>>,
        fault: &Rc<Cell<bool>>,
    ) -> Result<u8, super::InstallerError> {
        super::host::dispatch_cortex(
            &self.state,
            &self.env,
            self.dir.path(),
            &self.config_path,
            recover,
            false,
            abort,
            None,
            &self.machine,
            self.uid,
            &|config, journal| factory(config, journal, calls.clone(), fault.clone()),
        )
    }

    fn journal(&self) -> super::InstallerRunRecord {
        super::host::read_json(&self.state.join("journal.json")).unwrap()
    }

    fn journal_bytes(&self) -> String {
        fs::read_to_string(self.state.join("journal.json")).unwrap()
    }
}

fn count(calls: &Rc<RefCell<Vec<String>>>, name: &str) -> usize {
    calls.borrow().iter().filter(|c| *c == name).count()
}

// 續跑依 host.rs 設計建立新 run，以 recovered_from 指回原 run。
#[test]
fn rehearsal_step10_fault_then_recover() {
    let _windows = super::tests::RestartWindows::expect(2);
    use super::InstallerStepKind;
    let r = Rehearsal::new();
    let f = &r.f;
    let calls: Rc<RefCell<Vec<String>>> = Rc::default();
    let fault = Rc::new(Cell::new(true));
    let outside = outside_paths(f);
    let outside: Vec<&Path> = outside.iter().map(PathBuf::as_path).collect();
    let before = snapshot(&outside);

    // 第 10 步：第一個固定 volume 的第一次 remove_volume 失敗。
    let first = r.dispatch(false, false, &calls, &fault);
    assert!(!matches!(first, Ok(0)), "{first:?}");
    assert!(!fault.get(), "故障旗標應已被消耗");
    let run = r.journal();
    assert!(run.deletion_started);
    assert_eq!(run.step, InstallerStepKind::RemoveLegacy);
    let run_id = run.id.0.clone();
    let frozen = r.journal_bytes();

    // ① 刪除已開始，abort 被拒絕且 journal 不變。
    let aborted = r.dispatch(false, true, &calls, &fault);
    assert!(!matches!(aborted, Ok(0)), "{aborted:?}");
    assert_eq!(r.journal_bytes(), frozen);

    // ② 不帶 recover 的新 run 不接手、不前進。
    let fresh = r.dispatch(false, false, &calls, &fault);
    assert!(!matches!(fresh, Ok(0)), "{fresh:?}");
    let run = r.journal();
    assert_eq!(
        (run.id.0.clone(), run.step),
        (run_id.clone(), InstallerStepKind::RemoveLegacy)
    );

    let after_fresh = r.journal_bytes();

    // ③ 改動 config 一個位元組（仍可解析、digest 不同）後 recover 被拒絕。
    let original = fs::read(&r.config_path).unwrap();
    let needle = b"rehearsal fixture";
    let at = original
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap()
        + needle.len()
        - 1;
    let mut changed = original.clone();
    changed[at] = b'X';
    fs::write(&r.config_path, &changed).unwrap();
    let (_, changed_digest) = super::host::read_cortex_config(&r.config_path).unwrap();
    fs::write(&r.config_path, &original).unwrap();
    let (_, original_digest) = super::host::read_cortex_config(&r.config_path).unwrap();
    assert_ne!(changed_digest, original_digest);
    fs::write(&r.config_path, &changed).unwrap();
    let tampered = r.dispatch(true, false, &calls, &fault);
    assert!(!matches!(tampered, Ok(0)), "{tampered:?}");
    let run = r.journal();
    assert_eq!(
        (run.id.0.clone(), run.step),
        (run_id.clone(), InstallerStepKind::RemoveLegacy)
    );
    assert_eq!(r.journal_bytes(), after_fresh);

    // ④ 還原 config、解除故障後 recover 走完十七步。
    fs::write(&r.config_path, &original).unwrap();
    fault.set(false);
    assert_eq!(r.dispatch(true, false, &calls, &fault).unwrap(), 0);

    for gone in [&f.roots[0], &f.roots[1], &f.removed_worktree] {
        assert!(fs::symlink_metadata(gone).is_err(), "{}", gone.display());
    }
    assert!(!f.repo.join(".git/refs/heads/listed").exists());
    assert!(!f.repo.join(".git/worktrees/listed-worktree").exists());
    assert_eq!(snapshot(&outside), before);

    assert_eq!(count(&calls, "remove_container"), 1);
    let volumes = ["volume-a", "volume-b"];
    assert_eq!(count(&calls, &format!("remove_volume:{}", volumes[0])), 2);
    assert_eq!(count(&calls, &format!("remove_volume:{}", volumes[1])), 1);

    let run = r.journal();
    assert_ne!(run.id.0, run_id);
    assert_eq!(run.recovered_from.map(|id| id.0), Some(run_id));
    assert_eq!(run.step, InstallerStepKind::ReleaseLock);
    assert!(run.stopped.is_none());
}

#[test]
fn rehearsal_step9_stop_then_abort() {
    use super::{InstallerStepKind, InstallerStopReason};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let r = Rehearsal::new();
    let f = &r.f;
    let calls: Rc<RefCell<Vec<String>>> = Rc::default();
    let fault = Rc::new(Cell::new(false));
    let dir = r.dir.path();
    let copy = f.roots[1].join("program-copy");
    let mut watched: Vec<PathBuf> = f.roots.to_vec();
    watched.extend(outside_paths(f));
    watched.push(f.repo.join(".git/refs/heads/listed"));
    watched.push(f.repo.join(".git/worktrees/listed-worktree"));
    let watched: Vec<&Path> = watched.iter().map(PathBuf::as_path).collect();
    let before = snapshot(&watched);

    // 注入 (b)：等 journal 進入第 9 步才建立旗標；假 systemctl 見旗標回 enabled／active。
    // 第 9 步觀察窗至少 30 秒，等待上限 20 秒；旗標只在第 9 步建立，
    // 因此其他步驟看不到入口被重新啟用。
    let done = Arc::new(AtomicBool::new(false));
    let injector = {
        let (done, state, flag) = (
            done.clone(),
            r.state.join("journal.json"),
            dir.join("restart-flag"),
        );
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !done.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                if let Ok(run) = super::host::read_json::<super::InstallerRunRecord>(&state) {
                    if run.step == InstallerStepKind::VerifyNoAutoRestart {
                        fs::write(&flag, b"").unwrap();
                        return;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        })
    };
    let stopped = r.dispatch(false, false, &calls, &fault);
    done.store(true, Ordering::SeqCst);
    injector.join().unwrap();
    assert!(!matches!(stopped, Ok(0)), "{stopped:?}");
    let run = r.journal();
    assert!(matches!(
        run.stopped,
        Some(InstallerStopReason::WriterCanRestart { .. })
    ));
    assert_eq!(run.step, InstallerStepKind::VerifyNoAutoRestart);
    assert!(!run.deletion_started);
    assert!(!run.aborted);

    // abort：依 retire_restore 的順序恢復，再恢復入口。
    let log_path = dir.join("systemctl.log");
    let mark = calls.borrow().len();
    assert_eq!(r.dispatch(false, true, &calls, &fault).unwrap(), 0);
    let restored: Vec<String> = calls.borrow()[mark..].to_vec();
    assert_eq!(
        restored,
        [
            "restore_restart_policy",
            "start_container",
            "container_running",
            "restore_consumers",
            "reopen_intake"
        ]
    );
    let log = fs::read_to_string(&log_path).unwrap();
    assert!(log.contains("--user enable -- rehearsal.service"), "{log}");
    assert!(log.contains("--user start -- rehearsal.service"), "{log}");
    assert_eq!(snapshot(&watched), before);
    assert_eq!(
        fs::read(copy.join("module")).unwrap(),
        b"listed",
        "program copy 內容"
    );
    assert!(r.journal().aborted);

    // 再次 abort：結果相同，且不再有任何恢復呼叫。
    let calls_after = calls.borrow().clone();
    assert_eq!(r.dispatch(false, true, &calls, &fault).unwrap(), 0);
    assert_eq!(*calls.borrow(), calls_after);
    assert_eq!(fs::read_to_string(&log_path).unwrap(), log);
    assert_eq!(snapshot(&watched), before);
    assert!(r.journal().aborted);
}

/// C9-R1（驗收 (b)）：第一次掃描之後、入口停用之前出現新工作，
/// 第二次掃描必須看見並停止，且不刪除任何東西。
#[test]
fn rehearsal_c9_r1_new_work_after_first_scan_stops_without_deletion() {
    use super::{InstallerStepKind, InstallerStopReason};
    use serde_json::{json, Value};

    let workflow = json!({
        "run_id": "late-run", "work_id": "w", "repo": "r", "claim_key": "claim:v1:x",
        "workspace_root": "/srv/demo", "combo": "feature-oneshot",
        "current_phase": "build", "steps": [], "issue_refs": [], "openspec_refs": [],
        "pr_refs": [], "attempts": {}, "evidence_refs": [], "facets": [],
        "gate_status": "pending", "created_at": "t", "updated_at": "t",
        "status": "ongoing"
    });
    let jobs_doc = |jobs: Vec<Value>, workflows: Vec<Value>| {
        json!({"schema_version": 2, "jobs": jobs, "slices": [], "workflows": workflows,
               "legacy_records": {}})
        .to_string()
    };
    let journal_doc = json!({
        "schema": "cortex-delivery-journal/v1",
        "runs": {"late-run": {
            "run_id": "late-run", "claim_key": "k", "snapshot_hash": "h",
            "source_revisions": {}, "provider_revision": "p", "authority_digest": "d",
            "workflow_step_ids": [], "ship": {"phase": "pushed"}
        }}
    })
    .to_string();
    let scenarios = [
        (
            "jobs.json",
            jobs_doc(vec![], vec![workflow]),
            InstallerStopReason::NonTerminalClaims,
            (1, 0, 0),
        ),
        (
            "jobs.json",
            jobs_doc(
                vec![json!({"job_id": "late-job", "status": "running"})],
                vec![],
            ),
            InstallerStopReason::ActiveAttempts,
            (0, 1, 0),
        ),
        (
            "delivery-journal.json",
            journal_doc,
            InstallerStopReason::PendingEffects,
            (0, 0, 1),
        ),
    ];
    for (file, content, reason, post) in scenarios {
        let r = Rehearsal::new();
        let f = &r.f;
        let calls: Rc<RefCell<Vec<String>>> = Rc::default();
        let fault = Rc::new(Cell::new(false));
        let late_dir = r.dir.path().join("late-work");
        fs::create_dir_all(&late_dir).unwrap();
        fs::write(late_dir.join(file), &content).unwrap();
        let mut watched: Vec<PathBuf> = f.roots.to_vec();
        watched.extend(outside_paths(f));
        watched.push(f.repo.join(".git/refs/heads/listed"));
        watched.push(f.repo.join(".git/worktrees/listed-worktree"));
        let watched: Vec<&Path> = watched.iter().map(PathBuf::as_path).collect();
        let before = snapshot(&watched);

        let stopped = r.dispatch(false, false, &calls, &fault);
        assert_eq!(stopped.unwrap(), 3, "{reason:?}");
        let run = r.journal();
        assert_eq!(run.stopped, Some(reason.clone()));
        assert_eq!(run.step, InstallerStepKind::StopIfAnyFailed, "{reason:?}");
        assert!(!run.deletion_started, "{reason:?}");
        let shape = |scan: &super::LegacyScanRecord| {
            (
                scan.non_terminal_claims.len(),
                scan.active_attempts,
                scan.pending_effects,
            )
        };
        assert_eq!(
            shape(run.first_scan.as_ref().unwrap()),
            (0, 0, 0),
            "{reason:?}"
        );
        assert_eq!(
            shape(run.post_shutdown_scan.as_ref().unwrap()),
            post,
            "{reason:?}"
        );
        assert!(
            calls.borrow().iter().all(|c| !c.starts_with("remove_")),
            "{:?}",
            calls.borrow()
        );
        assert_eq!(
            fs::read_to_string(f.home.join("coordinator").join(file)).unwrap(),
            content
        );

        assert_eq!(
            r.dispatch(false, true, &calls, &fault).unwrap(),
            0,
            "{reason:?}"
        );
        assert_eq!(snapshot(&watched), before, "{reason:?}");
        assert_eq!(
            fs::read_to_string(f.home.join("coordinator").join(file)).unwrap(),
            content
        );
    }
}

/// 結束時一定 kill 並回收測試自己 spawn 的程序。
struct Children(Vec<std::process::Child>);

impl Drop for Children {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn rehearsal_stops_only_marked_process() {
    let _windows = super::tests::RestartWindows::expect(1);
    use super::InstallerStepKind;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    let r = Rehearsal::new();
    let calls: Rc<RefCell<Vec<String>>> = Rc::default();
    let fault = Rc::new(Cell::new(false));
    // 命令列只帶隨機字串；read 為內建指令，不產生孫程序。
    let spawn = |tag: &str| {
        Command::new("sh")
            .args(["-c", "read _", tag])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap()
    };
    let mut children = Children(Vec::new());
    children.0.push(spawn(&r.f.marker));
    children.0.push(spawn(&super::host::nonce()));

    assert_eq!(r.dispatch(false, false, &calls, &fault).unwrap(), 0);
    assert!(
        children.0[0].try_wait().unwrap().is_some(),
        "含 marker 的程序應已結束"
    );
    assert!(
        children.0[1].try_wait().unwrap().is_none(),
        "其他程序應仍存活"
    );
    let run = r.journal();
    assert_eq!(run.step, InstallerStepKind::ReleaseLock);
    assert!(run.stopped.is_none());
}
