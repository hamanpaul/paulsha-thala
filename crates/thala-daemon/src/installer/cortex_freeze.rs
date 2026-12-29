//! 唯讀蒐集固定清冊的主機身分。
use super::cortex_disable::{validate_disable_inventory, DisableEntryKind};
use super::cortex_inventory::{build_executable, EntryKind, SymlinkIdentityRecord};
use super::cortex_removal::{plan_removal, RemovalIdentityRecord};
use super::host::{checked_path, io_error, read_cortex_config};
use super::InstallerError;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

fn expand(path: &str, home: &Path) -> PathBuf {
    path.strip_prefix("~/")
        .map_or_else(|| PathBuf::from(path), |p| home.join(p))
}

fn git(home: &Path, path: Option<&std::ffi::OsStr>, args: &[String]) -> Result<String, InstallerError> {
    let path = path.ok_or_else(|| io_error("缺少 PATH"))?;
    let result = Command::new("git")
        .env_clear()
        .env("PATH", path)
        .env("HOME", home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .output()
        .map_err(io_error)?;
    if !result.status.success() {
        return Err(io_error("git rev-parse 失敗"));
    }
    Ok(String::from_utf8(result.stdout)
        .map_err(io_error)?
        .trim()
        .to_owned())
}

fn fill(value: &mut String, observed: String) -> Result<(), InstallerError> {
    if value.is_empty() {
        *value = observed;
    } else if *value != observed {
        return Err(io_error("觀察值不符"));
    }
    Ok(())
}

pub fn freeze(draft: &Path, out: &Path, path: Option<&std::ffi::OsStr>) -> Result<String, InstallerError> {
    let (mut config, _) = read_cortex_config(draft)?;
    let home = &config.adapter.home;
    for entry in &mut config.adapter.inventory.entries {
        if matches!(entry.kind, EntryKind::GitRef) {
            continue;
        }
        let path = expand(&entry.path, home);
        checked_path(path.parent().ok_or_else(|| io_error("缺少父目錄"))?)?;
        let meta = fs::symlink_metadata(&path).map_err(io_error)?;
        let ty = meta.file_type();
        let valid = match entry.kind {
            EntryKind::File => ty.is_file(),
            EntryKind::Directory | EntryKind::EmptyDirectory | EntryKind::Worktree => ty.is_dir(),
            EntryKind::Symlink => ty.is_symlink(),
            EntryKind::Socket => ty.is_socket(),
            EntryKind::GitRef => unreachable!(),
        };
        if !valid {
            return Err(io_error("清冊路徑型別不符"));
        }
        match entry.kind {
            EntryKind::Directory | EntryKind::EmptyDirectory => {
                let mut names = Vec::new();
                for child in fs::read_dir(&path).map_err(io_error)? {
                    let child = child.map_err(io_error)?;
                    let name = child
                        .file_name()
                        .into_string()
                        .map_err(|_| io_error("子項名稱不是 UTF-8"))?;
                    names.push(format!("{}/{}", entry.path, name));
                }
                names.sort_unstable();
                if entry.kind == EntryKind::EmptyDirectory && !names.is_empty() {
                    return Err(io_error("目錄不是空的"));
                }
                if entry.kind == EntryKind::Directory {
                    if entry.children.is_empty() {
                        entry.children = names;
                    } else {
                        for child in &entry.children {
                            let child = expand(child, home);
                            checked_path(child.parent().ok_or_else(|| io_error("缺少父目錄"))?)?;
                            fs::symlink_metadata(child).map_err(io_error)?;
                        }
                    }
                }
            }
            EntryKind::Symlink => {
                let target = fs::read_link(&path)
                    .map_err(io_error)?
                    .into_os_string()
                    .into_string()
                    .map_err(|_| io_error("連結目標不是 UTF-8"))?;
                let link = entry.symlink.get_or_insert_with(|| SymlinkIdentityRecord {
                    link_identity: String::new(),
                    target: String::new(),
                });
                fill(&mut link.target, target)?;
                if link.link_identity.is_empty() {
                    link.link_identity = format!("dev:{}:ino:{}", meta.dev(), meta.ino());
                }
            }
            _ => (),
        }
    }
    let normalize = |value: &mut String| -> Result<(), InstallerError> {
        *value = expand(value, home)
            .into_os_string()
            .into_string()
            .map_err(|_| io_error("Git 路徑不是 UTF-8"))?;
        Ok(())
    };
    for r in &mut config.adapter.git.refs {
        normalize(&mut r.common_dir)?;
    }
    for w in &mut config.adapter.git.worktrees {
        normalize(&mut w.common_dir)?;
        normalize(&mut w.path)?;
    }
    for c in &mut config.adapter.git.clones {
        normalize(&mut c.path)?;
        normalize(&mut c.common_dir)?;
        normalize(&mut c.jobs_path)?;
        normalize(&mut c.value)?;
    }
    let check_directory = |path: &str| -> Result<(), InstallerError> {
        let path = Path::new(path);
        checked_path(path)?;
        if !fs::symlink_metadata(path).map_err(io_error)?.is_dir() {
            return Err(io_error("Git 目錄型別不符"));
        }
        Ok(())
    };
    for w in &config.adapter.git.worktrees {
        check_directory(&w.common_dir)?;
        check_directory(&w.path)?;
    }
    for c in &config.adapter.git.clones {
        check_directory(&c.path)?;
        check_directory(&c.common_dir)?;
        checked_path(Path::new(&c.jobs_path))?;
        if !fs::symlink_metadata(&c.jobs_path).map_err(io_error)?.is_file() {
            return Err(io_error("Git jobs 檔案型別不符"));
        }
    }
    for r in &mut config.adapter.git.refs {
        let dir = expand(&r.common_dir, home);
        check_directory(&r.common_dir)?;
        let observed = git(
            home,
            path,
            &[
                format!("--git-dir={}", dir.display()),
                "rev-parse".into(),
                "--verify".into(),
                format!("{}^{{object}}", r.ref_name),
            ],
        )?;
        fill(&mut r.oid, observed)?;
    }
    for w in &mut config.adapter.git.worktrees {
        let dir = expand(&w.path, home);
        checked_path(&dir)?;
        if !fs::symlink_metadata(&dir).map_err(io_error)?.is_dir() {
            return Err(io_error("worktree 型別不符"));
        }
        let observed = git(
            home,
            path,
            &[
                "-C".into(),
                dir.to_string_lossy().into_owned(),
                "rev-parse".into(),
                "--verify".into(),
                "HEAD".into(),
            ],
        )?;
        fill(&mut w.head_oid, observed)?;
    }
    let inventory =
        build_executable(&config.adapter.inventory).map_err(|e| io_error(format!("{e:?}")))?;
    validate_disable_inventory(&config.adapter.disable_inventory)
        .map_err(|e| io_error(format!("{e:?}")))?;
    super::cortex_git::validate(
        &config.adapter.git,
        &config.adapter.inventory.protected_paths,
    )
    .map_err(io_error)?;
    let mut clones = HashSet::new();
    let mut entries = Vec::new();
    for item in inventory.entries {
        let entry = item.entry();
        if let Some(id) = &entry.git_item {
            let path = expand(&entry.path, home);
            let matches = match entry.kind {
                EntryKind::Directory => {
                    clones.insert(id.clone())
                        && config
                            .adapter
                            .git
                            .clones
                            .iter()
                            .any(|c| c.id == *id && expand(&c.path, home) == path)
                }
                EntryKind::GitRef => config
                    .adapter
                    .git
                    .refs
                    .iter()
                    .any(|r| r.id == *id && r.ref_name == entry.path),
                EntryKind::Worktree => config
                    .adapter
                    .git
                    .worktrees
                    .iter()
                    .any(|w| w.id == *id && expand(&w.path, home) == path),
                _ => false,
            };
            if !matches {
                return Err(io_error("Git 清冊不一致"));
            }
        } else {
            entries.push(item);
        }
    }
    if clones.len() != config.adapter.git.clones.len() {
        return Err(io_error("Git clone 清冊不一致"));
    }
    let disabled: Vec<_> = config
        .adapter
        .disable_inventory
        .entries
        .iter()
        .filter_map(|e| match &e.kind {
            DisableEntryKind::ProgramCopy { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect();
    let home_str = home.to_str().ok_or_else(|| io_error("HOME 不是 UTF-8"))?;
    super::cortex_removal_exec::validate_disabled_paths(&entries, home_str, &disabled)
        .map_err(io_error)?;
    let steps = plan_removal(&entries, home_str, &disabled).map_err(io_error)?;
    let mut ids = HashSet::new();
    for step in steps {
        checked_path(step.path.parent().ok_or_else(|| io_error("缺少父目錄"))?)?;
        let meta = fs::symlink_metadata(&step.path).map_err(io_error)?;
        let identity = RemovalIdentityRecord {
            device: meta.dev(),
            inode: meta.ino(),
        };
        if let Some(existing) = config.adapter.identities.get(&step.id) {
            if existing != &identity {
                return Err(io_error("身分不符"));
            }
        }
        config.adapter.identities.insert(step.id.clone(), identity);
        ids.insert(step.id);
    }
    if config.adapter.identities.keys().any(|id| !ids.contains(id)) {
        return Err(io_error("未知身分"));
    }
    let value = serde_json::to_value(&config).map_err(io_error)?;
    let mut bytes = serde_json::to_vec_pretty(&value).map_err(io_error)?;
    bytes.push(b'\n');
    checked_path(out)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(out)
        .map_err(io_error)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(io_error)?;
    file.write_all(&bytes).map_err(io_error)?;
    drop(file);
    let (_, digest) = read_cortex_config(out)?;
    Ok(digest)
}
