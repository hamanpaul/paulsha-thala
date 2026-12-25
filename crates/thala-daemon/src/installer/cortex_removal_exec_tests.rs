//! 移除 journal 的中斷重跑契約。
use super::cortex_removal::RemovalActionRecord;
use super::cortex_removal_exec::{MemoryRemovalJournalRecord, RemovalJournalPort};

#[test]
fn restoration_and_removal_have_distinct_journal_entries() {
    let mut journal = MemoryRemovalJournalRecord::default();
    let restore = RemovalActionRecord::RestoreMode { mode: 0o700 };
    let remove = RemovalActionRecord::Remove;
    journal.record_intent("item", &restore).unwrap();
    journal.record_completed("item", &restore).unwrap();
    assert!(journal.completed("item", &restore).unwrap());
    assert!(!journal.completed("item", &remove).unwrap());
    assert!(!journal.intent("item", &remove).unwrap());
    assert!(journal.record_completed("item", &remove).is_err());
}

#[test]
fn tracked_files_and_absence_are_observed() {
    use super::cortex_removal_exec::{verify_absent_items, GitTrackedFilesPort, TrackedFilesPort};
    use std::fs;
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .arg(repo)
        .status()
        .unwrap()
        .success());
    fs::create_dir(repo.join("runtime")).unwrap();
    fs::write(repo.join("runtime/file"), b"x").unwrap();
    assert_eq!(
        GitTrackedFilesPort
            .tracked_files(repo, std::path::Path::new("runtime"))
            .unwrap(),
        0
    );
    assert!(Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["add", "runtime/file"])
        .status()
        .unwrap()
        .success());
    assert_eq!(
        GitTrackedFilesPort
            .tracked_files(repo, std::path::Path::new("runtime"))
            .unwrap(),
        1
    );
    let results = verify_absent_items(&[repo.join("runtime/file"), repo.join("missing")]);
    assert_eq!(results[0].as_ref().unwrap(), &false);
    assert_eq!(results[1].as_ref().unwrap(), &true);
}

#[test]
fn disabled_path_outside_inventory_is_rejected_before_mutation() {
    use super::cortex_removal_exec::validate_disabled_paths;
    assert!(validate_disabled_paths(&[], "/tmp/example", &["~/unknown".into()]).is_err());
    assert!(validate_disabled_paths(&[], "/tmp/example", &["~/../escape".into()]).is_err());
    assert!(validate_disabled_paths(&[], "/tmp/example", &[]).is_ok());
}

#[test]
fn tracked_files_treats_pathspec_metacharacters_literally() {
    use super::cortex_removal_exec::{GitTrackedFilesPort, TrackedFilesPort};
    use std::{fs, path::Path, process::Command};
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .arg(repo)
        .status()
        .unwrap()
        .success());
    fs::create_dir(repo.join(":(exclude)*")).unwrap();
    fs::write(repo.join(":(exclude)*/file"), b"x").unwrap();
    assert!(Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["add", "--", ":(literal):(exclude)*/file"])
        .status()
        .unwrap()
        .success());
    let before = fs::read(repo.join(".git/index")).unwrap();
    assert_eq!(
        GitTrackedFilesPort
            .tracked_files(repo, Path::new(":(exclude)*"))
            .unwrap(),
        1
    );
    assert_eq!(fs::read(repo.join(".git/index")).unwrap(), before);
}

#[test]
fn absence_checks_the_symlink_itself() {
    use super::cortex_removal_exec::verify_absent_items;
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let link = temp.path().join("link");
    symlink(temp.path().join("missing"), &link).unwrap();
    assert_eq!(
        verify_absent_items(std::slice::from_ref(&link))[0],
        Ok(false)
    );
    std::fs::remove_file(&link).unwrap();
    assert_eq!(verify_absent_items(&[link])[0], Ok(true));
}

#[test]
fn absence_rejects_symlink_in_parent() {
    use super::cortex_removal_exec::verify_absent_items;
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("target")).unwrap();
    symlink("target", temp.path().join("link")).unwrap();
    assert!(verify_absent_items(&[temp.path().join("link/missing")])[0].is_err());
}

