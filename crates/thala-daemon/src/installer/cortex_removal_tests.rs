#![cfg(unix)]
use super::cortex_inventory::{
    validate_entry, ContainerKind, ContainerRecord, EntryKind, InventoryEntryRecord,
    SymlinkIdentityRecord, UserDispositionRecord,
};
use super::cortex_removal::{
    judge_removal, plan_removal, RemovalActionRecord, RemovalIdentityRecord, RemovalJudgmentRecord,
    RemovalObservationRecord,
};

fn entry(path: &str, kind: EntryKind) -> InventoryEntryRecord {
    InventoryEntryRecord {
        path: path.into(),
        kind,
        ownership_evidence: "owned".into(),
        users: vec![UserDispositionRecord {
            user: "owner".into(),
            evidence: "ok".into(),
        }],
        expected_identity: "inventory".into(),
        git_item: None,
        delete_preconditions: "ok".into(),
        removal_step: "10".into(),
        absence_check: "ok".into(),
        symlink: None,
        children: vec![],
        entrypoint: None,
        pending_dependency: None,
        container: None,
        vanishes_on_stop: false,
    }
}
fn observation(kind: EntryKind) -> RemovalObservationRecord {
    RemovalObservationRecord {
        exists: true,
        kind: Some(kind),
        device: Some(1),
        inode: Some(2),
        nlink: Some(1),
        mode: Some(0o600),
        symlink_target: None,
        children: None,
        tracked_files: None,
    }
}
fn judge(
    entry: &InventoryEntryRecord,
    obs: &RemovalObservationRecord,
    intent: bool,
    done: bool,
    stopped: bool,
) -> Result<RemovalJudgmentRecord, String> {
    judge_removal(
        entry,
        Some(&RemovalIdentityRecord {
            device: 1,
            inode: 2,
        }),
        obs,
        intent,
        done,
        stopped,
        "/synthetic",
    )
}
#[test]
fn order_and_anchor() {
    let mut dir = entry("~/venv", EntryKind::Directory);
    dir.children = vec!["~/venv/link".into()];
    let mut link = entry("~/venv/link", EntryKind::Symlink);
    link.symlink = Some(SymlinkIdentityRecord {
        link_identity: "id".into(),
        target: "target".into(),
    });
    let entries = vec![
        validate_entry(&dir).unwrap(),
        validate_entry(&link).unwrap(),
    ];
    let plan = plan_removal(&entries, "/synthetic", &["~/venv".into()]).unwrap();
    assert_eq!(plan[0].entry.path, "~/venv/link");
    assert_eq!(
        plan[1].action,
        RemovalActionRecord::RestoreMode { mode: 0o700 }
    );
    assert_eq!(plan[2].action, RemovalActionRecord::Remove);
    assert!(plan
        .iter()
        .all(|step| step.anchor == std::path::Path::new("/synthetic")));
}
#[test]
fn identity_and_missing_facts() {
    let file = entry("~/file", EntryKind::File);
    let mut obs = observation(EntryKind::File);
    assert_eq!(
        judge(&file, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Continue
    );
    obs.inode = None;
    assert!(judge(&file, &obs, false, false, false).is_err());
    obs.inode = Some(3);
    assert!(matches!(
        judge(&file, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    obs.inode = Some(2);
    obs.nlink = Some(2);
    assert!(matches!(
        judge(&file, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
}
#[test]
fn absence_and_children() {
    let mut dir = entry("~/dir", EntryKind::Directory);
    dir.children = vec!["~/dir/a".into()];
    let mut obs = observation(EntryKind::Directory);
    obs.children = Some(vec![]);
    assert_eq!(
        judge(&dir, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Continue
    );
    obs.children = Some(vec!["other".into()]);
    assert!(matches!(
        judge(&dir, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    obs.exists = false;
    assert!(matches!(
        judge(&dir, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    assert_eq!(
        judge(&dir, &obs, true, false, false).unwrap(),
        RemovalJudgmentRecord::Completed
    );
    assert_eq!(
        judge(&dir, &obs, false, true, false).unwrap(),
        RemovalJudgmentRecord::Completed
    );
}
#[test]
fn symlink_target_and_tracked_files() {
    let mut link = entry("~/link", EntryKind::Symlink);
    link.symlink = Some(SymlinkIdentityRecord {
        link_identity: "id".into(),
        target: "~/dest".into(),
    });
    let mut obs = observation(EntryKind::Symlink);
    obs.symlink_target = Some("/synthetic/dest".into());
    assert_eq!(
        judge(&link, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Continue
    );
    obs.symlink_target = Some("/synthetic/dest/".into());
    assert!(matches!(
        judge(&link, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    let mut file = entry("~/repo/item", EntryKind::File);
    file.container = Some(ContainerRecord {
        kind: ContainerKind::RepoUntracked,
        root: "~/repo".into(),
        name: "repo".into(),
    });
    let mut obs = observation(EntryKind::File);
    assert!(judge(&file, &obs, false, false, false).is_err());
    obs.tracked_files = Some(0);
    assert_eq!(
        judge(&file, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Continue
    );
    obs.tracked_files = Some(1);
    assert!(matches!(
        judge(&file, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
}
