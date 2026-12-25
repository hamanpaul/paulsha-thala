//! Git 清理操作的唯讀觀察與條件式 ref 更新。
use std::path::Path;
use std::process::Command;

/// 對完整 ref 執行觀察與條件式刪除。
pub trait GitPort {
    fn ref_oid(&self, repo: &Path, name: &str) -> Result<Option<String>, String>;
    fn delete_ref(&self, repo: &Path, name: &str, old_oid: &str) -> Result<(), String>;
    fn worktrees(&self, repo: &Path) -> Result<Vec<String>, String>;
    fn heads(&self, repo: &Path) -> Result<Vec<(String, String)>, String>;
    fn status_empty(&self, repo: &Path) -> Result<bool, String>;
    fn retained_refs(&self, repo: &Path, excluded: &[String]) -> Result<Vec<String>, String>;
    fn stash_count(&self, repo: &Path) -> Result<usize, String>;
    fn clone_unreachable_count(&self, repo: &Path, oid: &str) -> Result<usize, String>;
    fn main_unreachable_count(
        &self,
        repo: &Path,
        oid: &str,
        excluded: &[String],
    ) -> Result<usize, String>;
}

/// 使用 Git 命令列實作的 adapter。
pub struct CommandGitPort;

fn command(repo: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    let mut cmd = Command::new("git");
    // 清空繼承環境，避免 Git 的 repo、index 與設定遭外部覆寫。
    cmd.env_clear();
    cmd.arg("--no-optional-locks")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .map_err(|e| e.to_string())
}

fn valid_oid(oid: &str) -> bool {
    oid.len() == 40 && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_ref(name: &str) -> bool {
    name.starts_with("refs/") && !name.starts_with("refs/-")
}

fn output(repo: &Path, args: &[&str]) -> Result<String, String> {
    let result = command(repo, args)?;
    if !result.status.success() {
        return Err("Git 觀察失敗".into());
    }
    String::from_utf8(result.stdout).map_err(|e| e.to_string())
}

fn count(repo: &Path, args: &[&str]) -> Result<usize, String> {
    output(repo, args)?
        .trim()
        .parse()
        .map_err(|_| "Git 計數錯誤".into())
}

impl GitPort for CommandGitPort {
    fn worktrees(&self, repo: &Path) -> Result<Vec<String>, String> {
        Ok(output(repo, &["worktree", "list", "--porcelain"])?
            .split("\n\n")
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect())
    }

    fn heads(&self, repo: &Path) -> Result<Vec<(String, String)>, String> {
        output(
            repo,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/heads/",
            ],
        )?
        .lines()
        .map(|line| {
            let (name, oid) = line.split_once(' ').ok_or("head 格式錯誤")?;
            Ok((name.to_owned(), oid.to_owned()))
        })
        .collect()
    }

    fn status_empty(&self, repo: &Path) -> Result<bool, String> {
        Ok(output(repo, &["status", "--porcelain", "--untracked-files=all"])?.is_empty())
    }

    fn retained_refs(&self, repo: &Path, excluded: &[String]) -> Result<Vec<String>, String> {
        Ok(output(
            repo,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/",
                "refs/remotes/",
                "refs/tags/",
            ],
        )?
        .lines()
        .filter(|name| !excluded.iter().any(|item| item == name))
        .map(str::to_owned)
        .collect())
    }

    fn stash_count(&self, repo: &Path) -> Result<usize, String> {
        Ok(output(repo, &["stash", "list", "--format=%H"])?
            .lines()
            .count())
    }

    fn clone_unreachable_count(&self, repo: &Path, oid: &str) -> Result<usize, String> {
        if !valid_oid(oid) {
            return Err("OID 錯誤".into());
        }
        count(repo, &["rev-list", "--count", oid, "--not", "--remotes"])
    }

    fn main_unreachable_count(
        &self,
        repo: &Path,
        oid: &str,
        excluded: &[String],
    ) -> Result<usize, String> {
        if !valid_oid(oid) || excluded.iter().any(|name| !valid_ref(name)) {
            return Err("ref 或 OID 錯誤".into());
        }
        output(repo, &["cat-file", "-e", oid])?;
        let mut args = vec!["rev-list", "--count", oid, "--not"];
        let exclusions: Vec<Vec<String>> = ["refs/heads/", "refs/remotes/", "refs/tags/"]
            .iter()
            .map(|prefix| {
                excluded
                    .iter()
                    .filter_map(|name| name.strip_prefix(prefix).map(|n| format!("--exclude={n}")))
                    .collect()
            })
            .collect();
        for (group, patterns) in ["--branches", "--remotes", "--tags"]
            .iter()
            .zip(&exclusions)
        {
            args.extend(patterns.iter().map(String::as_str));
            args.push(group);
        }
        count(repo, &args)
    }

    fn ref_oid(&self, repo: &Path, name: &str) -> Result<Option<String>, String> {
        if !valid_ref(name) || !command(repo, &["check-ref-format", name])?.status.success() {
            return Err("ref 名稱錯誤".into());
        }
        let symbolic = command(repo, &["symbolic-ref", "-q", name])?;
        match symbolic.status.code() {
            Some(0) => return Err("拒絕 symbolic ref".into()),
            Some(1) => (),
            _ => return Err("Git ref 觀察失敗".into()),
        }
        let refs = output(
            repo,
            &["for-each-ref", "--format=%(refname) %(objectname)", name],
        )?;
        for line in refs.lines() {
            let (found, oid) = line.split_once(' ').ok_or("ref 格式錯誤")?;
            if found == name {
                return Ok(Some(oid.to_owned()));
            }
        }
        Ok(None)
    }

    fn delete_ref(&self, repo: &Path, name: &str, old_oid: &str) -> Result<(), String> {
        if !valid_ref(name)
            || old_oid == "0000000000000000000000000000000000000000"
            || old_oid.len() != 40
            || !old_oid.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("ref 或 OID 錯誤".into());
        }
        if self.ref_oid(repo, name)?.as_deref() != Some(old_oid) {
            return Err("ref 已變動".into());
        }
        let output = command(repo, &["update-ref", "--no-deref", "-d", name, old_oid])?;
        if output.status.success() {
            Ok(())
        } else {
            Err("刪除 ref 失敗".into())
        }
    }
}

