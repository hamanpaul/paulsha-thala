//! 每次啟動只盤點第 1～4 類與擁有根；第 5 類全掃僅安裝時執行（owner 2026-12-16 Q21 (b)）。
//! 本切片未接線，接線由 b3 負責。

use super::{
    collect_container_mappings, collect_install_records, collect_nss, collect_processes,
    getent_lookup, DeploymentFacts,
};
use crate::config::DaemonConfig;
use crate::deployment::{
    judge_exclusivity, CandidateRangeFacts, ExclusivityVerdict, IncompleteReason, InventoryFacts,
    InventorySourceOutcome, ResourceKind, ResourceRecord,
};
use std::collections::BTreeSet;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

const NSS_TIMEOUT: Duration = Duration::from_secs(10);

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// 從設定欄位原值建立部署識別碼。
pub fn deployment_facts(
    config: &DaemonConfig,
    cgroup: Option<PathBuf>,
) -> io::Result<DeploymentFacts> {
    let mut facts = DeploymentFacts {
        cgroup,
        ..Default::default()
    };
    let mut add = |name: &str, (uid, gid): (u32, u32)| -> io::Result<()> {
        if uid == 0 || gid == 0 {
            return Err(invalid(format!("{name} 不可包含 ID 0")));
        }
        facts.uid_gids.entry(uid).or_default().insert(gid);
        facts.gids.insert(gid);
        Ok(())
    };
    if let Some(pair) = config.core_uid {
        add("core_uid", pair)?;
    }
    for pair in config.persona_uids.values() {
        add("persona_uids", *pair)?;
    }
    for pair in config.uid_pools.values().flatten() {
        add("uid_pools", *pair)?;
    }
    for (name, pair) in [
        ("discovery_uid", config.discovery_uid),
        ("forge_uid", config.forge_uid),
        ("release_probe_uid", config.release_probe_uid),
        ("judgment_uid", config.judgment_uid),
        ("judgment_proxy_uid", config.judgment_proxy_uid),
    ] {
        if let Some(pair) = pair {
            add(name, pair)?;
        }
    }
    Ok(facts)
}

/// 涵蓋所有設定 UID 與 GID 的範圍。
pub fn candidate_range(facts: &DeploymentFacts) -> io::Result<CandidateRangeFacts> {
    let mut ids = facts.uid_gids.keys().chain(facts.gids.iter()).copied();
    let first = ids.next().ok_or_else(|| invalid("設定沒有 UID 或 GID"))?;
    let (min, max) = ids.fold((first, first), |(min, max), id| (min.min(id), max.max(id)));
    CandidateRangeFacts::new(min, max).map_err(|e| invalid(e.to_string()))
}

/// 以詞法正規化設定路徑，列出本部署擁有根。
pub fn owned_roots(config: &DaemonConfig) -> io::Result<Vec<(String, PathBuf)>> {
    let p = &config.paths;
    let fields = [
        ("state_dir", &p.state_dir),
        ("runtime_root", &p.runtime_root),
        ("worktree_root", &p.worktree_root),
        ("isolation_root", &p.isolation_root),
        ("job_home_root", &p.job_home_root),
        ("skill_mount_root", &p.skill_mount_root),
        ("skills_root", &p.skills_root),
        ("skill_cache_root", &p.skill_cache_root),
        ("credential_source_home", &p.credential_source_home),
        ("release_root", &p.release_root),
        ("credential_source_dir", &p.credential_source_dir),
        ("credential_cache_dir", &p.credential_cache_dir),
        ("candidate_test_root", &p.candidate_test_root),
        ("job_tmp_root", &p.job_tmp_root),
        ("attempt_objects_root", &p.attempt_objects_root),
        ("release_probe_root", &p.release_probe_root),
        ("import_quarantine_root", &p.import_quarantine_root),
        ("program_root", &p.program_root),
        ("repo_dir", &config.repo_dir),
    ];
    let mut seen = BTreeSet::new();
    let mut roots = Vec::new();
    for (name, value) in fields {
        let path = Path::new(value);
        if !path.is_absolute() {
            return Err(invalid(format!("{name} 必須是絕對路徑")));
        }
        let mut normalized = PathBuf::from("/");
        for component in path.components() {
            match component {
                Component::Normal(part) => normalized.push(part),
                Component::ParentDir => {
                    normalized.pop();
                }
                _ => {}
            }
        }
        if name == "skills_root" {
            normalized.pop();
        }
        if normalized == Path::new("/") || normalized.as_os_str().is_empty() {
            return Err(invalid(format!("{name} 不可為根目錄")));
        }
        if seen.insert(normalized.clone()) {
            roots.push((name.to_owned(), normalized));
        }
    }
    Ok(roots)
}

