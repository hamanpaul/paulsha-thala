use super::cortex_git::*;

fn head(reachable: bool) -> CloneHeadFacts {
    CloneHeadFacts {
        ref_name: "refs/heads/topic".into(),
        oid: "a".repeat(40),
        sources: Some(if reachable {
            vec![CloneReachabilityFacts::MainRef("refs/heads/main".into())]
        } else {
            vec![]
        }),
    }
}

#[test]
fn c9_clone_retained_unless_all_conditions() {
    let mut facts = CloneFacts {
        path_fields: Some(vec!["worktree".into()]),
        heads: Some(vec![head(true)]),
        status_empty: Some(true),
        stash_count: Some(0),
    };
    assert_eq!(
        judge_clone(&facts, &fixture().0, "/tmp/repo/.git").unwrap(),
        CloneVerdict::Eligible
    );
    facts.path_fields = Some(vec![]);
    facts.heads = Some(vec![head(false)]);
    facts.status_empty = Some(false);
    facts.stash_count = Some(1);
    assert_eq!(
        judge_clone(&facts, &fixture().0, "/tmp/repo/.git").unwrap(),
        CloneVerdict::Retain(vec![
            CloneReason::MissingEvidence,
            CloneReason::UnreachableHead,
            CloneReason::Dirty,
            CloneReason::Stash
        ])
    );
    facts.status_empty = None;
    assert!(judge_clone(&facts, &fixture().0, "/tmp/repo/.git").is_err());
}

fn fixture() -> (GitRecord, GitFacts) {
    let oid = "a".repeat(40);
    (
        GitRecord {
            schema_version: 1,
            refs: vec![GitRefRecord {
                id: "r".into(),
                common_dir: "/tmp/repo/.git".into(),
                repo_slug: "example/repo".into(),
                ref_name: "refs/heads/topic".into(),
                oid: oid.clone(),
                evidence: "job".into(),
            }],
            worktrees: vec![GitWorktreeRecord {
                id: "w".into(),
                common_dir: "/tmp/repo/.git".into(),
                path: "/tmp/worktree".into(),
                metadata: "worktree".into(),
                head_oid: oid.clone(),
                prunable: true,
                evidence: "cortex 狀態紀錄".into(),
            }],
            clones: vec![GitCloneRecord {
                id: "c".into(),
                path: "/tmp/clone".into(),
                common_dir: "/tmp/repo/.git".into(),
                jobs_path: "/tmp/jobs.json".into(),
                field: "worktree".into(),
                value: "/tmp/clone".into(),
            }],
        },
        GitFacts {
            refs: vec![GitRefFacts {
                id: "r".into(),
                oid: Some(oid.clone()),
                checked_out: Some(false),
            }],
            worktrees: vec![GitWorktreeFacts {
                id: "w".into(),
                head_oid: Some(oid),
                identity_matches: Some(true),
                directory_exists: Some(false),
            }],
            clones: vec![GitCloneFacts {
                id: "c".into(),
                facts: CloneFacts {
                    path_fields: Some(vec!["worktree".into()]),
                    heads: Some(vec![head(true)]),
                    status_empty: Some(true),
                    stash_count: Some(0),
                },
            }],
        },
    )
}

#[test]
fn c9_git_oid_changed_refused() {
    let (r, mut f) = fixture();
    f.refs[0].oid = Some("b".repeat(40));
    assert!(plan(&r, &f, &[]).is_err());
    f.refs[0].oid = Some("a".repeat(40));
    f.refs[0].checked_out = Some(true);
    assert!(plan(&r, &f, &[]).is_err());
    f.refs[0].checked_out = Some(false);
    f.worktrees[0].directory_exists = Some(true);
    assert!(plan(&r, &f, &[]).is_err());
}
#[test]
fn c9_git_metadata_removed_exactly() {
    let (r, f) = fixture();
    let ops = plan(&r, &f, &[]).unwrap();
    assert_eq!(
        ops.iter().map(|o| &o.kind).collect::<Vec<_>>(),
        vec![
            &GitOperationKind::VerifyOid,
            &GitOperationKind::VerifyOid,
            &GitOperationKind::VerifyWorktree,
            &GitOperationKind::RemoveMetadata,
            &GitOperationKind::DeleteRef,
            &GitOperationKind::DeleteClone
        ]
    );
    assert_eq!(ops[3].id, "w");
    assert_eq!(ops[4].old_oid, Some("a".repeat(40)));
}
#[test]
fn invalid_refs_are_refused() {
    let (mut r, _) = fixture();
    for name in [
        "HEAD",
        "refs/heads/main",
        "refs/remotes/origin/main",
        "refs/tags/v1",
        "refs/stash",
        "refs/heads/*",
        "refs/cortex/mirror/0000000000000000/default",
    ] {
        r.refs[0].ref_name = name.into();
        assert!(validate(&r, &[]).is_err(), "{name}");
    }
    r.refs[0].ref_name = "refs/heads/topic".into();
    r.refs[0].oid = "z".repeat(40);
    assert!(validate(&r, &[]).is_err());
}

