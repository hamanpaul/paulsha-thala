//! 同 UID 直接部署只更新登記。程序即使在不同輪看到原子換檔，也不能沿用舊路由。
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thala_domain::digest::Digest;

use crate::config::{load_runtime_config, DaemonConfig, RepoRegistrationRecord};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoConfigRecord {
    pub(crate) global: Digest,
    pub(crate) repos: BTreeMap<String, Digest>,
}

impl RepoConfigRecord {
    // 以檔案載入的設定為準。daemon 啟動後還會解析執行檔、補入環境及正規化端點。
    pub(crate) fn new(path: &Path, config: &DaemonConfig) -> io::Result<Self> {
        let mut raw = serde_json::to_value(config)?;
        for key in ["repo_dir", "repo_id", "forge", "repos"] {
            raw.as_object_mut().unwrap().remove(key);
        }
        let global = Digest::of(&(path.canonicalize()?, raw));
        let repos = config
            .registrations()
            .map(|r| (r.repo_id.clone(), Digest::of(&r)))
            .collect();
        Ok(Self { global, repos })
    }
}

#[derive(Serialize, Deserialize)]
pub struct RepoReportRecord<T> {
    #[serde(flatten)]
    pub status: T,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_config: Option<RepoConfigRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoReloadRecord {
    path: PathBuf,
    applied: RepoConfigRecord,
    seen: Option<(u64, std::time::SystemTime)>,
    error: Option<String>,
}

fn version(path: &Path) -> io::Result<(u64, std::time::SystemTime)> {
    let metadata = path.metadata()?;
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&metadata);
    #[cfg(not(unix))]
    let inode = 0;
    Ok((inode, metadata.modified()?))
}

impl DaemonConfig {
    pub(crate) fn registrations(&self) -> impl Iterator<Item = RepoRegistrationRecord> + '_ {
        self.repos
            .iter()
            .cloned()
            .chain(self.repos.is_empty().then(|| RepoRegistrationRecord {
                repo_id: self.repo_id.clone(),
                repo_dir: self.repo_dir.clone(),
                forge: self.forge.clone(),
                target_branch: None,
            }))
    }

    pub fn watch_repos(&mut self, path: &Path) -> io::Result<()> {
        if crate::gates::supports_sync(self) {
            self.repo_reload = Some(RepoReloadRecord {
                applied: RepoConfigRecord::new(path, self)?,
                path: path.to_owned(),
                // 首輪再確認一次，避免漏掉啟動讀檔至開始監看之間的換檔。
                seen: None,
                error: None,
            });
        }
        Ok(())
    }

    pub fn applied_repos(&self) -> Option<RepoConfigRecord> {
        self.repo_reload.as_ref().map(|watch| watch.applied.clone())
    }

    pub fn reload_repos(&mut self) -> bool {
        let Some(watch) = &mut self.repo_reload else {
            return false;
        };
        let load = || -> io::Result<_> {
            let current = version(&watch.path)?;
            if watch.seen == Some(current) && watch.error.is_none() {
                return Ok(None);
            }
            let next = load_runtime_config(&watch.path)?;
            let summary = RepoConfigRecord::new(&watch.path, &next)?;
            if summary.global != watch.applied.global {
                return Err(io::Error::other("全域設定有變更，請先重啟服務"));
            }
            if next.repos.is_empty()
                && (self.repo_dir != next.repo_dir
                    || self.repo_id != next.repo_id
                    || self.forge != next.forge)
                || !self.repos.is_empty()
                    && next.repos.iter().any(|r| {
                        watch
                            .applied
                            .repos
                            .get(&r.repo_id)
                            .is_some_and(|v| *v != Digest::of(r))
                    })
                || self.repos.is_empty()
                    && !next.repos.is_empty()
                    && !next.repos.iter().any(|r| {
                        r.repo_dir == self.repo_dir
                            && (self.repo_id.is_empty() || r.repo_id == self.repo_id)
                            && r.forge == self.forge
                            && r.target_branch.is_none()
                    })
            {
                return Err(io::Error::other("只允許增減 repo 或保留原 repo 轉成清單"));
            }
            Ok(Some((current, next, summary)))
        };
        match load() {
            Ok(None) => false,
            Ok(Some((current, next, summary))) => {
                watch.seen = Some(current);
                watch.error = None;
                if summary == watch.applied && self.repos.is_empty() == next.repos.is_empty() {
                    return false;
                }
                watch.applied = summary;
                self.repo_dir = next.repo_dir;
                self.repo_id = next.repo_id;
                self.forge = next.forge;
                self.repos = next.repos;
                true
            }
            Err(error) => {
                let message = error.to_string();
                if watch.error.as_ref() != Some(&message) {
                    eprintln!("保留上次有效的 repo 登記，{message}");
                    watch.error = Some(message);
                }
                false
            }
        }
    }

    /// 取到 repo 鎖後若剛好跨過換檔，下輪以新設定重查。失效的外部編輯不阻斷舊工作。
    pub(crate) fn registration_changed(&self) -> bool {
        self.repo_reload.as_ref().is_some_and(|watch| {
            watch.error.is_none() && version(&watch.path).is_ok_and(|v| Some(v) != watch.seen)
        })
    }
}