#[test]
fn removal_records_intent_and_completion() {
    use super::cortex_removal::{RemovalIdentityRecord, RemovalStepRecord};
    use super::cortex_removal_exec::{execute_removal, GitTrackedFilesPort};
    use std::collections::HashMap;
    use std::os::unix::fs::MetadataExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("item");
    std::fs::write(&path, b"x").unwrap();
    let metadata = std::fs::metadata(&path).unwrap();
    let entry =
        serde_json::from_value(serde_json::json!({"path": path.to_str().unwrap(), "kind": "file"}))
            .unwrap();
    let step = RemovalStepRecord {
        id: "item".into(),
        path: path.clone(),
        anchor: temp.path().into(),
        entry,
        action: RemovalActionRecord::Remove,
    };
    let identities = HashMap::from([(
        "item".to_owned(),
        RemovalIdentityRecord {
            device: metadata.dev(),
            inode: metadata.ino(),
        },
    )]);
    let mut journal = MemoryRemovalJournalRecord::default();
    execute_removal(
        std::slice::from_ref(&step),
        &identities,
        &mut journal,
        &GitTrackedFilesPort,
        true,
        temp.path().to_str().unwrap(),
    )
    .unwrap();
    assert!(!path.exists());
    assert!(journal
        .intent("item", &RemovalActionRecord::Remove)
        .unwrap());
    assert!(journal
        .completed("item", &RemovalActionRecord::Remove)
        .unwrap());
}

#[test]
fn completed_removal_rejects_reappearing_item() {
    use super::cortex_removal::{RemovalIdentityRecord, RemovalStepRecord};
    use super::cortex_removal_exec::{execute_removal, GitTrackedFilesPort};
    use std::collections::HashMap;
    use std::os::unix::fs::MetadataExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("item");
    std::fs::write(&path, b"x").unwrap();
    let metadata = std::fs::metadata(&path).unwrap();
    let entry =
        serde_json::from_value(serde_json::json!({"path": path.to_str().unwrap(), "kind": "file"}))
            .unwrap();
    let step = RemovalStepRecord {
        id: "item".into(),
        path: path.clone(),
        anchor: temp.path().into(),
        entry,
        action: RemovalActionRecord::Remove,
    };
    let identities = HashMap::from([(
        "item".into(),
        RemovalIdentityRecord {
            device: metadata.dev(),
            inode: metadata.ino(),
        },
    )]);
    let mut journal = MemoryRemovalJournalRecord::default();
    journal.record_intent("item", &step.action).unwrap();
    journal.record_completed("item", &step.action).unwrap();
    assert!(execute_removal(
        &[step],
        &identities,
        &mut journal,
        &GitTrackedFilesPort,
        true,
        temp.path().to_str().unwrap()
    )
    .is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"x");
}

#[test]
fn completed_nested_item_with_removed_anchor_can_resume() {
    use super::cortex_removal::{RemovalIdentityRecord, RemovalStepRecord};
    use super::cortex_removal_exec::{execute_removal, GitTrackedFilesPort};
    use std::collections::HashMap;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("outer/sub/file");
    let entry =
        serde_json::from_value(serde_json::json!({"path": path.to_str().unwrap(), "kind": "file"}))
            .unwrap();
    let step = RemovalStepRecord {
        id: "nested".into(),
        anchor: temp.path().join("outer/sub"),
        path,
        entry,
        action: RemovalActionRecord::Remove,
    };
    let mut journal = MemoryRemovalJournalRecord::default();
    journal.record_intent("nested", &step.action).unwrap();
    journal.record_completed("nested", &step.action).unwrap();
    let identities: HashMap<String, RemovalIdentityRecord> = HashMap::new();
    execute_removal(
        &[step],
        &identities,
        &mut journal,
        &GitTrackedFilesPort,
        true,
        temp.path().to_str().unwrap(),
    )
    .unwrap();
}

