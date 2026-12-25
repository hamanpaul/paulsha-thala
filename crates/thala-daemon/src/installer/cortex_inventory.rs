//! cortex 固定盤點與清單契約（M6 D1-1，設計 §5.1、§4.5）。
//!
//! 只定義清單格式與驗證，不做任何 I/O、不刪除任何東西。清單是固定資料：不接受 glob、
//! 共用父目錄與未展開的目錄；缺歸屬或缺使用者處置證據的項目被拒絕；未知路徑、未知 schema、
//! 不可讀 authority 一律成為阻擋項，不能被省略。
use serde::{Deserialize, Serialize};

/// 目前唯一接受的清單 schema 版本。
pub const INVENTORY_SCHEMA_VERSION: u32 = 1;

/// 設計 §5.7 明確保留的共用父目錄（相對於 agents 根）；不得進入可執行清單。
pub const SHARED_PARENTS: &[&str] = &[
    "~/.agents",
    "~/.agents/state",
    "~/.agents/run",
    "~/.agents/core/runtime",
    "~/.agents/runtime-pins",
    "~/.agents/config",
    "~/.agents/registry",
    "~/.agents/log",
    "~/.agents/maintenance-backups",
    "~/.agents/ops",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    GitRef,
    Worktree,
    Socket,
    EmptyDirectory,
}

/// 某個使用者的遷移或退役處置證據。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserDispositionRecord {
    pub user: String,
    #[serde(default)]
    pub evidence: String,
}

/// §4.5 入口三欄位。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntrypointDisableRecord {
    #[serde(default)]
    pub block_method: String,
    #[serde(default)]
    pub applicable_identities: String,
    #[serde(default)]
    pub verify_method: String,
}