#[test]
fn clone_conditions_and_missing_facts() {
    let (_, facts) = fixture();
    let base = &facts.clones[0].facts;
    for mask in 0..16 {
        let mut f = base.clone();
        if mask & 1 != 0 {
            f.path_fields = Some(vec![]);
        }
        if mask & 2 != 0 {
            f.heads = Some(vec![head(false)]);
        }
        if mask & 4 != 0 {
            f.status_empty = Some(false);
        }
        if mask & 8 != 0 {
            f.stash_count = Some(1);
        }
        let result = judge_clone(&f, &fixture().0, "/tmp/repo/.git").unwrap();
        if mask == 0 {
            assert_eq!(result, CloneVerdict::Eligible);
        } else if let CloneVerdict::Retain(reasons) = result {
            assert_eq!(reasons.len(), (mask as u32).count_ones() as usize);
        } else {
            panic!("必須保留");
        }
    }
    let mut f = base.clone();
    f.path_fields = None;
    assert!(judge_clone(&f, &fixture().0, "/tmp/repo/.git").is_err());
    f = base.clone();
    f.heads = None;
    assert!(judge_clone(&f, &fixture().0, "/tmp/repo/.git").is_err());
    f = base.clone();
    f.stash_count = None;
    assert!(judge_clone(&f, &fixture().0, "/tmp/repo/.git").is_err());
}
#[test]
fn mirror_slug_and_strict_format() {
    let (mut r, _) = fixture();
    for (slug, hash) in [
        ("hamanpaul/paulshaclaw", "6a2c582701ada651"),
        ("hamanpaul/health-integrator", "e7582d6508737353"),
    ] {
        r.refs[0].repo_slug = slug.into();
        r.refs[0].ref_name = format!("refs/cortex/mirror/{hash}/default");
        assert!(validate(&r, &[]).is_ok());
    }
    let mut json = serde_json::to_value(&r).unwrap();
    json["refs"][0]["unknown"] = true.into();
    assert!(serde_json::from_value::<GitRecord>(json).is_err());
}

#[test]
fn worktree_requires_creator_evidence() {
    let (record, facts) = fixture();
    let mut value = serde_json::to_value(&record).unwrap();
    value["worktrees"][0]["evidence"] = "  ".into();
    let parsed: GitRecord = serde_json::from_value(value).unwrap();
    assert!(plan(&parsed, &facts, &[]).is_err());
    let mut value = serde_json::to_value(&record).unwrap();
    value["worktrees"][0]
        .as_object_mut()
        .unwrap()
        .remove("evidence");
    assert!(serde_json::from_value::<GitRecord>(value).is_err());
}

#[test]
fn noncanonical_protected_paths_stop_plan() {
    let (record, facts) = fixture();
    for protected in [
        "/tmp/other/../clone/keep",
        "/tmp//clone/keep",
        "/tmp/clone/keep/",
        "/tmp/*/keep",
    ] {
        assert!(
            plan(&record, &facts, &[protected.into()]).is_err(),
            "{protected}"
        );
    }
}

#[test]
fn clone_reachability_excludes_deleted_refs_and_requires_each_observation() {
    let (record, mut facts) = fixture();
    let head = CloneHeadFacts {
        ref_name: "refs/heads/topic".into(),
        oid: "a".repeat(40),
        sources: Some(vec![CloneReachabilityFacts::MainRef(
            "refs/heads/topic".into(),
        )]),
    };
    facts.clones[0].facts.heads = Some(vec![head.clone()]);
    assert!(plan(&record, &facts, &[]).is_err());
    facts.clones[0].facts.heads.as_mut().unwrap()[0].sources =
        Some(vec![CloneReachabilityFacts::MainRef(
            "refs/heads/main".into(),
        )]);
    assert!(plan(&record, &facts, &[]).is_ok());
    facts.clones[0].facts.heads.as_mut().unwrap()[0].sources =
        Some(vec![CloneReachabilityFacts::RemoteRef(
            "refs/remotes/origin/main".into(),
        )]);
    assert!(plan(&record, &facts, &[]).is_ok());
    facts.clones[0]
        .facts
        .heads
        .as_mut()
        .unwrap()
        .push(CloneHeadFacts {
            ref_name: "refs/heads/other".into(),
            sources: None,
            ..head
        });
    assert!(plan(&record, &facts, &[]).is_err());
}