fn executable(
    path: &std::path::Path,
    kind: &str,
    children: Vec<String>,
) -> super::cortex_inventory::ExecutableEntryView {
    let entry = serde_json::from_value(serde_json::json!({
        "path": path.to_str().unwrap(), "kind": kind, "children": children,
        "ownership_evidence": "owned", "users": [{"user": "owner", "evidence": "ok"}],
        "expected_identity": "fixed", "delete_preconditions": "ok", "removal_step": "10", "absence_check": "ok"
    })).unwrap();
    super::cortex_inventory::validate_entry(&entry).unwrap()
}

#[test]
fn c9_partial_delete_resume_fixed_manifest() {
    use super::cortex_removal::{plan_removal, RemovalIdentityRecord};
    use super::cortex_removal_exec::{execute_inventory, verify_absent_items, GitTrackedFilesPort};
    use std::os::unix::fs::MetadataExt;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("outer");
    let file = dir.join("sub/file");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"x").unwrap();
    let entries = vec![
        executable(
            &dir,
            "directory",
            vec![dir.join("sub").to_str().unwrap().into()],
        ),
        executable(&file, "file", vec![]),
    ];
    let home = temp.path().to_str().unwrap();
    let steps = plan_removal(&entries, home, &[]).unwrap();
    let identities = steps
        .iter()
        .map(|s| {
            let m = std::fs::symlink_metadata(&s.path).unwrap();
            (
                s.id.clone(),
                RemovalIdentityRecord {
                    device: m.dev(),
                    inode: m.ino(),
                },
            )
        })
        .collect();
    let mut journal = MemoryRemovalJournalRecord::default();
    execute_inventory(
        &entries,
        &[],
        &identities,
        &mut journal,
        &GitTrackedFilesPort,
        true,
        home,
    )
    .unwrap();
    assert_eq!(
        verify_absent_items(&[dir.clone(), file.clone()]),
        vec![Ok(true), Ok(true)]
    );
    execute_inventory(
        &entries,
        &[],
        &identities,
        &mut journal,
        &GitTrackedFilesPort,
        true,
        home,
    )
    .unwrap();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"again").unwrap();
    assert!(execute_inventory(
        &entries,
        &[],
        &identities,
        &mut journal,
        &GitTrackedFilesPort,
        true,
        home
    )
    .is_err());
    assert_eq!(std::fs::read(file).unwrap(), b"again");
}

