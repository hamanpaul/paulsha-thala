//! Git 清理清單及停止判定，不執行 Git 操作。
use super::cortex_inventory::{is_canonical, is_protected_or_ancestor};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitRecord {
    pub schema_version: u32,
    pub refs: Vec<GitRefRecord>,
    pub worktrees: Vec<GitWorktreeRecord>,
    pub clones: Vec<GitCloneRecord>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitRefRecord {
    pub id: String,
    pub common_dir: String,
    pub repo_slug: String,
    pub ref_name: String,
    pub oid: String,
    pub evidence: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitWorktreeRecord {
    pub id: String,
    pub common_dir: String,
    pub path: String,
    pub metadata: String,
    pub head_oid: String,
    pub prunable: bool,
    pub evidence: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitCloneRecord {
    pub id: String,
    pub path: String,
    pub common_dir: String,
    pub jobs_path: String,
    pub field: String,
    pub value: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloneReason {
    MissingEvidence,
    UnreachableHead,
    Dirty,
    Stash,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloneVerdict {
    Eligible,
    Retain(Vec<CloneReason>),
}
#[derive(Debug, Clone)]
pub struct CloneFacts {
    pub path_fields: Option<Vec<String>>,
    pub heads: Option<Vec<CloneHeadFacts>>,
    pub status_empty: Option<bool>,
    pub stash_count: Option<usize>,
}
#[derive(Debug, Clone)]
pub struct CloneHeadFacts {
    pub ref_name: String,
    pub oid: String,
    pub sources: Option<Vec<CloneReachabilityFacts>>,
}
#[derive(Debug, Clone)]
pub enum CloneReachabilityFacts {
    MainRef(String),
    RemoteRef(String),
}
/// 缺少任一觀察事實時拒絕判定。
pub fn judge_clone(
    f: &CloneFacts,
    record: &GitRecord,
    common_dir: &str,
) -> Result<CloneVerdict, &'static str> {
    let (Some(fields), Some(heads), Some(clean), Some(stashes)) =
        (&f.path_fields, &f.heads, f.status_empty, f.stash_count)
    else {
        return Err("缺少 clone 觀察事實");
    };
    let mut reasons = Vec::new();
    if !fields.iter().any(|v| {
        matches!(
            v.as_str(),
            "worktree" | "workflow_repo_root" | "workflow_input_root"
        )
    }) {
        reasons.push(CloneReason::MissingEvidence);
    }
    let mut names = HashSet::new();
    let mut unreachable = false;
    for head in heads {
        if !head.ref_name.starts_with("refs/heads/")
            || head.ref_name.len() <= "refs/heads/".len()
            || !oid(&head.oid)
            || !names.insert(&head.ref_name)
        {
            return Err("head 身分錯誤");
        }
        let sources = head.sources.as_ref().ok_or("缺少 head 可達性觀察")?;
        let mut reachable = false;
        for source in sources {
            match source {
                CloneReachabilityFacts::MainRef(name)
                    if name.starts_with("refs/") && name.len() > 5 =>
                {
                    if !record
                        .refs
                        .iter()
                        .any(|r| r.common_dir == common_dir && r.ref_name == *name)
                    {
                        reachable = true;
                    }
                }
                CloneReachabilityFacts::RemoteRef(name)
                    if name.starts_with("refs/remotes/") && name.len() > "refs/remotes/".len() =>
                {
                    reachable = true
                }
                _ => return Err("可達來源錯誤"),
            }
        }
        unreachable |= !reachable;
    }
    if unreachable {
        reasons.push(CloneReason::UnreachableHead);
    }
    if !clean {
        reasons.push(CloneReason::Dirty);
    }
    if stashes > 0 {
        reasons.push(CloneReason::Stash);
    }
    Ok(if reasons.is_empty() {
        CloneVerdict::Eligible
    } else {
        CloneVerdict::Retain(reasons)
    })
}
fn oid(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|c| c.is_ascii_hexdigit())
}
fn path(s: &str) -> bool {
    is_canonical(s) && !s.contains(['*', '?', '[', ']', '{', '}'])
}
fn text(s: &str) -> bool {
    !s.trim().is_empty()
}
/// 驗證完整清單；任何項目不符皆拒絕。
pub fn validate(record: &GitRecord, protected: &[String]) -> Result<(), &'static str> {
    if record.schema_version != 1 {
        return Err("schema 版本錯誤");
    }
    if protected.iter().any(|p| !path(p)) {
        return Err("保留路徑錯誤");
    }
    let mut ids = HashSet::new();
    let mut refs = HashSet::new();
    let mut trees = HashSet::new();
    let mut clones = HashSet::new();
    for r in &record.refs {
        if !ids.insert(&r.id)
            || !text(&r.id)
            || !refs.insert((&r.common_dir, &r.ref_name))
            || !path(&r.common_dir)
            || !text(&r.repo_slug)
            || !text(&r.evidence)
            || !oid(&r.oid)
        {
            return Err("ref 欄位錯誤");
        }
        let n = r.ref_name.as_str();
        if !n.starts_with("refs/")
            || n == "refs/heads/main"
            || n.starts_with("refs/remotes/")
            || n.starts_with("refs/tags/")
            || n == "refs/stash"
            || n.contains(['*', '?', '[', ']', '{', '}'])
        {
            return Err("ref 名稱錯誤");
        }
        if let Some(rest) = n.strip_prefix("refs/cortex/mirror/") {
            let hash = format!("{:x}", Sha256::digest(r.repo_slug.as_bytes()));
            if !rest.starts_with(&format!("{}/", &hash[..16])) || rest.len() <= 17 {
                return Err("mirror 身分錯誤");
            }
        }
    }
    for w in &record.worktrees {
        if !ids.insert(&w.id)
            || !text(&w.id)
            || !trees.insert((&w.common_dir, &w.metadata))
            || !path(&w.common_dir)
            || !path(&w.path)
            || !text(&w.metadata)
            || w.metadata.contains('/')
            || w.metadata == "."
            || w.metadata == ".."
            || !oid(&w.head_oid)
            || !w.prunable
            || !text(&w.evidence)
        {
            return Err("worktree 欄位錯誤");
        }
    }
    for c in &record.clones {
        if !ids.insert(&c.id)
            || !text(&c.id)
            || !clones.insert(&c.path)
            || !path(&c.path)
            || is_protected_or_ancestor(&c.path, protected)
            || !path(&c.common_dir)
            || !path(&c.jobs_path)
            || !matches!(
                c.field.as_str(),
                "worktree" | "workflow_repo_root" | "workflow_input_root"
            )
            || c.value != c.path
        {
            return Err("clone 欄位錯誤");
        }
    }
    Ok(())
}
#[derive(Debug, Clone)]
pub struct GitFacts {
    pub refs: Vec<GitRefFacts>,
    pub worktrees: Vec<GitWorktreeFacts>,
    pub clones: Vec<GitCloneFacts>,
}
#[derive(Debug, Clone)]
pub struct GitRefFacts {
    pub id: String,
    pub oid: Option<String>,
    pub checked_out: Option<bool>,
}
#[derive(Debug, Clone)]
pub struct GitWorktreeFacts {
    pub id: String,
    pub head_oid: Option<String>,
    pub identity_matches: Option<bool>,
    pub directory_exists: Option<bool>,
}
#[derive(Debug, Clone)]
pub struct GitCloneFacts {
    pub id: String,
    pub facts: CloneFacts,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitOperationKind {
    VerifyOid,
    VerifyWorktree,
    RemoveMetadata,
    DeleteRef,
    DeleteClone,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitOperationRecord {
    pub kind: GitOperationKind,
    pub id: String,
    pub old_oid: Option<String>,
}
/// 先驗證所有觀察，再一次產生有序步驟。
pub fn plan(
    record: &GitRecord,
    facts: &GitFacts,
    protected: &[String],
) -> Result<Vec<GitOperationRecord>, &'static str> {
    validate(record, protected)?;
    if facts.refs.len() != record.refs.len()
        || facts.worktrees.len() != record.worktrees.len()
        || facts.clones.len() != record.clones.len()
    {
        return Err("觀察數量不符");
    }
    for r in &record.refs {
        let matches: Vec<_> = facts.refs.iter().filter(|f| f.id == r.id).collect();
        if matches.len() != 1
            || matches[0].oid.as_deref() != Some(&r.oid)
            || matches[0].checked_out != Some(false)
        {
            return Err("ref 已變動或缺少事實");
        }
    }
    for w in &record.worktrees {
        let matches: Vec<_> = facts.worktrees.iter().filter(|f| f.id == w.id).collect();
        if matches.len() != 1
            || matches[0].head_oid.as_deref() != Some(&w.head_oid)
            || matches[0].identity_matches != Some(true)
            || matches[0].directory_exists != Some(false)
        {
            return Err("worktree 已變動或缺少事實");
        }
    }
    for c in &record.clones {
        let matches: Vec<_> = facts.clones.iter().filter(|f| f.id == c.id).collect();
        if matches.len() != 1
            || judge_clone(&matches[0].facts, record, &c.common_dir)? != CloneVerdict::Eligible
        {
            return Err("clone 不符合條件");
        }
    }
    let mut out = Vec::new();
    for r in &record.refs {
        out.push(GitOperationRecord {
            kind: GitOperationKind::VerifyOid,
            id: r.id.clone(),
            old_oid: Some(r.oid.clone()),
        });
    }
    for w in &record.worktrees {
        out.push(GitOperationRecord {
            kind: GitOperationKind::VerifyOid,
            id: w.id.clone(),
            old_oid: Some(w.head_oid.clone()),
        });
    }
    for w in &record.worktrees {
        out.push(GitOperationRecord {
            kind: GitOperationKind::VerifyWorktree,
            id: w.id.clone(),
            old_oid: None,
        });
    }
    for w in &record.worktrees {
        out.push(GitOperationRecord {
            kind: GitOperationKind::RemoveMetadata,
            id: w.id.clone(),
            old_oid: None,
        });
    }
    for r in &record.refs {
        out.push(GitOperationRecord {
            kind: GitOperationKind::DeleteRef,
            id: r.id.clone(),
            old_oid: Some(r.oid.clone()),
        });
    }
    for c in &record.clones {
        out.push(GitOperationRecord {
            kind: GitOperationKind::DeleteClone,
            id: c.id.clone(),
            old_oid: None,
        });
    }
    Ok(out)
}