/// 只檢查根目錄本身；遇到第一個問題立即回傳。
pub fn collect_owned_roots(
    roots: &[(String, PathBuf)],
    facts: &DeploymentFacts,
) -> InventorySourceOutcome {
    let mut records = Vec::new();
    for (name, path) in roots {
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                return InventorySourceOutcome::Incomplete(IncompleteReason::PermissionDenied)
            }
            Err(e) => {
                return InventorySourceOutcome::Incomplete(IncompleteReason::Other(format!(
                    "{name} {}：{e}",
                    path.display()
                )))
            }
        };
        let label = format!("{name} {}", path.display());
        if !meta.file_type().is_dir() {
            return InventorySourceOutcome::Incomplete(IncompleteReason::Other(format!(
                "{label} 不是目錄"
            )));
        }
        for (id, configured, uid) in [
            (meta.uid(), facts.uid_gids.contains_key(&meta.uid()), true),
            (meta.gid(), facts.gids.contains(&meta.gid()), false),
        ] {
            if id != 0 && !configured {
                return InventorySourceOutcome::Incomplete(IncompleteReason::Other(format!(
                    "{label} 擁有者 ID {id} 不屬於本部署"
                )));
            }
            if configured {
                records.push(ResourceRecord::new(
                    if uid {
                        ResourceKind::Uid(id)
                    } else {
                        ResourceKind::Gid(id)
                    },
                    label.clone(),
                    true,
                ));
            }
        }
    }
    InventorySourceOutcome::Complete(records)
}

/// 可注入的盤點路徑。
pub struct StartupPathFacts<'a> {
    pub proc_root: &'a Path,
    pub subuid: &'a Path,
    pub subgid: &'a Path,
    pub install_root: &'a Path,
    pub own_install: &'a Path,
}

/// 依序收集啟動所需來源並判定。
pub fn judge_startup<F>(
    facts: &DeploymentFacts,
    roots: &[(String, PathBuf)],
    paths: &StartupPathFacts<'_>,
    deadline: Instant,
    lookup: F,
) -> io::Result<ExclusivityVerdict>
where
    F: FnMut(&str, u32, Instant) -> Result<Option<String>, IncompleteReason>,
{
    let range = candidate_range(facts)?;
    let inventory = InventoryFacts {
        nss: collect_nss(facts, deadline, lookup),
        install_records: collect_install_records(paths.install_root, paths.own_install),
        containers: collect_container_mappings(facts, paths.proc_root, paths.subuid, paths.subgid),
        processes: collect_processes(facts, paths.proc_root),
        file_owners: collect_owned_roots(roots, facts),
    };
    Ok(judge_exclusivity(range, &inventory))
}