#[test]
fn journal_failure_prevents_mutation_and_later_steps() {
    use super::cortex_removal::{plan_removal, RemovalIdentityRecord};
    use super::cortex_removal_exec::{execute_inventory, GitTrackedFilesPort};
    use std::os::unix::fs::MetadataExt;
    struct FailingJournal;
    impl RemovalJournalPort for FailingJournal {
        fn intent(&self, _: &str, _: &RemovalActionRecord) -> Result<bool, String> {
            Ok(false)
        }
        fn completed(&self, _: &str, _: &RemovalActionRecord) -> Result<bool, String> {
            Ok(false)
        }
        fn record_intent(&mut self, _: &str, _: &RemovalActionRecord) -> Result<(), String> {
            Err("interrupted".into())
        }
        fn record_completed(&mut self, _: &str, _: &RemovalActionRecord) -> Result<(), String> {
            panic!("no intent")
        }
        fn record_intent_original(
            &mut self,
            id: &str,
            action: &RemovalActionRecord,
            original: serde_json::Value,
        ) -> Result<(), String> {
            let _ = (id, action, original);
            Err("interrupted".into())
        }
        fn original(
            &self,
            id: &str,
            action: &RemovalActionRecord,
        ) -> Result<Option<serde_json::Value>, String> {
            let _ = (id, action);
            Ok(None)
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    std::fs::write(&a, b"a").unwrap();
    std::fs::write(&b, b"b").unwrap();
    let entries = vec![
        executable(&a, "file", vec![]),
        executable(&b, "file", vec![]),
    ];
    let home = temp.path().to_str().unwrap();
    let identities = plan_removal(&entries, home, &[])
        .unwrap()
        .iter()
        .map(|s| {
            let m = std::fs::metadata(&s.path).unwrap();
            (
                s.id.clone(),
                RemovalIdentityRecord {
                    device: m.dev(),
                    inode: m.ino(),
                },
            )
        })
        .collect();
    assert!(execute_inventory(
        &entries,
        &[],
        &identities,
        &mut FailingJournal,
        &GitTrackedFilesPort,
        true,
        home
    )
    .is_err());
    assert_eq!(std::fs::read(a).unwrap(), b"a");
    assert_eq!(std::fs::read(b).unwrap(), b"b");
}

#[test]
fn c9_venv_subinventory_removed_exactly() {
    use super::cortex_removal::{plan_removal, RemovalIdentityRecord};
    use super::cortex_removal_exec::{execute_inventory, GitTrackedFilesPort};
    use std::os::unix::fs::{symlink, MetadataExt};
    let temp = tempfile::tempdir().unwrap();
    let venv = temp.path().join("venv");
    let site = venv.join("site-packages");
    let package = site.join("paulsha_cortex");
    let dist = site.join("cortex.dist-info");
    let bin = venv.join("bin");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(package.join("module"), b"x").unwrap();
    std::fs::write(dist.join("metadata"), b"x").unwrap();
    std::fs::write(site.join("other"), b"other").unwrap();
    std::fs::write(site.join("keep.pth"), b"pth").unwrap();
    std::fs::write(bin.join("cortex"), b"cortex").unwrap();
    std::fs::write(bin.join("psc"), b"psc").unwrap();
    symlink("python3", bin.join("python")).unwrap();
    let entries = vec![
        executable(
            &package,
            "directory",
            vec![package.join("module").to_str().unwrap().into()],
        ),
        executable(
            &dist,
            "directory",
            vec![dist.join("metadata").to_str().unwrap().into()],
        ),
        executable(&bin.join("cortex"), "file", vec![]),
    ];
    let home = temp.path().to_str().unwrap();
    let identities = plan_removal(&entries, home, &[])
        .unwrap()
        .iter()
        .map(|s| {
            let m = std::fs::symlink_metadata(&s.path).unwrap();
            (
                s.id.clone(),
                RemovalIdentityRecord {
                    device: m.dev(),
                    inode: m.ino(),
                },
            )
        })
        .collect();
    execute_inventory(
        &entries,
        &[],
        &identities,
        &mut MemoryRemovalJournalRecord::default(),
        &GitTrackedFilesPort,
        true,
        home,
    )
    .unwrap();
    assert!(!package.exists());
    assert!(!dist.exists());
    assert!(!bin.join("cortex").exists());
    assert_eq!(std::fs::read(site.join("other")).unwrap(), b"other");
    assert_eq!(std::fs::read(site.join("keep.pth")).unwrap(), b"pth");
    assert_eq!(std::fs::read(bin.join("psc")).unwrap(), b"psc");
    assert_eq!(
        std::fs::read_link(bin.join("python")).unwrap(),
        std::path::Path::new("python3")
    );
}

fn identities_for(
    entries: &[super::cortex_inventory::ExecutableEntryView],
    home: &str,
    disabled: &[String],
) -> std::collections::HashMap<String, super::cortex_removal::RemovalIdentityRecord> {
    use std::os::unix::fs::MetadataExt;
    super::cortex_removal::plan_removal(entries, home, disabled)
        .unwrap()
        .iter()
        .map(|step| {
            let m = std::fs::symlink_metadata(&step.path).unwrap();
            (
                step.id.clone(),
                super::cortex_removal::RemovalIdentityRecord {
                    device: m.dev(),
                    inode: m.ino(),
                },
            )
        })
        .collect()
}

#[test]
fn interruption_after_intent_and_after_operation_resumes() {
    use super::cortex_removal_exec::{execute_inventory, verify_absent_items, GitTrackedFilesPort};
    struct Interrupted {
        inner: MemoryRemovalJournalRecord,
        after_operation: bool,
        fired: bool,
    }
    impl RemovalJournalPort for Interrupted {
        fn intent(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
            self.inner.intent(id, action)
        }
        fn completed(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
            self.inner.completed(id, action)
        }
        fn record_intent(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String> {
            self.inner.record_intent(id, action)?;
            if !self.after_operation && !self.fired {
                self.fired = true;
                return Err("interrupted".into());
            }
            Ok(())
        }
        fn record_completed(
            &mut self,
            id: &str,
            action: &RemovalActionRecord,
        ) -> Result<(), String> {
            if self.after_operation && !self.fired {
                self.fired = true;
                return Err("interrupted".into());
            }
            self.inner.record_completed(id, action)
        }
        fn record_intent_original(
            &mut self,
            id: &str,
            action: &RemovalActionRecord,
            original: serde_json::Value,
        ) -> Result<(), String> {
            self.inner.record_intent_original(id, action, original)?;
            if !self.after_operation && !self.fired {
                self.fired = true;
                return Err("interrupted".into());
            }
            Ok(())
        }
        fn original(
            &self,
            id: &str,
            action: &RemovalActionRecord,
        ) -> Result<Option<serde_json::Value>, String> {
            self.inner.original(id, action)
        }
    }
    for after_operation in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let paths = [temp.path().join("a"), temp.path().join("b")];
        for path in &paths {
            std::fs::write(path, b"data").unwrap();
        }
        let entries: Vec<_> = paths
            .iter()
            .map(|p| executable(p, "file", vec![]))
            .collect();
        let home = temp.path().to_str().unwrap();
        let identities = identities_for(&entries, home, &[]);
        let mut journal = Interrupted {
            inner: MemoryRemovalJournalRecord::default(),
            after_operation,
            fired: false,
        };
        assert!(execute_inventory(
            &entries,
            &[],
            &identities,
            &mut journal,
            &GitTrackedFilesPort,
            true,
            home
        )
        .is_err());
        assert_eq!(paths[0].exists(), !after_operation);
        assert!(paths[1].exists());
        execute_inventory(
            &entries,
            &[],
            &identities,
            &mut journal,
            &GitTrackedFilesPort,
            true,
            home,
        )
        .unwrap();
        assert_eq!(verify_absent_items(&paths), vec![Ok(true), Ok(true)]);
    }
}

#[test]
fn c9_shared_parent_preserved() {
    use super::cortex_removal_exec::{execute_inventory, GitTrackedFilesPort};
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let coordinator = base.join("coordinator");
    let readonly = coordinator.join("spool");
    let control = base.join("control/cortex");
    let socket = base.join("run/cortex/socket");
    let specs = base.join("specs");
    std::fs::create_dir_all(&readonly).unwrap();
    std::fs::write(readonly.join("file"), b"x").unwrap();
    std::fs::set_permissions(
        readonly.join("file"),
        std::fs::Permissions::from_mode(0o400),
    )
    .unwrap();
    std::fs::set_permissions(&readonly, std::fs::Permissions::from_mode(0o500)).unwrap();
    std::fs::create_dir_all(&control).unwrap();
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    std::fs::create_dir(&specs).unwrap();
    std::fs::write(base.join("state"), b"keep").unwrap();
    std::fs::write(base.join("log"), b"keep").unwrap();
    let _listener = UnixListener::bind(&socket).unwrap();
    let entries = vec![
        executable(
            &coordinator,
            "directory",
            vec![readonly.to_str().unwrap().into()],
        ),
        executable(&control, "empty_directory", vec![]),
        executable(&socket, "socket", vec![]),
        executable(&specs, "empty_directory", vec![]),
    ];
    let home = base.to_str().unwrap();
    let identities = identities_for(&entries, home, &[]);
    execute_inventory(
        &entries,
        &[],
        &identities,
        &mut MemoryRemovalJournalRecord::default(),
        &GitTrackedFilesPort,
        true,
        home,
    )
    .unwrap();
    for path in [&coordinator, &control, &socket, &specs] {
        assert!(!path.exists());
    }
    assert_eq!(std::fs::read(base.join("state")).unwrap(), b"keep");
    assert_eq!(std::fs::read(base.join("log")).unwrap(), b"keep");
    assert!(base.join("control").is_dir());
    assert!(base.join("run/cortex").is_dir());
}

#[test]
fn c9_repo_untracked_dir_removed_only_when_untracked() {
    use super::cortex_removal_exec::{execute_inventory, GitTrackedFilesPort};
    use std::{fs, process::Command};
    for tracked in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .arg(repo)
            .status()
            .unwrap()
            .success());
        let runtime = repo.join("runtime");
        fs::create_dir_all(runtime.join("handoff")).unwrap();
        fs::write(runtime.join("handoff/file"), b"data").unwrap();
        fs::write(repo.join("keep"), b"keep").unwrap();
        if tracked {
            assert!(Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(["add", "runtime/handoff/file"])
                .status()
                .unwrap()
                .success());
        }
        let entry = serde_json::from_value(serde_json::json!({"path": runtime.to_str().unwrap(), "kind": "directory", "children": [runtime.join("handoff").to_str().unwrap()], "container": {"kind":"repo_untracked", "root":repo.to_str().unwrap(), "name":"repo"}, "ownership_evidence":"owned", "users":[{"user":"owner","evidence":"ok"}], "expected_identity":"fixed", "delete_preconditions":"ok", "removal_step":"10", "absence_check":"ok"})).unwrap();
        let entries = vec![super::cortex_inventory::validate_entry(&entry).unwrap()];
        let home = repo.to_str().unwrap();
        let identities = identities_for(&entries, home, &[]);
        let result = execute_inventory(
            &entries,
            &[],
            &identities,
            &mut MemoryRemovalJournalRecord::default(),
            &GitTrackedFilesPort,
            true,
            home,
        );
        assert_eq!(result.is_err(), tracked);
        assert_eq!(runtime.exists(), tracked);
        if tracked {
            assert_eq!(fs::read(runtime.join("handoff/file")).unwrap(), b"data");
        }
        assert_eq!(fs::read(repo.join("keep")).unwrap(), b"keep");
    }
}

