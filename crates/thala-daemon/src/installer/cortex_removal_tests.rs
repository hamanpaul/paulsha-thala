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
        rewritten_until_stop: false,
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
    assert_eq!(plan[0].entry.path, "~/venv");
    assert_eq!(
        plan[0].action,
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

#[test]
fn nested_disabled_directories_restore_before_descendants() {
    let mut outer = entry("~/outer", EntryKind::Directory);
    outer.children = vec!["~/outer/inner".into()];
    let mut inner = entry("~/outer/inner", EntryKind::Directory);
    inner.children = vec!["~/outer/inner/file".into()];
    let file = entry("~/outer/inner/file", EntryKind::File);
    let entries: Vec<_> = [&outer, &inner, &file]
        .into_iter()
        .map(|e| validate_entry(e).unwrap())
        .collect();
    let plan = plan_removal(
        &entries,
        "/synthetic",
        &[outer.path.clone(), inner.path.clone(), file.path.clone()],
    )
    .unwrap();
    let steps: Vec<_> = plan
        .iter()
        .map(|s| (s.entry.path.as_str(), &s.action))
        .collect();
    assert_eq!(
        steps,
        vec![
            ("~/outer", &RemovalActionRecord::RestoreMode { mode: 0o700 }),
            (
                "~/outer/inner",
                &RemovalActionRecord::RestoreMode { mode: 0o700 }
            ),
            (
                "~/outer/inner/file",
                &RemovalActionRecord::RestoreMode { mode: 0o600 }
            ),
            ("~/outer/inner/file", &RemovalActionRecord::Remove),
            ("~/outer/inner", &RemovalActionRecord::Remove),
            ("~/outer", &RemovalActionRecord::Remove),
        ]
    );
}

#[test]
fn additional_judgment_cases() {
    let mut file = entry("~/file", EntryKind::File);
    let mut obs = observation(EntryKind::File);
    obs.device = Some(9);
    assert!(matches!(
        judge(&file, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    obs.device = Some(1);
    obs.kind = Some(EntryKind::Socket);
    assert!(matches!(
        judge(&file, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    obs.kind = Some(EntryKind::File);
    assert!(matches!(
        judge(&file, &obs, false, true, false).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    obs.exists = false;
    file.vanishes_on_stop = true;
    assert_eq!(
        judge(&file, &obs, false, false, true).unwrap(),
        RemovalJudgmentRecord::Completed
    );
    assert!(matches!(
        judge(&file, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    let dir = entry("~/empty", EntryKind::EmptyDirectory);
    let mut obs = observation(EntryKind::EmptyDirectory);
    assert!(judge(&dir, &obs, false, false, false).is_err());
    obs.children = Some(vec!["unexpected".into()]);
    assert!(matches!(
        judge(&dir, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
}

#[test]
fn gb10_plan_order_and_anchors() {
    let mut items = Vec::new();
    for path in [
        "~/project/.venv/bin/cortex",
        "~/project/.venv/lib/python3/site-packages/cortex",
        "~/project/.venv/lib/python3/site-packages/cortex.dist-info",
        "~/copies/one",
        "~/copies/two",
        "~/copies/three",
        "~/copies/four",
        "~/runtime/handoff",
    ] {
        items.push(entry(path, EntryKind::File));
    }
    for path in [
        "~/.local/bin/cortex",
        "~/pipx/venv/bin/python",
        "~/pipx/venv/bin/python3",
    ] {
        let mut item = entry(path, EntryKind::Symlink);
        item.symlink = Some(SymlinkIdentityRecord {
            link_identity: "id".into(),
            target: "target".into(),
        });
        items.push(item);
    }
    for (path, children) in [
        (
            "~/pipx/venv",
            vec!["~/pipx/venv/bin/python", "~/pipx/venv/bin/python3"],
        ),
        ("~/coordinator", vec!["~/coordinator/item"]),
        ("~/control/cortex", vec!["~/control/cortex/manager.lock"]),
        ("~/run/cortex", vec!["~/run/cortex/monitor.sock"]),
    ] {
        let mut item = entry(path, EntryKind::Directory);
        item.children = children.into_iter().map(str::to_owned).collect();
        items.push(item);
    }
    items.push(entry("~/run/cortex/monitor.sock", EntryKind::Socket));
    items.push(entry("~/specs", EntryKind::EmptyDirectory));
    let entries: Vec<_> = items.iter().map(|e| validate_entry(e).unwrap()).collect();
    let disabled: Vec<_> = (1..=4)
        .map(|n| format!("~/copies/{}", ["one", "two", "three", "four"][n - 1]))
        .collect();
    let plan = plan_removal(&entries, "/synthetic", &disabled).unwrap();
    println!("{plan:#?}");
    let pos = |path: &str, action: RemovalActionRecord| {
        plan.iter()
            .position(|s| s.entry.path == path && s.action == action)
            .unwrap()
    };
    for path in ["~/pipx/venv/bin/python", "~/pipx/venv/bin/python3"] {
        assert!(
            pos(path, RemovalActionRecord::Remove)
                < pos("~/pipx/venv", RemovalActionRecord::Remove)
        );
    }
    assert!(
        pos("~/run/cortex/monitor.sock", RemovalActionRecord::Remove)
            < pos("~/run/cortex", RemovalActionRecord::Remove)
    );
    for path in &disabled {
        assert!(
            pos(path, RemovalActionRecord::RestoreMode { mode: 0o600 })
                < pos(path, RemovalActionRecord::Remove)
        );
    }
    assert!(plan
        .iter()
        .all(|s| !plan.iter().any(|other| other.path == s.anchor)));
}

#[test]
fn git_ref_cannot_be_planned_as_a_file() {
    let mut git_ref = entry("refs/heads/cortex", EntryKind::GitRef);
    git_ref.git_item = Some("repo@oid".into());
    let valid = validate_entry(&git_ref).unwrap();
    assert!(plan_removal(&[valid], "/synthetic", &[]).is_err());
}

#[test]
fn worktree_cannot_be_planned_as_a_file() {
    let mut worktree = entry("~/old-worktree", EntryKind::Worktree);
    worktree.git_item = Some("repo@oid".into());
    let valid = validate_entry(&worktree).unwrap();
    assert!(plan_removal(&[valid], "/synthetic", &[]).is_err());
}

#[test]
fn rewritten_file_requires_confirmed_shutdown_and_preserves_checks() {
    let mut value = serde_json::to_value(entry("~/file", EntryKind::File)).unwrap();
    value["rewritten_until_stop"] = true.into();
    let file: InventoryEntryRecord = serde_json::from_value(value).unwrap();
    let mut obs = observation(EntryKind::File);
    obs.inode = Some(3);
    assert_eq!(
        judge(&file, &obs, false, false, true).unwrap(),
        RemovalJudgmentRecord::Continue
    );
    assert!(matches!(
        judge(&file, &obs, false, false, false).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    obs.device = Some(9);
    assert!(matches!(
        judge(&file, &obs, false, false, true).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    obs.device = Some(1);
    obs.kind = Some(EntryKind::Symlink);
    assert!(matches!(
        judge(&file, &obs, false, false, true).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    obs.kind = Some(EntryKind::File);
    obs.nlink = Some(2);
    assert!(matches!(
        judge(&file, &obs, false, false, true).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
    obs.nlink = Some(1);
    assert!(matches!(
        judge(&entry("~/file", EntryKind::File), &obs, false, false, true).unwrap(),
        RemovalJudgmentRecord::Stop(_)
    ));
}

#[test]
fn legacy_serialization_and_plan_id_are_unchanged() {
    use sha2::{Digest, Sha256};
    let item = entry("~/file", EntryKind::File);
    let mut legacy = serde_json::to_value(&item).unwrap();
    assert!(legacy.get("rewritten_until_stop").is_none());
    let bytes = serde_json::to_vec(&legacy).unwrap();
    let id = format!("{:x}", Sha256::digest(&bytes));
    let parsed: InventoryEntryRecord = serde_json::from_value(legacy.take()).unwrap();
    assert_eq!(
        serde_json::to_vec(&serde_json::to_value(&parsed).unwrap()).unwrap(),
        bytes
    );
    assert_eq!(
        plan_removal(&[validate_entry(&parsed).unwrap()], "/synthetic", &[]).unwrap()[0].id,
        id
    );
}