/// 各類固定清單項目的缺席驗證結果，依清單順序排列。
pub struct GitVerificationRecord {
    pub refs: Vec<Result<bool, String>>,
    pub worktrees: Vec<Result<bool, String>>,
    pub clones: Vec<Result<bool, String>>,
}

/// 分別驗證 ref、登記 metadata 與 clone 目錄。
pub fn verify_git_absent(
    port: &dyn GitPort,
    record: &super::cortex_git::GitRecord,
) -> GitVerificationRecord {
    use super::cortex_removal_exec::verify_absent_items;
    let refs = record
        .refs
        .iter()
        .map(|r| {
            port.ref_oid(Path::new(&r.common_dir), &r.ref_name)
                .map(|oid| oid.is_none())
        })
        .collect();
    let worktrees = record
        .worktrees
        .iter()
        .map(|w| Path::new(&w.common_dir).join("worktrees").join(&w.metadata))
        .collect::<Vec<_>>();
    let clones = record
        .clones
        .iter()
        .map(|c| Path::new(&c.path).to_path_buf())
        .collect::<Vec<_>>();
    GitVerificationRecord {
        refs,
        worktrees: verify_absent_items(&worktrees),
        clones: verify_absent_items(&clones),
    }
}

/// 讀取登記事實，並保留 rooted 目錄身分供刪除時核對。
fn worktree_facts(
    port: &dyn GitPort,
    item: &super::cortex_git::GitWorktreeRecord,
) -> Result<
    (
        super::cortex_git::GitWorktreeFacts,
        super::rooted::RootedEntryFacts,
    ),
    String,