#[test]
fn disabled_items_restore_then_remove_and_reject_outside_path() {
    use super::cortex_removal_exec::{execute_inventory, GitTrackedFilesPort};
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("dir");
    let file = temp.path().join("file");
    let nested = dir.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join("data"), b"x").unwrap();
    std::fs::write(&file, b"x").unwrap();
    let entries = vec![
        executable(&dir, "directory", vec![nested.to_str().unwrap().into()]),
        executable(&file, "file", vec![]),
    ];
    let home = temp.path().to_str().unwrap();
    let disabled: Vec<String> = [&dir, &file, &nested]
        .iter()
        .map(|p| p.to_str().unwrap().into())
        .collect();
    let identities = identities_for(&entries, home, &disabled);
    for path in [&nested, &file, &dir] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o0)).unwrap();
    }
    let mut journal = MemoryRemovalJournalRecord::default();
    assert!(execute_inventory(
        &entries,
        &[temp.path().join("outside").to_str().unwrap().into()],
        &identities,
        &mut journal,
        &GitTrackedFilesPort,
        true,
        home
    )
    .is_err());
    assert!(dir.exists() && file.exists());
    execute_inventory(
        &entries,
        &disabled,
        &identities,
        &mut journal,
        &GitTrackedFilesPort,
        true,
        home,
    )
    .unwrap();
    assert!(!dir.exists() && !file.exists());
}

