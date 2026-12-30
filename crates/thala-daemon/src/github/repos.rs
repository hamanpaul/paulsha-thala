//! 清單模式共用一個 forge worker 與 API 視窗。只在送出時取回原有的 GitHub 物件鍵。
use std::collections::BTreeMap;

use super::{
    forge_doctor_for, schedule_periodic_for, service_selected_pending, store_error,
    ForgeAccessRecord, ForgeError, ForgeObjectKey, ForgePort, ForgeRefreshIntent,
    ForgeRefreshReason, GhCli, Seq,
};
use crate::config::{DaemonConfig, DeploymentKind};
use rusqlite::Connection;
use std::io;
use thala_domain::job::JobIsolation;
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_store::connection::StoreError;

pub(crate) fn enabled(access: &ForgeAccessRecord) -> bool {
    access.hourly_request_limit > 0
        && access.repo_slug.split('/').count() == 2
        && access.repo_slug.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && !part.contains("..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
}

impl DaemonConfig {
    /// 允許同 UID 的部署仍可能以分離 UID 執行，依 daemon 實際採用的隔離模式判斷。
    pub(crate) fn forge_not_applicable(&self, isolation: Option<JobIsolation>) -> bool {
        cfg!(unix)
            && self.deployment == DeploymentKind::Local
            && isolation == Some(JobIsolation::SameUidOptIn)
            && self.forge_uid.is_none()
    }

    /// 沿用唯一的 GitHub API 視窗。清單模式採有效設定中最小的上限，不依 repo 數放大。
    pub(crate) fn forge_hourly_limit(&self) -> Option<u32> {
        if self.repos.is_empty() {
            return self
                .forge
                .as_ref()
                .map(|access| access.hourly_request_limit);
        }
        self.repos
            .iter()
            .filter_map(|repo| repo.forge.as_ref())
            .filter(|access| enabled(access))
            .map(|access| access.hourly_request_limit)
            .min()
    }
}

/// 只信已登記的對應。舊 PR 與 M5 issue 只有 slug，須能唯一定位才可使用對應的憑證。
pub(crate) fn route<'a>(config: &'a DaemonConfig, key: &ForgeObjectKey) -> Option<&'a str> {
    let (repo_id, raw) = match key.repo_object() {
        Some((id, raw)) => (Some(id), raw),
        None => (None, key.0.as_str()),
    };
    let slug = if raw == "provider:github" {
        None
    } else {
        let object = raw.strip_prefix("pr:").or_else(|| {
            if repo_id.is_none() {
                raw.strip_prefix("issue:")
            } else {
                None
            }
        })?;
        let (slug, number) = object.rsplit_once('#')?;
        if number.is_empty()
            || !number.bytes().all(|b| b.is_ascii_digit())
            || number.parse::<u64>().is_err()
        {
            return None;
        }
        Some(slug)
    };
    let mut matches = config.repos.iter().filter(|repo| {
        !repo_id.is_some_and(|id| id != repo.repo_id)
            && repo
                .forge
                .as_ref()
                .is_some_and(|access| !slug.is_some_and(|s| s != access.repo_slug))
    });
    let repo = matches.next()?;
    matches.next().is_none().then_some(repo.repo_id.as_str())
}

/// 清單模式手動刷新每個已登記的 forge，重複請求交給 store 的未服務唯一鍵去重。
pub fn request_manual_refresh(
    connection: &Connection,
    config: &DaemonConfig,
) -> Result<usize, StoreError> {
    let provider = ForgeObjectKey("provider:github".into());
    let request = |key| {
        thala_store::write::request_forge_refresh(
            connection,
            &ForgeRefreshIntent {
                key,
                reason: ForgeRefreshReason::Manual,
                claim: None,
                requested_seq: Seq(0),
            },
        )
        .map(usize::from)
    };
    if config.repos.is_empty() {
        return request(provider);
    }
    config
        .repos
        .iter()
        .filter(|repo| repo.forge.is_some())
        .map(|repo| request(provider.for_repo(&repo.repo_id)))
        .sum()
}

pub(super) fn service<F, P>(
    connection: &Connection,
    config: &DaemonConfig,
    mut now: F,
    mut open: impl FnMut(&ForgeAccessRecord) -> Result<P, ForgeError>,
) -> io::Result<()>
where
    F: FnMut() -> u64,
    P: ForgePort,
{
    let Some(limit) = config.forge_hourly_limit() else {
        return Ok(());
    };
    let mut ports = BTreeMap::new();
    for repo in &config.repos {
        let Some(access) = repo.forge.as_ref().filter(|access| enabled(access)) else {
            continue;
        };
        schedule_periodic_for(connection, access, Some(&repo.repo_id), now())?;
        // 單一憑證不可用時保留該 repo 的待辦，其他 repo 仍依全域請求順序服務。
        match open(access) {
            Ok(port) => {
                let mut effective = access.clone();
                effective.hourly_request_limit = limit;
                ports.insert(repo.repo_id.as_str(), (effective, port));
            }
            Err(_) => {
                // 共用紀錄只描述 worker。health 依上方排入的各 repo 待辦和最後成功資料判定。
                thala_store::write::record_refresh_freshness(
                    connection,
                    thala_domain::release::RefreshKind::ForgeRefresh,
                    now(),
                    Some("forge refresh failed"),
                )
                .map_err(store_error)?;
            }
        }
    }
    service_selected_pending(connection, now, |key| {
        let (access, port) = ports.get(route(config, key)?)?;
        Some((access, port as &dyn ForgePort))
    })
}

/// 逐一指出設定、憑證或額度阻塞的 repo。保留舊版單 repo 的診斷文字。
pub fn doctor_entries(
    connection: &Connection,
    config: &DaemonConfig,
    isolation: Option<JobIsolation>,
    now: u64,
) -> Vec<DoctorEntry> {
    crate::monitor::m4::forge::configure(config);
    let same_uid_without_forge_uid = config.forge_not_applicable(isolation);
    let not_applicable = || DoctorEntry {
        kind: DoctorKind::ForgeNotApplicable,
        claim: None,
        job: None,
        detail: "同 UID 直接部署未設定獨立的 forge UID，PR 與 issue 的 snapshot 不會更新。".into(),
    };
    if config.repos.is_empty() {
        if same_uid_without_forge_uid && config.forge.as_ref().is_some_and(enabled) {
            return vec![not_applicable()];
        }
        return super::doctor_entry(connection, config, now)
            .into_iter()
            .collect();
    }
    let limit = config.forge_hourly_limit();
    config
        .repos
        .iter()
        .filter_map(|repo| {
            let access = repo.forge.as_ref()?;
            let degraded = |detail| DoctorEntry {
                kind: DoctorKind::ForgeDegraded,
                claim: None,
                job: None,
                detail,
            };
            let mut entry = if !enabled(access) {
                degraded("forge 設定無效".to_owned())
            } else if same_uid_without_forge_uid {
                not_applicable()
            } else if let Err(error) = GhCli::from_config(config, access) {
                degraded(format!("forge 憑證無法使用，{error}"))
            } else {
                forge_doctor_for(connection, limit?, now, |key| {
                    route(config, key) == Some(repo.repo_id.as_str())
                })?
            };
            entry.detail = format!("repo {} {}", repo.repo_id, entry.detail);
            Some(entry)
        })
        .collect()
}