/// symlink 另記連結本身的身分與目標字串。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SymlinkIdentityRecord {
    pub link_identity: String,
    pub target: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerKind {
    VenvPackage,
    RepoUntracked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerRecord {
    pub kind: ContainerKind,
    pub root: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryEntryRecord {
    pub path: String,
    pub kind: EntryKind,
    #[serde(default)]
    pub ownership_evidence: String,
    #[serde(default)]
    pub users: Vec<UserDispositionRecord>,
    #[serde(default)]
    pub expected_identity: String,
    #[serde(default)]
    pub git_item: Option<String>,
    #[serde(default)]
    pub delete_preconditions: String,
    /// 預定移除步驟（第 2～4 步停用連結或第 10 步清理）。
    #[serde(default)]
    pub removal_step: String,
    #[serde(default)]
    pub absence_check: String,
    #[serde(default)]
    pub symlink: Option<SymlinkIdentityRecord>,
    /// 目錄項目經審查的子項目清冊；空代表尚未展開。
    #[serde(default)]
    pub children: Vec<String>,
    #[serde(default)]
    /// 入口角色（§4.5），與 `kind` 正交：有此欄位就須三欄位齊全，且仍套用該 kind 的檢查。
    pub entrypoint: Option<EntrypointDisableRecord>,
    /// 相依且尚未完成的工作（例如 watcher 改接）；只讓該項暫不入列，不阻擋其他項目。
    #[serde(default)]
    pub pending_dependency: Option<String>,
    #[serde(default)]
    pub container: Option<ContainerRecord>,
    #[serde(default)]
    pub vanishes_on_stop: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rewritten_until_stop: bool,
}

/// 掃描中找到、但無法歸入已知項目的事實；不得省略。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "finding", rename_all = "snake_case", deny_unknown_fields)]
pub enum Finding {
    UnknownPath { path: String },
    UnknownSchema { path: String },
    UnreadableAuthority { path: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryDocumentRecord {
    pub schema_version: u32,
    #[serde(default)]
    pub entries: Vec<InventoryEntryRecord>,
    #[serde(default)]
    pub findings: Vec<Finding>,
    #[serde(default)]
    pub protected_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RejectionReason {
    MissingOwnership,
    NoUsers,
    MissingUserDisposition {
        user: String,
    },
    SharedParent,
    ProtectedPath,
    OutsideContainer,
    ContainerRootTargeted,
    InvalidContainerKind,
    InvalidEntryFields,
    UnexpandedPath,
    /// 路徑不是唯一標準形式（須 `~/` 或 `/` 開頭，無空元件、`.`、`..`）。
    NonCanonicalPath,
    /// directory 的子項目不在該目錄之下。
    ChildOutsideDirectory,
    UnexpandedDirectory,
    MissingSymlinkIdentity,
    MissingEntrypointField {
        field: &'static str,
    },
    MissingField {
        field: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InventoryError {
    UnsupportedSchema(u32),
    /// 有未知路徑、未知 schema 或不可讀 authority：清單不得放行。
    Blocked(Vec<Finding>),
    /// 有項目被拒絕：清單不得放行。
    Rejected(Vec<(String, Vec<RejectionReason>)>),
}

/// 通過驗證、可進入可執行清單的項目（僅能由 [`validate_entry`] 產生）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutableEntryView(InventoryEntryRecord);
impl ExecutableEntryView {
    pub fn entry(&self) -> &InventoryEntryRecord {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutableInventoryView {
    pub entries: Vec<ExecutableEntryView>,
    /// 因相依工作未完成而暫不入列的路徑與相依說明。
    pub deferred: Vec<(String, String)>,
}

fn is_blank(s: &str) -> bool {
    s.trim().is_empty()
}

/// 等於或為任一共用父目錄的祖先（其下含保留目錄，不得當遞迴刪除捷徑）。
pub fn is_shared_or_ancestor(path: &str) -> bool {
    let p = path.trim_end_matches('/');
    // 絕對路徑若含 `.agents` 元件，視同 HOME 展開後的形式，換回 `~` 再比對，避免繞過。
    let folded;
    let p = match p.starts_with('/').then(|| p.find("/.agents")).flatten() {
        Some(i) if p[i + 8..].is_empty() || p[i + 8..].starts_with('/') => {
            folded = format!("~{}", &p[i..]);
            folded.as_str()
        }
        _ => p,
    };
    // HOME 本身或其祖先（/、/root、/home、/home/<user>、/Users/<user>）必含 ~/.agents。
    if p.is_empty()
        || p.starts_with('/')
            && matches!(
                p.split('/').skip(1).collect::<Vec<_>>().as_slice(),
                ["root"] | ["home"] | ["home", _] | ["Users"] | ["Users", _]
            )
    {
        return true;
    }
    let prefix = format!("{p}/");
    SHARED_PARENTS
        .iter()
        .any(|s| *s == p || s.starts_with(&prefix))
}

fn is_unexpanded(path: &str) -> bool {
    path.contains(['*', '?', '[', ']', '{', '}'])
}

/// 標準形式：`~/` 或 `/` 開頭，其後各元件非空且不是 `.`、`..`、無結尾斜線；`$HOME` 不合。
/// 設計 §5.3／§5.4／§6.4 的 system unit、/opt、/var/lib、/tmp worktree 皆為絕對路徑。
pub fn is_canonical(path: &str) -> bool {
    path.strip_prefix("~/")
        .or_else(|| path.strip_prefix('/'))
        .is_some_and(|rest| {
            rest.split('/')
                .all(|c| !c.is_empty() && c != "." && c != "..")
        })
}

/// 等於或為指定保留路徑的祖先，亦包含既定共用父目錄。
pub fn is_protected_or_ancestor(path: &str, protected_paths: &[String]) -> bool {
    is_shared_or_ancestor(path)
        || protected_paths
            .iter()
            .any(|p| is_equal_or_ancestor(path, p))
}

fn is_equal_or_ancestor(path: &str, target: &str) -> bool {
    path == target
        || target
            .strip_prefix(path)
            .is_some_and(|s| s.starts_with('/'))
}

/// 逐項驗證；回傳全部拒絕原因。
pub fn validate_entry(
    entry: &InventoryEntryRecord,
) -> Result<ExecutableEntryView, Vec<RejectionReason>> {
    let mut why = Vec::new();
    if is_blank(&entry.path) {
        why.push(RejectionReason::MissingField { field: "path" });
    }
    if is_blank(&entry.ownership_evidence) {
        why.push(RejectionReason::MissingOwnership);
    }
    if entry.users.is_empty() {
        why.push(RejectionReason::NoUsers);
    }
    for u in &entry.users {
        if is_blank(&u.user) || is_blank(&u.evidence) {
            why.push(RejectionReason::MissingUserDisposition {
                user: u.user.clone(),
            });
        }
    }
    // git ref 名稱不是檔案路徑，不套用路徑標準形式。
    let is_git = matches!(entry.kind, EntryKind::GitRef);
    if !is_git && !is_blank(&entry.path) && !is_canonical(&entry.path) {
        why.push(RejectionReason::NonCanonicalPath);
    }
    if is_shared_or_ancestor(&entry.path) {
        why.push(RejectionReason::SharedParent);
    }
    if is_unexpanded(&entry.path) {
        why.push(RejectionReason::UnexpandedPath);
    }
    if is_blank(&entry.expected_identity) {
        why.push(RejectionReason::MissingField {
            field: "expected_identity",
        });
    }
    if is_blank(&entry.delete_preconditions) {
        why.push(RejectionReason::MissingField {
            field: "delete_preconditions",
        });
    }
    if is_blank(&entry.removal_step) {
        why.push(RejectionReason::MissingField {
            field: "removal_step",
        });
    }
    if is_blank(&entry.absence_check) {
        why.push(RejectionReason::MissingField {
            field: "absence_check",
        });
    }
    match entry.kind {
        EntryKind::Directory => {
            if entry.children.is_empty() || entry.children.iter().any(|c| is_unexpanded(c)) {
                why.push(RejectionReason::UnexpandedDirectory);
            }
            let prefix = format!("{}/", entry.path);
            for c in &entry.children {
                if !is_canonical(c) {
                    why.push(RejectionReason::NonCanonicalPath);
                }
                if is_shared_or_ancestor(c) {
                    why.push(RejectionReason::SharedParent);
                }
                if !c.starts_with(&prefix) {
                    why.push(RejectionReason::ChildOutsideDirectory);
                }
            }
        }
        EntryKind::Symlink => {
            let ok = entry
                .symlink
                .as_ref()
                .is_some_and(|s| !is_blank(&s.link_identity) && !is_blank(&s.target));
            if !ok {
                why.push(RejectionReason::MissingSymlinkIdentity);
            }
        }
        EntryKind::GitRef | EntryKind::Worktree
            if entry.git_item.as_deref().map_or(true, is_blank) =>
        {
            why.push(RejectionReason::MissingField { field: "git_item" });
        }
        _ => {}
    }
    if entry.vanishes_on_stop && !matches!(entry.kind, EntryKind::File | EntryKind::Socket) {
        why.push(RejectionReason::InvalidEntryFields);
    }
    if entry.rewritten_until_stop && entry.kind != EntryKind::File {
        why.push(RejectionReason::InvalidEntryFields);
    }
    if (entry.kind == EntryKind::Socket && (!entry.children.is_empty() || entry.symlink.is_some()))
        || (entry.kind == EntryKind::EmptyDirectory && !entry.children.is_empty())
    {
        why.push(RejectionReason::InvalidEntryFields);
    }
    if let Some(container) = &entry.container {
        if !is_canonical(&container.root) || is_unexpanded(&container.root) {
            why.push(RejectionReason::NonCanonicalPath);
        }
        if is_blank(&container.name) {
            why.push(RejectionReason::MissingField {
                field: "container.name",
            });
        }
        if entry.path == container.root {
            why.push(RejectionReason::ContainerRootTargeted);
        } else if !entry
            .path
            .strip_prefix(&container.root)
            .is_some_and(|s| s.starts_with('/'))
        {
            why.push(RejectionReason::OutsideContainer);
        } else {
            let relative = &entry.path[container.root.len() + 1..];
            let valid = match container.kind {
                ContainerKind::VenvPackage => {
                    let parts: Vec<_> = relative.split('/').collect();
                    (relative.starts_with("bin/")
                        || (parts.len() >= 4
                            && parts[0] == "lib"
                            && parts[1].starts_with("python")
                            && parts[2] == "site-packages"))
                        && matches!(
                            entry.kind,
                            EntryKind::File | EntryKind::Directory | EntryKind::Symlink
                        )
                }
                ContainerKind::RepoUntracked => {
                    !entry.path.split('/').any(|p| p == ".git")
                        && matches!(entry.kind, EntryKind::File | EntryKind::Directory)
                }
            };
            if !valid {
                why.push(RejectionReason::InvalidContainerKind);
            }
        }
    }
    if let Some(e) = &entry.entrypoint {
        for (field, value) in [
            ("block_method", &e.block_method),
            ("applicable_identities", &e.applicable_identities),
            ("verify_method", &e.verify_method),
        ] {
            if is_blank(value) {
                why.push(RejectionReason::MissingEntrypointField { field });
            }
        }
    }
    why.dedup();
    if why.is_empty() {
        Ok(ExecutableEntryView(entry.clone()))
    } else {
        Err(why)
    }
}

/// 把整份清單變成可執行清單。任何發現、拒絕或 schema 不符都使整份失敗，不省略。
/// 有未完成相依的項目（如 watcher 改接）只被標記為暫緩，不影響無相依項目。
pub fn build_executable(
    doc: &InventoryDocumentRecord,
) -> Result<ExecutableInventoryView, InventoryError> {
    if doc.schema_version != INVENTORY_SCHEMA_VERSION {
        return Err(InventoryError::UnsupportedSchema(doc.schema_version));
    }
    if !doc.findings.is_empty() {
        return Err(InventoryError::Blocked(doc.findings.clone()));
    }
    let mut invalid_paths = Vec::new();
    for path in &doc.protected_paths {
        let mut reasons = Vec::new();
        if !is_canonical(path) {
            reasons.push(RejectionReason::NonCanonicalPath);
        }
        if is_unexpanded(path) {
            reasons.push(RejectionReason::UnexpandedPath);
        }
        if !reasons.is_empty() {
            invalid_paths.push((path.clone(), reasons));
        }
    }
    if !invalid_paths.is_empty() {
        return Err(InventoryError::Rejected(invalid_paths));
    }
    let roots: Vec<_> = doc
        .entries
        .iter()
        .filter_map(|e| e.container.as_ref().map(|c| c.root.as_str()))
        .collect();
    let mut entries = Vec::new();
    let mut deferred = Vec::new();
    let mut rejected = Vec::new();
    for entry in &doc.entries {
        let mut cross = Vec::new();
        if std::iter::once(&entry.path)
            .chain(entry.children.iter())
            .any(|p| {
                doc.protected_paths
                    .iter()
                    .any(|protected| is_equal_or_ancestor(p, protected))
            })
        {
            cross.push(RejectionReason::ProtectedPath);
        }
        if std::iter::once(&entry.path)
            .chain(entry.children.iter())
            .any(|p| roots.iter().any(|root| is_equal_or_ancestor(p, root)))
        {
            cross.push(RejectionReason::ContainerRootTargeted);
        }
        if !cross.is_empty() {
            rejected.push((entry.path.clone(), cross));
            continue;
        }
        if let Some(dep) = entry.pending_dependency.as_deref().filter(|d| !is_blank(d)) {
            deferred.push((entry.path.clone(), dep.to_string()));
            continue;
        }
        match validate_entry(entry) {
            Ok(ok) => entries.push(ok),
            Err(why) => rejected.push((entry.path.clone(), why)),
        }
    }
    if rejected.is_empty() {
        Ok(ExecutableInventoryView { entries, deferred })
    } else {
        Err(InventoryError::Rejected(rejected))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> InventoryEntryRecord {
        InventoryEntryRecord {
            path: path.into(),
            kind: EntryKind::File,
            ownership_evidence: "unit ExecStart".into(),
            users: vec![UserDispositionRecord {
                user: "systemd".into(),
                evidence: "已停用".into(),
            }],
            expected_identity: "inode:1".into(),
            git_item: None,
            delete_preconditions: "停止".into(),
            removal_step: "10".into(),
            absence_check: "stat 不存在".into(),
            symlink: None,
            children: vec![],
            entrypoint: None,
            pending_dependency: None,
            container: None,
            vanishes_on_stop: false,
            rewritten_until_stop: false,
        }
    }
    fn doc(entries: Vec<InventoryEntryRecord>) -> InventoryDocumentRecord {
        InventoryDocumentRecord {
            schema_version: INVENTORY_SCHEMA_VERSION,
            entries,
            findings: vec![],
            protected_paths: vec![],
        }
    }

    #[test]
    fn valid_entry_is_listed() {
        let inv = build_executable(&doc(vec![file("~/x/a.service")])).unwrap();
        assert_eq!(inv.entries.len(), 1);
    }

    #[test]
    fn missing_ownership_or_user_disposition_is_rejected() {
        let mut a = file("~/x/a");
        a.ownership_evidence = " ".into();
        assert!(validate_entry(&a)
            .unwrap_err()
            .contains(&RejectionReason::MissingOwnership));
        let mut b = file("~/x/b");
        b.users[0].evidence.clear();
        assert!(validate_entry(&b).unwrap_err().contains(
            &RejectionReason::MissingUserDisposition {
                user: "systemd".into()
            }
        ));
        let mut c = file("~/x/c");
        c.users.clear();
        assert!(validate_entry(&c)
            .unwrap_err()
            .contains(&RejectionReason::NoUsers));
        assert!(matches!(
            build_executable(&doc(vec![a, file("~/x/ok")])),
            Err(InventoryError::Rejected(r)) if r.len() == 1
        ));
    }

    #[test]
    fn shared_parent_and_unexpanded_items_are_rejected() {
        for p in SHARED_PARENTS {
            let mut e = file(p);
            e.kind = EntryKind::Directory;
            e.children = vec![format!("{p}/child")];
            assert!(validate_entry(&e)
                .unwrap_err()
                .contains(&RejectionReason::SharedParent));
            e.path = format!("{p}/");
            assert!(validate_entry(&e)
                .unwrap_err()
                .contains(&RejectionReason::SharedParent));
        }
        assert!(validate_entry(&file("~/.agents/state/*.json"))
            .unwrap_err()
            .contains(&RejectionReason::UnexpandedPath));
        let mut d = file("~/.agents/state/cortex");
        d.kind = EntryKind::Directory;
        assert!(validate_entry(&d)
            .unwrap_err()
            .contains(&RejectionReason::UnexpandedDirectory));
        d.children = vec!["~/.agents/state/cortex/*".into()];
        assert!(validate_entry(&d)
            .unwrap_err()
            .contains(&RejectionReason::UnexpandedDirectory));
        d.children = vec!["~/.agents/state/cortex/q.json".into()];
        assert!(validate_entry(&d).is_ok());
    }

    #[test]
    fn unknown_path_schema_and_unreadable_authority_cannot_be_omitted() {
        for f in [
            Finding::UnknownPath { path: "/a".into() },
            Finding::UnknownSchema { path: "/b".into() },
            Finding::UnreadableAuthority { path: "/c".into() },
        ] {
            let mut d = doc(vec![file("~/x/a")]);
            d.findings.push(f.clone());
            assert_eq!(build_executable(&d), Err(InventoryError::Blocked(vec![f])));
        }
        let mut d = doc(vec![]);
        d.schema_version = 99;
        assert_eq!(
            build_executable(&d),
            Err(InventoryError::UnsupportedSchema(99))
        );
        // 未知 schema 版本不被放行。
        let parsed: Result<InventoryDocumentRecord, _> =
            serde_json::from_str(r#"{"schema_version":2,"entries":[]}"#);
        assert!(build_executable(&parsed.unwrap()).is_err());
    }

    #[test]
    fn unknown_json_keys_do_not_parse_into_an_inventory() {
        for j in [
            r#"{"schema_version":1,"entries":[],"finding":[{"finding":"unknown_path","path":"/a"}]}"#,
            r#"{"schema_version":1,"findings":[{"finding":"unknown_path","path":"/a","x":1}]}"#,
            r#"{"schema_version":1,"entries":[{"path":"~/x","kind":"file","entrypont":{}}]}"#,
        ] {
            assert!(
                serde_json::from_str::<InventoryDocumentRecord>(j).is_err(),
                "{j}"
            );
        }
    }

    #[test]
    fn ancestor_of_shared_parent_is_rejected() {
        let mut e = file("~/.agents/core");
        e.kind = EntryKind::Directory;
        e.children = vec!["~/.agents/core/x".into()];
        assert!(validate_entry(&e)
            .unwrap_err()
            .contains(&RejectionReason::SharedParent));
        let mut ok = file("~/.agents/corex");
        ok.kind = EntryKind::Directory;
        ok.children = vec!["~/.agents/corex/x".into()];
        assert!(validate_entry(&ok).is_ok());
    }

    fn disable() -> EntrypointDisableRecord {
        EntrypointDisableRecord {
            block_method: "mode 000".into(),
            applicable_identities: "人工 shell".into(),
            verify_method: "python -m 失敗".into(),
        }
    }

    #[test]
    fn entrypoint_role_requires_three_fields_on_any_kind() {
        let mut e = file("~/.local/bin/cx");
        e.entrypoint = Some(EntrypointDisableRecord::default());
        let why = validate_entry(&e).unwrap_err();
        for field in ["block_method", "applicable_identities", "verify_method"] {
            assert!(why.contains(&RejectionReason::MissingEntrypointField { field }));
        }
        e.entrypoint = Some(disable());
        assert!(validate_entry(&e).is_ok());
    }

    #[test]
    fn entrypoint_directory_and_symlink_still_get_kind_checks() {
        let mut d = file("~/x/pkg");
        d.kind = EntryKind::Directory;
        d.entrypoint = Some(disable());
        assert!(validate_entry(&d)
            .unwrap_err()
            .contains(&RejectionReason::UnexpandedDirectory));
        let mut s = file("~/.local/bin/cortex");
        s.kind = EntryKind::Symlink;
        s.entrypoint = Some(disable());
        assert!(validate_entry(&s)
            .unwrap_err()
            .contains(&RejectionReason::MissingSymlinkIdentity));
    }

    #[test]
    fn non_canonical_paths_cannot_bypass_shared_parent() {
        for p in [
            "~/.agents//state",
            "~/.agents/./state",
            "~/.agents/x/../state",
            "$HOME/.agents/state",
            "/opt//cortex",
            "/opt/cortex/",
            "/opt/./cortex",
            "~/.agents/state/",
        ] {
            assert!(
                validate_entry(&file(p))
                    .unwrap_err()
                    .contains(&RejectionReason::NonCanonicalPath),
                "{p}"
            );
        }
    }

    #[test]
    fn absolute_system_paths_are_listable() {
        let u = file("/etc/systemd/system/cortex-manager.service");
        assert!(validate_entry(&u).is_ok());
        let mut d = file("/opt/cortex");
        d.kind = EntryKind::Directory;
        d.children = vec!["/opt/cortex/bin".into()];
        assert!(validate_entry(&d).is_ok());
    }

    #[test]
    fn home_expanded_absolute_path_cannot_bypass_shared_parent() {
        for p in ["/Users/u/.agents/state", "/root/.agents"] {
            let why = validate_entry(&file(p)).unwrap_err();
            assert!(why.contains(&RejectionReason::SharedParent), "{p}");
        }
    }

    #[test]
    fn home_and_its_ancestors_are_shared_parents() {
        for p in ["/root", "/home", "/home/u", "/Users/u"] {
            let mut d = file(p);
            d.kind = EntryKind::Directory;
            d.children = vec![format!("{p}/.agents/state/cortex/q")];
            let why = validate_entry(&d).unwrap_err();
            assert!(why.contains(&RejectionReason::SharedParent), "{p}");
        }
    }

    #[test]
    fn directory_children_must_be_inside_and_not_shared() {
        let mut d = file("~/.agents/state/cortex");
        d.kind = EntryKind::Directory;
        d.children = vec!["~/.agents/state".into()];
        let why = validate_entry(&d).unwrap_err();
        assert!(why.contains(&RejectionReason::SharedParent));
        assert!(why.contains(&RejectionReason::ChildOutsideDirectory));
        d.children = vec!["~/.agents/state/cortex2/q".into()];
        assert!(validate_entry(&d)
            .unwrap_err()
            .contains(&RejectionReason::ChildOutsideDirectory));
        d.children = vec!["~/.agents/state/cortex/../q".into()];
        assert!(validate_entry(&d)
            .unwrap_err()
            .contains(&RejectionReason::NonCanonicalPath));
    }

    #[test]
    fn symlink_and_git_items_need_identity() {
        let mut s = file("~/x/link");
        s.kind = EntryKind::Symlink;
        assert!(validate_entry(&s)
            .unwrap_err()
            .contains(&RejectionReason::MissingSymlinkIdentity));
        s.symlink = Some(SymlinkIdentityRecord {
            link_identity: "inode:2".into(),
            target: "/t".into(),
        });
        assert!(validate_entry(&s).is_ok());
        let mut g = file("refs/heads/feature/x");
        g.kind = EntryKind::GitRef;
        assert!(validate_entry(&g).is_err());
        g.git_item = Some("repo@oid".into());
        assert!(validate_entry(&g).is_ok());
    }

    #[test]
    fn pending_watcher_dependency_does_not_block_independent_entries() {
        let mut w = file("~/x/hippo-adoption-bro-watch");
        w.pending_dependency = Some("watcher 改接 Thala 尚未完成".into());
        w.users.clear(); // 暫緩項目不因未完成的證據而擋住其他項目
        let inv = build_executable(&doc(vec![w, file("~/x/other")])).unwrap();
        assert_eq!(inv.entries.len(), 1);
        assert_eq!(inv.deferred.len(), 1);
    }
    #[test]
    fn extended_inventory_contract() {
        let base = serde_json::to_value(doc(vec![file("~/projects/paulshaclaw/.venv/bin/cortex")]))
            .unwrap();
        let mut v = base.clone();
        v["protected_paths"] = serde_json::json!(["~/projects/paulshaclaw/.venv/bin/cortex"]);
        let parsed: InventoryDocumentRecord = serde_json::from_value(v).unwrap();
        assert!(build_executable(&parsed).is_err());
        let mut v = base;
        v["entries"][0]["container"] = serde_json::json!({"kind":"venv_package", "root":"~/projects/paulshaclaw/.venv", "name":"paulsha_cortex 0.1.10"});
        let parsed: InventoryDocumentRecord = serde_json::from_value(v).unwrap();
        assert!(build_executable(&parsed).is_ok());
    }
    #[test]
    fn repo_container_root_cannot_contain_git_component() {
        let mut e = file("~/projects/repo/.git/nested/runtime/handoff");
        e.container = Some(ContainerRecord {
            kind: ContainerKind::RepoUntracked,
            root: "~/projects/repo/.git/nested".into(),
            name: "handoff".into(),
        });
        assert!(build_executable(&doc(vec![e])).is_err());
    }

    #[test]
    fn containers_and_protected_paths_are_guarded() {
        let root = "~/projects/paulshaclaw/.venv";
        let container = ContainerRecord {
            kind: ContainerKind::VenvPackage,
            root: root.into(),
            name: "paulsha_cortex 0.1.10".into(),
        };
        for suffix in [
            "bin/cortex",
            "lib/python3.12/site-packages/paulsha_cortex",
            "lib/python3.12/site-packages/paulsha_cortex-0.1.10.dist-info",
        ] {
            let mut e = file(&format!("{root}/{suffix}"));
            e.container = Some(container.clone());
            if !suffix.starts_with("bin/") {
                e.kind = EntryKind::Directory;
                e.children = vec![format!("{}/child", e.path)];
            }
            assert!(build_executable(&doc(vec![e])).is_ok());
        }
        for path in [root, "~/outside", "~/projects/paulshaclaw/.venv/pyvenv.cfg"] {
            let mut e = file(path);
            e.container = Some(container.clone());
            assert!(build_executable(&doc(vec![e])).is_err(), "{path}");
        }
        let mut e = file(&format!("{root}/bin/cortex"));
        e.kind = EntryKind::Socket;
        e.container = Some(container.clone());
        assert!(build_executable(&doc(vec![e])).is_err());
        let mut e = file(&format!("{root}/bin/cortex"));
        e.container = Some(container);
        assert!(build_executable(&doc(vec![e, file("~/projects/paulshaclaw")])).is_err());
        let repo = ContainerRecord {
            kind: ContainerKind::RepoUntracked,
            root: "~/projects/paulshaclaw".into(),
            name: "handoff".into(),
        };
        let mut e = file("~/projects/paulshaclaw/runtime/handoff");
        e.kind = EntryKind::Directory;
        e.children = vec![format!("{}/item", e.path)];
        e.container = Some(repo.clone());
        assert!(build_executable(&doc(vec![e])).is_ok());
        for path in [
            "~/projects/paulshaclaw",
            "~/projects/paulshaclaw/.git/config",
        ] {
            let mut e = file(path);
            e.container = Some(repo.clone());
            assert!(build_executable(&doc(vec![e])).is_err());
        }
        for path in ["~/x", "~/x/keep"] {
            let mut d = doc(vec![file(path)]);
            d.protected_paths = vec!["~/x/keep".into()];
            assert!(build_executable(&d).is_err());
        }
        let mut e = file("~/x/dir");
        e.kind = EntryKind::Directory;
        e.children = vec!["~/x/dir/keep".into()];
        let mut d = doc(vec![e]);
        d.protected_paths = vec!["~/x/dir/keep/item".into()];
        assert!(build_executable(&d).is_err());
        d.protected_paths = vec!["~/elsewhere".into()];
        assert!(build_executable(&d).is_ok());
        d.protected_paths = vec!["~/bad/*".into()];
        assert!(build_executable(&d).is_err());
    }

    #[test]
    fn noncanonical_protected_path_rejects_document() {
        let mut d = doc(vec![file("~/unrelated/item")]);
        d.protected_paths = vec!["~/x/../keep".into()];
        match build_executable(&d) {
            Err(InventoryError::Rejected(paths)) => assert!(paths.iter().any(|(path, reasons)| {
                path == "~/x/../keep" && reasons.contains(&RejectionReason::NonCanonicalPath)
            })),
            result => panic!("預期拒絕非標準保留路徑：{result:?}"),
        }
    }

    #[test]
    fn new_kinds_and_legacy_json() {
        let mut e = file("~/x/socket");
        e.kind = EntryKind::Socket;
        e.vanishes_on_stop = true;
        assert!(validate_entry(&e).is_ok());
        e.children.push("~/x/socket/child".into());
        assert!(validate_entry(&e).is_err());
        e.children.clear();
        e.symlink = Some(SymlinkIdentityRecord {
            link_identity: "id".into(),
            target: "target".into(),
        });
        assert!(validate_entry(&e).is_err());
        let mut e = file("~/x/empty");
        e.kind = EntryKind::EmptyDirectory;
        assert!(validate_entry(&e).is_ok());
        e.children.push("~/x/empty/child".into());
        assert!(validate_entry(&e).is_err());
        e.kind = EntryKind::Directory;
        e.children.clear();
        assert!(validate_entry(&e).is_err());
        e.children.push("~/x/empty/child".into());
        e.vanishes_on_stop = true;
        assert!(validate_entry(&e).is_err());
        let mut v = serde_json::to_value(doc(vec![file("~/x/legacy")])).unwrap();
        v.as_object_mut().unwrap().remove("protected_paths");
        let item = v["entries"][0].as_object_mut().unwrap();
        item.remove("container");
        item.remove("vanishes_on_stop");
        let parsed: InventoryDocumentRecord = serde_json::from_value(v.clone()).unwrap();
        assert!(build_executable(&parsed).is_ok());
        v["entries"][0]["container"] =
            serde_json::json!({"kind":"repo_untracked", "root":"~/x", "name":"x", "unknown":true});
        assert!(serde_json::from_value::<InventoryDocumentRecord>(v).is_err());
    }
    #[test]
    fn rewritten_flag_only_accepts_files_and_preserves_legacy_json() {
        let original = file("~/x/legacy");
        let bytes = serde_json::to_vec(&original).unwrap();
        assert!(!String::from_utf8(bytes.clone())
            .unwrap()
            .contains("rewritten_until_stop"));
        let parsed: InventoryEntryRecord = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(serde_json::to_vec(&parsed).unwrap(), bytes);
        for kind in [EntryKind::Directory, EntryKind::Symlink, EntryKind::Socket] {
            let mut item = file("~/x/item");
            item.kind = kind;
            item.rewritten_until_stop = true;
            assert!(validate_entry(&item)
                .unwrap_err()
                .contains(&RejectionReason::InvalidEntryFields));
        }
    }
}