#[test]
fn inventory_rejects_new_child_and_hardlink_before_deletion() {
    use super::cortex_removal_exec::{execute_inventory, GitTrackedFilesPort};
    for hardlink in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("dir");
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("file");
        std::fs::write(&file, b"data").unwrap();
        let entries = vec![executable(
            &dir,
            "directory",
            vec![file.to_str().unwrap().into()],
        )];
        let home = temp.path().to_str().unwrap();
        let identities = identities_for(&entries, home, &[]);
        if hardlink {
            std::fs::hard_link(&file, temp.path().join("other")).unwrap();
        } else {
            std::fs::write(dir.join("unexpected"), b"x").unwrap();
        }
        assert!(execute_inventory(
            &entries,
            &[],
            &identities,
            &mut MemoryRemovalJournalRecord::default(),
            &GitTrackedFilesPort,
            true,
            home
        )
        .is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"data");
        assert!(dir.exists());
    }
}

#[test]
fn completed_restore_does_not_skip_remove() {
    use super::cortex_removal::{plan_removal, RemovalActionRecord};
    use super::cortex_removal_exec::{execute_inventory, GitTrackedFilesPort};
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("file");
    std::fs::write(&file, b"x").unwrap();
    let entries = vec![executable(&file, "file", vec![])];
    let home = temp.path().to_str().unwrap();
    let disabled = vec![file.to_str().unwrap().to_owned()];
    let identities = identities_for(&entries, home, &disabled);
    let steps = plan_removal(&entries, home, &disabled).unwrap();
    let restore = steps
        .iter()
        .find(|s| matches!(s.action, RemovalActionRecord::RestoreMode { .. }))
        .unwrap();
    let mut journal = MemoryRemovalJournalRecord::default();
    journal.record_intent(&restore.id, &restore.action).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    journal
        .record_completed(&restore.id, &restore.action)
        .unwrap();
    execute_inventory(
        &entries,
        &disabled,
        &identities,
        &mut journal,
        &GitTrackedFilesPort,
        true,
        home,
    )
    .unwrap();
    assert!(!file.exists());
    assert!(journal
        .completed(&restore.id, &RemovalActionRecord::Remove)
        .unwrap());
}