> {
    use super::rooted::{Root, RootedEntryKind};
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let anchor = Path::new(&item.common_dir).join("worktrees");
    let root = Root::open(&anchor).map_err(|e| e.to_string())?;
    let dir = root
        .observe(&item.metadata, true)
        .map_err(|e| e.to_string())?
        .ok_or("登記不存在")?;
    if dir.kind != RootedEntryKind::Directory {
        return Err("登記不是目錄".into());
    }
    let read = |name: &str| -> Result<String, String> {
        let relative = format!("{}/{name}", item.metadata);
        let expected = root
            .observe(&relative, false)
            .map_err(|e| e.to_string())?
            .ok_or("登記檔案不存在")?;
        if expected.kind != RootedEntryKind::File {
            return Err("登記檔案種類錯誤".into());
        }
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(anchor.join(&relative))
            .map_err(|e| e.to_string())?;
        let actual = file.metadata().map_err(|e| e.to_string())?;
        if actual.dev() != expected.device || actual.ino() != expected.inode {
            return Err("登記檔案已變動".into());
        }
        let mut text = String::new();
        file.read_to_string(&mut text).map_err(|e| e.to_string())?;
        Ok(text.trim_end_matches('\n').to_owned())
    };
    let gitdir = read("gitdir")?;
    let head = read("HEAD")?;
    let trees = port.worktrees(Path::new(&item.common_dir))?;
    let expected_path = format!("worktree {}", item.path);
    let listed = trees.iter().any(|tree| {
        tree.lines().any(|line| line == expected_path)
            && tree
                .lines()
                .any(|line| line == format!("HEAD {}", item.head_oid))
            && tree.lines().any(|line| line.starts_with("prunable "))
    });
    let missing =
        super::cortex_removal_exec::verify_absent_items(&[Path::new(&item.path).to_path_buf()])
            .pop()
            .ok_or("缺少路徑觀察")??;
    Ok((
        super::cortex_git::GitWorktreeFacts {
            id: item.id.clone(),
            head_oid: Some(head),
            identity_matches: Some(listed && gitdir == format!("{}/.git", item.path)),
            directory_exists: Some(!missing),
        },
        dir,
    ))
}

fn synthetic_clone_facts(
    item: &super::cortex_git::GitCloneRecord,
) -> super::cortex_git::CloneFacts {
    super::cortex_git::CloneFacts {
        path_fields: Some(vec![item.field.clone()]),
        heads: Some(vec![]),
        status_empty: Some(true),
        stash_count: Some(0),
    }
}

fn clone_facts(
    port: &dyn GitPort,
    record: &super::cortex_git::GitRecord,
    item: &super::cortex_git::GitCloneRecord,
) -> Result<super::cortex_git::CloneFacts, String> {
    use super::cortex_git::{CloneFacts, CloneHeadFacts, CloneReachabilityFacts};
    fn has_field(value: &serde_json::Value, field: &str, expected: &str) -> bool {
        match value {
            serde_json::Value::Object(map) => map.iter().any(|(key, value)| {
                (key == field && value.as_str() == Some(expected))
                    || has_field(value, field, expected)
            }),
            serde_json::Value::Array(values) => {
                values.iter().any(|v| has_field(v, field, expected))
            }
            _ => false,
        }
    }
    let bytes = std::fs::read(&item.jobs_path).map_err(|e| e.to_string())?;
    let jobs: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let fields = if has_field(&jobs, &item.field, &item.value) {
        vec![item.field.clone()]
    } else {
        vec![]
    };
    let excluded: Vec<_> = record
        .refs
        .iter()
        .filter(|r| r.common_dir == item.common_dir)
        .map(|r| r.ref_name.clone())
        .collect();
    let mut heads = Vec::new();
    for (ref_name, oid) in port.heads(Path::new(&item.path))? {
        let mut sources = Vec::new();
        if port.clone_unreachable_count(Path::new(&item.path), &oid)? == 0 {
            sources.push(CloneReachabilityFacts::RemoteRef(
                "refs/remotes/observed".into(),
            ));
        }
        if matches!(
            port.main_unreachable_count(Path::new(&item.common_dir), &oid, &excluded),
            Ok(0)
        ) {
            let retained = port.retained_refs(Path::new(&item.common_dir), &excluded)?;
            for name in &retained {
                let others: Vec<_> = excluded
                    .iter()
                    .chain(retained.iter().filter(|other| *other != name))
                    .cloned()
                    .collect();
                if matches!(
                    port.main_unreachable_count(Path::new(&item.common_dir), &oid, &others),
                    Ok(0)
                ) {
                    sources.push(CloneReachabilityFacts::MainRef(name.clone()));
                    break;
                }
            }
        }
        heads.push(CloneHeadFacts {
            ref_name,
            oid,
            sources: Some(sources),
        });
    }
    Ok(CloneFacts {
        path_fields: Some(fields),
        heads: Some(heads),
        status_empty: Some(port.status_empty(Path::new(&item.path))?),
        stash_count: Some(port.stash_count(Path::new(&item.path))?),
    })
}