/// 以正式路徑及 NSS 查詢執行啟動盤點。
pub fn judge_configured_startup(
    config: &DaemonConfig,
    config_path: &Path,
) -> io::Result<ExclusivityVerdict> {
    let proc_root = Path::new("/proc");
    let facts = deployment_facts(
        config,
        crate::uid_lease::direct_process::deployment_cgroup_at(proc_root),
    )?;
    let roots = owned_roots(config)?;
    let own_install = config_path
        .parent()
        .ok_or_else(|| invalid("設定檔路徑沒有上層目錄"))?;
    let paths = StartupPathFacts {
        proc_root,
        subuid: Path::new("/etc/subuid"),
        subgid: Path::new("/etc/subgid"),
        install_root: Path::new("/etc/thala"),
        own_install,
    };
    judge_startup(
        &facts,
        &roots,
        &paths,
        Instant::now() + NSS_TIMEOUT,
        getent_lookup,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DaemonConfig;

    fn config(root: &str) -> DaemonConfig {
        serde_json::from_value(serde_json::json!({
            "paths": {"state_dir":root,"state_db":root,"runtime_root":root,"worktree_root":root,
                "isolation_root":root,"job_home_root":root,"skill_mount_root":root,"skills_root":format!("{root}/skills/current"),
                "skill_cache_root":root,"credential_source_home":root,"monitor_endpoint":root},
            "repo_dir":root,"harness_tables":[],"persona_uids":{},"core_uid":[23003,23003],
            "same_uid_execution_enabled":false,"discovery_concurrency":1,"launch_quota_max_age_secs":0,
            "job_timeout_secs":{},"gate_timeout_secs":0,"straggler_grace_secs":0,"kill_grace_secs":0,
            "retention_secs":0,"tick_interval_ms":1,"worktree_capacity":1,
            "job_git_identity":["Test","test@example.invalid"],"powershell_bin":"pwsh",
            "inherited_env":{},"toolchain_executables":{}
        })).unwrap()
    }

    #[test]
    fn configuration_and_roots() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path().to_str().unwrap());
        cfg.discovery_uid = Some((23001, 23004));
        let facts = deployment_facts(&cfg, None).unwrap();
        assert_eq!(
            facts.uid_gids[&23001].iter().copied().collect::<Vec<_>>(),
            vec![23004]
        );
        let range = candidate_range(&facts).unwrap();
        assert_eq!((range.start(), range.end()), (23001, 23012));
        let roots = owned_roots(&cfg).unwrap();
        assert!(roots.iter().any(|(_, p)| p == &dir.path().join("skills")));
        cfg.paths.state_dir = "/".into();
        assert!(owned_roots(&cfg)
            .unwrap_err()
            .to_string()
            .contains("state_dir"));
        cfg.discovery_uid = Some((0, 1));
        assert!(deployment_facts(&cfg, None)
            .unwrap_err()
            .to_string()
            .contains("discovery_uid"));
    }
    #[test]
    fn owned_roots_lists_every_field_and_deduplicates() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path().to_str().unwrap());
        cfg.paths.state_dir = dir.path().join("state_dir").to_string_lossy().into_owned();
        cfg.paths.runtime_root = dir
            .path()
            .join("runtime_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.worktree_root = dir
            .path()
            .join("worktree_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.isolation_root = dir
            .path()
            .join("isolation_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.job_home_root = dir
            .path()
            .join("job_home_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.skill_mount_root = dir
            .path()
            .join("skill_mount_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.skill_cache_root = dir
            .path()
            .join("skill_cache_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.credential_source_home = dir
            .path()
            .join("credential_source_home")
            .to_string_lossy()
            .into_owned();
        cfg.paths.release_root = dir
            .path()
            .join("release_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.credential_source_dir = dir
            .path()
            .join("credential_source_dir")
            .to_string_lossy()
            .into_owned();
        cfg.paths.credential_cache_dir = dir
            .path()
            .join("credential_cache_dir")
            .to_string_lossy()
            .into_owned();
        cfg.paths.candidate_test_root = dir
            .path()
            .join("candidate_test_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.job_tmp_root = dir
            .path()
            .join("job_tmp_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.attempt_objects_root = dir
            .path()
            .join("attempt_objects_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.release_probe_root = dir
            .path()
            .join("release_probe_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.import_quarantine_root = dir
            .path()
            .join("import_quarantine_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.program_root = dir
            .path()
            .join("program_root")
            .to_string_lossy()
            .into_owned();
        cfg.paths.skills_root = dir
            .path()
            .join("skills/current")
            .to_string_lossy()
            .into_owned();
        cfg.repo_dir = dir.path().join("repo").to_string_lossy().into_owned();
        let expected = vec![
            ("state_dir".to_string(), dir.path().join("state_dir")),
            ("runtime_root".to_string(), dir.path().join("runtime_root")),
            (
                "worktree_root".to_string(),
                dir.path().join("worktree_root"),
            ),
            (
                "isolation_root".to_string(),
                dir.path().join("isolation_root"),
            ),
            (
                "job_home_root".to_string(),
                dir.path().join("job_home_root"),
            ),
            (
                "skill_mount_root".to_string(),
                dir.path().join("skill_mount_root"),
            ),
            (
                "skill_cache_root".to_string(),
                dir.path().join("skill_cache_root"),
            ),
            (
                "credential_source_home".to_string(),
                dir.path().join("credential_source_home"),
            ),
            ("release_root".to_string(), dir.path().join("release_root")),
            (
                "credential_source_dir".to_string(),
                dir.path().join("credential_source_dir"),
            ),
            (
                "credential_cache_dir".to_string(),
                dir.path().join("credential_cache_dir"),
            ),
            (
                "candidate_test_root".to_string(),
                dir.path().join("candidate_test_root"),
            ),
            ("job_tmp_root".to_string(), dir.path().join("job_tmp_root")),
            (
                "attempt_objects_root".to_string(),
                dir.path().join("attempt_objects_root"),
            ),
            (
                "release_probe_root".to_string(),
                dir.path().join("release_probe_root"),
            ),
            (
                "import_quarantine_root".to_string(),
                dir.path().join("import_quarantine_root"),
            ),
            ("program_root".to_string(), dir.path().join("program_root")),
            ("skills_root".to_string(), dir.path().join("skills")),
            ("repo_dir".to_string(), dir.path().join("repo")),
        ];
        let roots = owned_roots(&cfg).unwrap();
        assert_eq!(
            roots.iter().cloned().collect::<BTreeSet<_>>(),
            expected.into_iter().collect()
        );
        assert!(!roots
            .iter()
            .any(|(_, p)| p == Path::new(&cfg.paths.skills_root)));
        cfg.repo_dir = cfg.paths.state_dir.clone();
        let roots = owned_roots(&cfg).unwrap();
        assert_eq!(roots.len(), 18);
        assert_eq!(
            roots
                .iter()
                .filter(|(_, p)| p == Path::new(&cfg.repo_dir))
                .count(),
            1
        );
    }
    #[test]
    fn roots_and_composition() {
        use crate::deployment::InventorySourceKind;
        use std::os::unix::fs::{symlink, MetadataExt};
        let dir = tempfile::tempdir().unwrap();
        let metadata = std::fs::metadata(dir.path()).unwrap();
        let mut facts = DeploymentFacts::default();
        facts
            .uid_gids
            .entry(metadata.uid())
            .or_default()
            .insert(metadata.gid());
        facts.gids.insert(metadata.gid());
        facts.uid_gids.entry(23001).or_default().insert(23004);
        facts.gids.insert(23004);
        let roots = vec![("test_root".to_string(), dir.path().to_path_buf())];
        let label = format!("test_root {}", dir.path().display());
        assert_eq!(
            collect_owned_roots(&roots, &facts),
            InventorySourceOutcome::Complete(vec![
                ResourceRecord::new(ResourceKind::Uid(metadata.uid()), &label, true),
                ResourceRecord::new(ResourceKind::Gid(metadata.gid()), &label, true),
            ])
        );
        assert_eq!(
            collect_owned_roots(
                &[("root".into(), PathBuf::from("/"))],
                &DeploymentFacts::default()
            ),
            InventorySourceOutcome::Complete(vec![])
        );
        let link = dir.path().join("link");
        symlink(dir.path(), &link).unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        for path in [link, file] {
            assert!(matches!(
                collect_owned_roots(&[("test".into(), path)], &facts),
                InventorySourceOutcome::Incomplete(IncompleteReason::Other(_))
            ));
        }
        assert_eq!(
            collect_owned_roots(&[("missing".into(), dir.path().join("missing"))], &facts),
            InventorySourceOutcome::Complete(vec![])
        );
        let proc_root = dir.path().join("proc");
        std::fs::create_dir(&proc_root).unwrap();
        let missing = dir.path().join("missing");
        let paths = StartupPathFacts {
            proc_root: &proc_root,
            subuid: &missing,
            subgid: &missing,
            install_root: &missing,
            own_install: &missing,
        };
        let mut queries = Vec::new();
        let verdict = judge_startup(
            &facts,
            &roots,
            &paths,
            Instant::now() + Duration::from_secs(10),
            |db, id, _| {
                queries.push((db.to_string(), id));
                Ok(None)
            },
        )
        .unwrap();
        assert_eq!(verdict, ExclusivityVerdict::Exclusive);
        let expected: Vec<_> = facts
            .uid_gids
            .keys()
            .map(|id| ("passwd".to_string(), *id))
            .chain(facts.gids.iter().map(|id| ("group".to_string(), *id)))
            .collect();
        assert_eq!(queries, expected);
        let collision = |_: &str, id, _: Instant| {
            if id == 23001 {
                Ok(Some("test:x:23001:1:test:/tmp:/bin/false".into()))
            } else {
                Ok(None)
            }
        };
        assert!(
            matches!(judge_startup(&facts, &roots, &paths, Instant::now() + Duration::from_secs(10), collision).unwrap(), ExclusivityVerdict::Collision { collisions, .. } if collisions.iter().any(|c| c.source == InventorySourceKind::Nss))
        );
        if metadata.uid() != 0 || metadata.gid() != 0 {
            let mut other = DeploymentFacts::default();
            other.uid_gids.entry(23001).or_default().insert(23004);
            other.gids.insert(23004);
            let verdict = judge_startup(
                &other,
                &roots,
                &paths,
                Instant::now() + Duration::from_secs(10),
                |_, _, _| Ok(None),
            )
            .unwrap();
            assert!(
                matches!(verdict, ExclusivityVerdict::Unproven { unproven } if unproven.iter().any(|u| u.source == InventorySourceKind::FileOwners))
            );
            let verdict = judge_startup(
                &other,
                &roots,
                &paths,
                Instant::now() + Duration::from_secs(10),
                collision,
            )
            .unwrap();
            assert!(
                matches!(verdict, ExclusivityVerdict::Collision { unproven, .. } if unproven.iter().any(|u| u.source == InventorySourceKind::FileOwners))
            );
        } // root 擁有的目錄允許 ID 0，無法測出擁有者不符。
    }
    #[test]
    fn configured_ids_and_path_validation() {
        use thala_domain::{job::UidPoolKind, persona::Persona};
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path().to_str().unwrap());
        for persona in Persona::all() {
            cfg.persona_uids.insert(*persona, (23001, 23004));
        }
        let facts = deployment_facts(&cfg, None).unwrap();
        assert_eq!(
            facts.uid_gids.keys().copied().collect::<Vec<_>>(),
            vec![23001, 23003, 23012]
        );
        assert_eq!(
            facts.gids.iter().copied().collect::<Vec<_>>(),
            vec![23003, 23004, 23012]
        );
        cfg.uid_pools
            .insert(UidPoolKind::Builder, vec![(24000, 24001)]);
        cfg.discovery_uid = Some((25000, 25001));
        let facts = deployment_facts(&cfg, None).unwrap();
        assert!(facts.uid_gids.contains_key(&24000) && facts.gids.contains(&25001));
        cfg.uid_pools.insert(UidPoolKind::Builder, vec![(1, 0)]);
        assert!(deployment_facts(&cfg, None)
            .unwrap_err()
            .to_string()
            .contains("uid_pools"));
        cfg.uid_pools.clear();
        cfg.release_probe_uid = Some((0, 1));
        assert!(deployment_facts(&cfg, None)
            .unwrap_err()
            .to_string()
            .contains("release_probe_uid"));
        cfg.release_probe_uid = None;
        cfg.persona_uids.insert(Persona::Builder, (1, 0));
        assert!(deployment_facts(&cfg, None)
            .unwrap_err()
            .to_string()
            .contains("persona_uids"));
        cfg.paths.state_dir = "relative".into();
        assert!(owned_roots(&cfg)
            .unwrap_err()
            .to_string()
            .contains("state_dir"));
        cfg.paths.state_dir = format!("{}/a/../normalized", dir.path().display());
        assert!(owned_roots(&cfg)
            .unwrap()
            .iter()
            .any(|(_, path)| path == &dir.path().join("normalized")));
    }
}