#[test]
fn changed_symlink_identity_or_target_stops() {
    use super::cortex_removal_exec::{execute_inventory, GitTrackedFilesPort};
    use std::os::unix::fs::symlink;
    for changed_identity in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let link = temp.path().join("link");
        symlink("original", &link).unwrap();
        let entry = serde_json::from_value(serde_json::json!({"path":link.to_str().unwrap(), "kind":"symlink", "symlink":{"link_identity":"fixed", "target":if changed_identity {"original"} else {"different"}}, "ownership_evidence":"owned", "users":[{"user":"owner","evidence":"ok"}], "expected_identity":"fixed", "delete_preconditions":"ok", "removal_step":"10", "absence_check":"ok"})).unwrap();
        let entries = vec![super::cortex_inventory::validate_entry(&entry).unwrap()];
        let home = temp.path().to_str().unwrap();
        let mut identities = identities_for(&entries, home, &[]);
        if changed_identity {
            identities.values_mut().next().unwrap().inode ^= 1;
        }
        assert!(execute_inventory(
            &entries,
            &[],
            &identities,
            &mut MemoryRemovalJournalRecord::default(),
            &GitTrackedFilesPort,
            true,
            home
        )
        .is_err());
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            std::path::Path::new("original")
        );
    }
}

#[test]
fn rewritten_file_is_removed_after_shutdown() {
    use super::cortex_removal::{plan_removal, RemovalIdentityRecord};
    use super::cortex_removal_exec::{execute_inventory, GitTrackedFilesPort};
    use std::os::unix::fs::MetadataExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("file");
    std::fs::write(&path, b"first").unwrap();
    let mut item = executable(&path, "file", vec![]).entry().clone();
    item.rewritten_until_stop = true;
    let entries = vec![super::cortex_inventory::validate_entry(&item).unwrap()];
    let home = temp.path().to_str().unwrap();
    let steps = plan_removal(&entries, home, &[]).unwrap();
    let metadata = std::fs::metadata(&path).unwrap();
    let identities = [(
        steps[0].id.clone(),
        RemovalIdentityRecord {
            device: metadata.dev(),
            inode: metadata.ino(),
        },
    )]
    .into_iter()
    .collect();
    let replacement = temp.path().join("replacement");
    std::fs::write(&replacement, b"second").unwrap();
    std::fs::rename(replacement, &path).unwrap();
    execute_inventory(
        &entries,
        &[],
        &identities,
        &mut MemoryRemovalJournalRecord::default(),
        &GitTrackedFilesPort,
        true,
        home,
    )
    .unwrap();
    assert!(!path.exists());
}
