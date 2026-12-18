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