/// 刪除目錄前持久化的身分：device、inode 與子項目名稱清單。
fn directory_original(device: u64, inode: u64, names: &[String]) -> serde_json::Value {
    serde_json::json!({
        "device": device,
        "inode": inode,
        "children": names,
    })
}

/// 續跑刪到一半的目錄：以 journal 保存的 original 核對身分，再以原清單續刪。
fn resume_directory_removal(
    root: &super::rooted::Root,
    name: &str,
    id: &str,
    journal: &mut dyn super::cortex_removal_exec::RemovalJournalPort,
) -> Result<(), String> {
    use super::cortex_removal::RemovalActionRecord;
    let action = RemovalActionRecord::Remove;
    let original = journal
        .original(id, &action)?
        .ok_or("目錄刪除意圖缺少原始身分，不續刪")?;
    let field = |key: &str| original.get(key).and_then(serde_json::Value::as_u64);
    let (device, inode) = (
        field("device").ok_or("原始身分缺少 device")?,
        field("inode").ok_or("原始身分缺少 inode")?,
    );
    let listed = original
        .get("children")
        .and_then(serde_json::Value::as_array)
        .ok_or("原始身分缺少子項目清單")?
        .iter()
        .map(|value| value.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .ok_or("原始子項目清單不是字串")?;
    let directory = root
        .observe(name, true)
        .map_err(|e| e.to_string())?
        .ok_or("目錄不存在")?;
    if directory.kind != super::rooted::RootedEntryKind::Directory
        || directory.device != device
        || directory.inode != inode
    {
        return Err("目錄身分與原紀錄不同".into());
    }
    for child in directory.children.ok_or("缺少目錄項目")? {
        let child = child
            .into_string()
            .map_err(|_| "子項目不是 UTF-8".to_owned())?;
        if !listed.contains(&child) {
            return Err("目錄出現原清單外的子項目".into());
        }
    }
    root.remove_inventory_dir(name, device, inode, &listed)
        .map_err(|e| e.to_string())
}

/// 依固定清單執行條件式 Git 清理。
pub fn execute_git(
    port: &dyn GitPort,
    record: &super::cortex_git::GitRecord,
    protected: &[String],
    journal: &mut dyn super::cortex_removal_exec::RemovalJournalPort,
) -> Result<(), String> {
    use super::cortex_git::{plan, GitFacts, GitOperationKind, GitRefFacts};
    use super::cortex_removal::RemovalActionRecord;
    use super::rooted::Root;
    let action = RemovalActionRecord::Remove;
    let mut refs = Vec::new();
    for item in &record.refs {
        let repo = Path::new(&item.common_dir);
        let actual = port.ref_oid(repo, &item.ref_name)?;
        let id = format!("git:delete_ref:{}", item.id);
        let intent = journal.intent(&id, &action)?;
        let completed = journal.completed(&id, &action)?;
        if completed && actual.is_some() {
            return Err("已刪除的 ref 再次出現".into());
        }
        let oid = if actual.is_none() && intent {
            Some(item.oid.clone())
        } else {
            actual
        };
        let checked_out = port.worktrees(repo)?.iter().any(|tree| {
            tree.lines()
                .any(|line| line.strip_prefix("branch ") == Some(&item.ref_name))
        });
        refs.push(GitRefFacts {
            id: item.id.clone(),
            oid,
            checked_out: Some(checked_out),
        });
    }
    let mut worktrees = Vec::new();
    let mut directories = std::collections::HashMap::new();
    let mut resuming_metadata = std::collections::HashSet::new();
    for item in &record.worktrees {
        let id = format!("git:remove_metadata:{}", item.id);
        let path = Path::new(&item.common_dir)
            .join("worktrees")
            .join(&item.metadata);
        let absent = super::cortex_removal_exec::verify_absent_items(&[path])
            .pop()
            .ok_or("缺少登記觀察")??;
        let intent = journal.intent(&id, &action)?;
        let half_removed = !absent && intent && !journal.completed(&id, &action)?;
        if half_removed {
            resuming_metadata.insert(item.id.clone());
        }
        if (absent && intent) || half_removed {
            worktrees.push(super::cortex_git::GitWorktreeFacts {
                id: item.id.clone(),
                head_oid: Some(item.head_oid.clone()),
                identity_matches: Some(true),
                directory_exists: Some(false),
            });
        } else {
            if journal.completed(&id, &action)? {
                return Err("已完成的登記再次出現".into());
            }
            let (facts, directory) = worktree_facts(port, item)?;
            directories.insert(item.id.clone(), directory);
            worktrees.push(facts);
        }
    }
    let mut clones = Vec::new();
    let mut clone_directories = std::collections::HashMap::new();
    let mut resuming_clones = std::collections::HashSet::new();
    for item in &record.clones {
        let path = Path::new(&item.path);
        let parent = path.parent().ok_or("clone 路徑錯誤")?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("clone 路徑錯誤")?;
        let root = Root::open(parent).map_err(|e| e.to_string())?;
        let observed = root.observe(name, true).map_err(|e| e.to_string())?;
        let id = format!("git:delete_clone:{}", item.id);
        let facts = if let Some(directory) = observed {
            if journal.completed(&id, &action)? {
                return Err("已刪除的 clone 再次出現".into());
            }
            if directory.kind != super::rooted::RootedEntryKind::Directory {
                return Err("clone 不是目錄".into());
            }
            if journal.intent(&id, &action)? {
                // 目錄刪到一半：不對半刪目錄執行 git，給合成事實，刪除階段以 original 核對。
                resuming_clones.insert(item.id.clone());
                synthetic_clone_facts(item)
            } else {
                clone_directories.insert(item.id.clone(), directory);
                clone_facts(port, record, item)?
            }
        } else if journal.intent(&id, &action)? {
            super::cortex_git::CloneFacts {
                path_fields: Some(vec![item.field.clone()]),
                heads: Some(vec![]),
                status_empty: Some(true),
                stash_count: Some(0),
            }
        } else {
            return Err("clone 不存在".into());
        };
        clones.push(super::cortex_git::GitCloneFacts {
            id: item.id.clone(),
            facts,
        });
    }
    let facts = GitFacts {
        refs,
        worktrees,
        clones,
    };
    let operations = plan(record, &facts, protected).map_err(str::to_owned)?;
    for operation in operations {
        if operation.kind == GitOperationKind::DeleteClone {
            let item = record
                .clones
                .iter()
                .find(|item| item.id == operation.id)
                .ok_or("clone 不存在")?;
            let id = format!("git:delete_clone:{}", item.id);
            let path = Path::new(&item.path);
            let root =
                Root::open(path.parent().ok_or("clone 路徑錯誤")?).map_err(|e| e.to_string())?;
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("clone 路徑錯誤")?;
            if resuming_clones.contains(&item.id) {
                resume_directory_removal(&root, name, &id, journal)?;
                journal.record_completed(&id, &action)?;
                continue;
            }
            let Some(expected) = clone_directories.get(&item.id) else {
                if root
                    .observe(name, true)
                    .map_err(|e| e.to_string())?
                    .is_some()
                {
                    return Err("已刪除的 clone 再次出現".into());
                }
                if !journal.completed(&id, &action)? {
                    journal.record_completed(&id, &action)?;
                }
                continue;
            };
            let current = clone_facts(port, record, item)?;
            if super::cortex_git::judge_clone(&current, record, &item.common_dir)
                .map_err(str::to_owned)?
                != super::cortex_git::CloneVerdict::Eligible
            {
                return Err("clone 已變動".into());
            }
            let before = facts
                .clones
                .iter()
                .find(|c| c.id == item.id)
                .ok_or("缺少 clone 事實")?;
            let before_heads = before.facts.heads.as_ref().ok_or("缺少 head")?;
            let current_heads = current.heads.as_ref().ok_or("缺少 head")?;
            if before_heads.len() != current_heads.len()
                || before_heads
                    .iter()
                    .zip(current_heads)
                    .any(|(a, b)| a.ref_name != b.ref_name || a.oid != b.oid)
            {
                return Err("clone head 已變動".into());
            }
            let directory = root
                .observe(name, true)
                .map_err(|e| e.to_string())?
                .ok_or("clone 不存在")?;
            if directory.device != expected.device
                || directory.inode != expected.inode
                || directory.children != expected.children
            {
                return Err("clone 目錄已變動".into());
            }
            let names = directory
                .children
                .ok_or("缺少目錄項目")?
                .into_iter()
                .map(|n| n.into_string().map_err(|_| "子項目不是 UTF-8".to_owned()))
                .collect::<Result<Vec<_>, _>>()?;
            journal.record_intent_original(
                &id,
                &action,
                directory_original(expected.device, expected.inode, &names),
            )?;
            root.remove_inventory_dir(name, expected.device, expected.inode, &names)
                .map_err(|e| e.to_string())?;
            journal.record_completed(&id, &action)?;
            continue;
        }
        if operation.kind == GitOperationKind::RemoveMetadata {
            let item = record
                .worktrees
                .iter()
                .find(|item| item.id == operation.id)
                .ok_or("登記不存在")?;
            let id = format!("git:remove_metadata:{}", item.id);
            if resuming_metadata.contains(&item.id) {
                let root = Root::open(&Path::new(&item.common_dir).join("worktrees"))
                    .map_err(|e| e.to_string())?;
                resume_directory_removal(&root, &item.metadata, &id, journal)?;
                journal.record_completed(&id, &action)?;
                continue;
            }
            if !directories.contains_key(&item.id) {
                let path = Path::new(&item.common_dir)
                    .join("worktrees")
                    .join(&item.metadata);
                if !super::cortex_removal_exec::verify_absent_items(&[path])
                    .pop()
                    .ok_or("缺少登記觀察")??
                {
                    return Err("已刪除的登記再次出現".into());
                }
                if !journal.completed(&id, &action)? {
                    journal.record_completed(&id, &action)?;
                }
                continue;
            }
            let (current, directory) = worktree_facts(port, item)?;
            let expected = directories.get(&item.id).ok_or("缺少登記身分")?;
            if current.head_oid.as_deref() != Some(&item.head_oid)
                || current.identity_matches != Some(true)
                || current.directory_exists != Some(false)
                || directory.device != expected.device
                || directory.inode != expected.inode
                || directory.children != expected.children
            {
                return Err("登記已變動".into());
            }
            let names = directory
                .children
                .ok_or("缺少目錄項目")?
                .into_iter()
                .map(|name| {
                    name.into_string()
                        .map_err(|_| "子項目不是 UTF-8".to_owned())
                })
                .collect::<Result<Vec<_>, _>>()?;
            let root = Root::open(&Path::new(&item.common_dir).join("worktrees"))
                .map_err(|e| e.to_string())?;
            journal.record_intent_original(
                &id,
                &action,
                directory_original(expected.device, expected.inode, &names),
            )?;
            root.remove_inventory_dir(&item.metadata, expected.device, expected.inode, &names)
                .map_err(|e| e.to_string())?;
            journal.record_completed(&id, &action)?;
            continue;
        }
        if operation.kind != GitOperationKind::DeleteRef {
            continue;
        }
        let item = record
            .refs
            .iter()
            .find(|item| item.id == operation.id)
            .ok_or("ref 不存在")?;
        let id = format!("git:delete_ref:{}", item.id);
        if journal.completed(&id, &action)? {
            continue;
        }
        let previous_intent = journal.intent(&id, &action)?;
        let actual = port.ref_oid(Path::new(&item.common_dir), &item.ref_name)?;
        match actual.as_deref() {
            Some(oid) if oid == item.oid => {
                journal.record_intent(&id, &action)?;
                port.delete_ref(Path::new(&item.common_dir), &item.ref_name, &item.oid)?;
            }
            None if previous_intent => (),
            _ => return Err("ref 已變動".into()),
        }
        journal.record_completed(&id, &action)?;
    }
    Ok(())
}
