//! 本部署以設定的 UID 與主要 GID 對回 NSS；空成員群組視為本部署。
//! 容器對映與程序以部署 cgroup 對回；保留對映一律屬於外部。
//! 每次啟動只做第 1～4 類加擁有根檢查，全掃只在安裝時（owner 2026-12-16 Q21 (b)）；本張未接線，接線在 b3。
#![cfg(target_os = "linux")]

use super::{IncompleteReason, InventorySourceOutcome, ResourceKind, ResourceRecord};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// 本部署的設定識別碼與 cgroup。
#[derive(Debug, Clone, Default)]
pub struct DeploymentFacts {
    pub uid_gids: BTreeMap<u32, BTreeSet<u32>>,
    pub gids: BTreeSet<u32>,
    pub cgroup: Option<PathBuf>,
}

/// 依設定 ID 逐一點查系統 NSS。
pub fn collect_nss<F>(
    facts: &DeploymentFacts,
    deadline: Instant,
    mut lookup: F,
) -> InventorySourceOutcome
where
    F: FnMut(&str, u32, Instant) -> Result<Option<String>, IncompleteReason>,
{
    let mut records = Vec::new();
    for (db, id) in facts
        .uid_gids
        .keys()
        .map(|id| ("passwd", *id))
        .chain(facts.gids.iter().map(|id| ("group", *id)))
    {
        if Instant::now() >= deadline {
            return InventorySourceOutcome::Incomplete(IncompleteReason::Timeout);
        }
        let result = lookup(db, id, deadline);
        if Instant::now() >= deadline {
            return InventorySourceOutcome::Incomplete(IncompleteReason::Timeout);
        }
        let line = match result {
            Ok(Some(line)) => line,
            Ok(None) => continue,
            Err(e) => return InventorySourceOutcome::Incomplete(e),
        };
        let fields: Vec<_> = line.trim_end_matches('\n').split(':').collect();
        let expected = if db == "passwd" { 7 } else { 4 };
        if fields.len() != expected
            || fields[0].is_empty()
            || fields[2].parse::<u32>() != Ok(id)
            || line.lines().count() != 1
        {
            return InventorySourceOutcome::Incomplete(IncompleteReason::Other(
                "NSS 輸出格式錯誤".into(),
            ));
        }
        let (kind, ours) = if db == "passwd" {
            let Ok(gid) = fields[3].parse::<u32>() else {
                return InventorySourceOutcome::Incomplete(IncompleteReason::Other(
                    "NSS 輸出格式錯誤".into(),
                ));
            };
            (ResourceKind::Uid(id), facts.uid_gids[&id].contains(&gid))
        } else {
            (ResourceKind::Gid(id), fields[3].is_empty())
        };
        records.push(ResourceRecord::new(kind, format!("NSS {db} {id}"), ours));
    }
    InventorySourceOutcome::Complete(records)
}

/// 以系統 getent 查詢，期限到時終止並回收子程序。
pub fn getent_lookup(
    db: &str,
    id: u32,
    deadline: Instant,
) -> Result<Option<String>, IncompleteReason> {
    let mut command = Command::new("/usr/bin/getent");
    command.arg(db).arg(id.to_string());
    lookup_command(&mut command, deadline)
}

fn lookup_command(
    command: &mut Command,
    deadline: Instant,
) -> Result<Option<String>, IncompleteReason> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| IncompleteReason::Other("無法啟動 getent".into()))?;
    let mut stdout = child.stdout.take().expect("stdout 已設定為管線");
    if crate::platform::unix::release_probe_nonblocking(&stdout).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(IncompleteReason::Other("getent 輸出讀取失敗".into()));
    }
    let wait = crate::platform::child_exit_waiter(&child);
    let mut bytes = Vec::new();
    let mut eof = false;
    let mut status = None;
    loop {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(IncompleteReason::Timeout);
        }
        if !eof {
            let mut buffer = [0; 4096];
            match stdout.read(&mut buffer) {
                Ok(0) => eof = true,
                Ok(n) => bytes.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(IncompleteReason::Other("getent 輸出讀取失敗".into()));
                }
            }
        }
        if status.is_none() {
            match child.try_wait() {
                Ok(value) => status = value,
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(IncompleteReason::Other("getent 等待失敗".into()));
                }
            }
        }
        if eof && status.is_some() {
            break;
        }
        let interval =
            Duration::from_millis(5).min(deadline.saturating_duration_since(Instant::now()));
        if eof {
            wait(interval);
        } else {
            crate::platform::unix::wait_io(&stdout, rustix::event::PollFlags::IN, interval);
        }
    }
    let status = status.expect("已取得子程序狀態");
    match status.code() {
        Some(2) => Ok(None),
        Some(0) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| IncompleteReason::Other("getent 輸出格式錯誤".into())),
        _ => Err(IncompleteReason::Other("getent 查詢失敗".into())),
    }
}

fn io_reason(error: io::Error) -> IncompleteReason {
    if error.kind() == io::ErrorKind::PermissionDenied {
        IncompleteReason::PermissionDenied
    } else {
        IncompleteReason::Other(format!("安裝紀錄讀取失敗：{}", error.kind()))
    }
}

/// 其他部署格式尚未定義；不讀內容，也不跟隨子目錄 symlink。
pub fn collect_install_records(root: &Path, own: &Path) -> InventorySourceOutcome {
    fn scan(root: &Path, own: &Path) -> Result<(), IncompleteReason> {
        let entries = match std::fs::read_dir(root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(io_reason(e)),
        };
        for entry in entries {
            let entry = entry.map_err(io_reason)?;
            let path = entry.path();
            if path == own
                || !std::fs::symlink_metadata(&path)
                    .map_err(io_reason)?
                    .file_type()
                    .is_dir()
            {
                continue;
            }
            match std::fs::symlink_metadata(path.join("deployment.json")) {
                Ok(_) => {
                    return Err(IncompleteReason::Other(
                        "其他 Thala 部署的安裝紀錄格式未定義，無法核對".into(),
                    ))
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(io_reason(e)),
            }
        }
        Ok(())
    }
    match scan(root, own) {
        Ok(()) => InventorySourceOutcome::Complete(vec![]),
        Err(e) => InventorySourceOutcome::Incomplete(e),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn lookup_deadline_covers_running_child_and_inherited_stdout() {
        for script in ["exec sleep 5", "sleep 5 & exit 0"] {
            let start = Instant::now();
            let mut command = Command::new("/bin/sh");
            command.arg("-c").arg(script);
            let result = lookup_command(&mut command, start + Duration::from_millis(150));
            assert_eq!(result, Err(IncompleteReason::Timeout));
            assert!(start.elapsed() < Duration::from_secs(2));
        }
    }
    #[test]
    fn lookup_drains_output_and_checks_status_even_after_eof() {
        let lookup = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            lookup_command(&mut command, Instant::now() + Duration::from_secs(5))
        };
        assert_eq!(
            lookup("printf '%131072s' x").unwrap().unwrap(),
            format!("{}x", " ".repeat(131_071))
        );
        assert_eq!(lookup("printf x; exec 1>&-; exit 2").unwrap(), None);
        assert_eq!(
            lookup("exec 1>&-; exit 4"),
            Err(IncompleteReason::Other("getent 查詢失敗".into()))
        );
    }

    #[test]
    fn nss_and_records() {
        let facts = DeploymentFacts {
            uid_gids: [(10, [20].into_iter().collect())].into_iter().collect(),
            gids: [20].into_iter().collect(),
            cgroup: None,
        };
        let mut calls = vec![];
        let result = collect_nss(
            &facts,
            Instant::now() + Duration::from_secs(1),
            |db, id, _| {
                calls.push((db.to_owned(), id));
                Ok(Some(
                    if db == "passwd" {
                        "x:x:10:20::/:/bin/false"
                    } else {
                        "x:x:20:"
                    }
                    .into(),
                ))
            },
        );
        assert_eq!(calls, [("passwd".into(), 10), ("group".into(), 20)]);
        assert!(
            matches!(result, InventorySourceOutcome::Complete(ref r) if r.len()==2 && r.iter().all(|r| r.ours))
        );
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            collect_install_records(&root.path().join("missing"), root.path()),
            InventorySourceOutcome::Complete(vec![])
        );
    }
    #[test]
    fn failures_and_judgments() {
        use crate::deployment::{
            judge_exclusivity, CandidateRangeFacts, ExclusivityVerdict, InventoryFacts,
        };
        let facts = DeploymentFacts {
            uid_gids: [
                (10, [20].into_iter().collect()),
                (12, [22].into_iter().collect()),
            ]
            .into_iter()
            .collect(),
            gids: [20, 22].into_iter().collect(),
            cgroup: None,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let collision = collect_nss(&facts, deadline, |db, id, _| {
            Ok(match (db, id) {
                ("passwd", 10) => Some("a:x:10:99::/:/bin/false".into()),
                ("group", 20) => Some("b:x:20:member".into()),
                _ => None,
            })
        });
        assert!(
            matches!(&collision, InventorySourceOutcome::Complete(r) if r.len()==2 && r.iter().all(|r| !r.ours))
        );
        let verdict = |nss, install_records| {
            judge_exclusivity(
                CandidateRangeFacts::new(10, 22).unwrap(),
                &InventoryFacts {
                    nss,
                    install_records,
                    containers: InventorySourceOutcome::Complete(vec![]),
                    processes: InventorySourceOutcome::Complete(vec![]),
                    file_owners: InventorySourceOutcome::Complete(vec![]),
                },
            )
        };
        assert!(matches!(
            verdict(collision, InventorySourceOutcome::Complete(vec![])),
            ExclusivityVerdict::Collision { .. }
        ));
        let err = collect_nss(&facts, deadline, |_, _, _| {
            Err(IncompleteReason::Other("error".into()))
        });
        assert!(matches!(
            verdict(err, InventorySourceOutcome::Complete(vec![])),
            ExclusivityVerdict::Unproven { .. }
        ));
        assert_eq!(
            verdict(
                InventorySourceOutcome::Complete(vec![]),
                InventorySourceOutcome::Complete(vec![])
            ),
            ExclusivityVerdict::Exclusive
        );
        assert_eq!(
            collect_nss(
                &facts,
                Instant::now() - Duration::from_secs(1),
                |_, _, _| panic!()
            ),
            InventorySourceOutcome::Incomplete(IncompleteReason::Timeout)
        );
        assert!(matches!(
            collect_nss(&facts, deadline, |_, _, _| Ok(Some("bad".into()))),
            InventorySourceOutcome::Incomplete(IncompleteReason::Other(_))
        ));
    }

    #[test]
    fn collected_records_determine_exclusivity() {
        use crate::deployment::{
            judge_exclusivity, CandidateRangeFacts, ExclusivityVerdict, InventoryFacts,
        };
        let facts = DeploymentFacts {
            uid_gids: [(10, [20].into_iter().collect())].into_iter().collect(),
            gids: [20].into_iter().collect(),
            cgroup: None,
        };
        let nss = collect_nss(
            &facts,
            Instant::now() + Duration::from_secs(5),
            |db, _, _| {
                Ok(Some(
                    if db == "passwd" {
                        "x:x:10:20::/:/bin/false"
                    } else {
                        "x:x:20:"
                    }
                    .into(),
                ))
            },
        );
        let tmp = tempfile::tempdir().unwrap();
        let own = tmp.path().join("own");
        std::fs::create_dir(&own).unwrap();
        std::fs::write(own.join("deployment.json"), b"test").unwrap();
        let verdict = |install_records| {
            judge_exclusivity(
                CandidateRangeFacts::new(10, 20).unwrap(),
                &InventoryFacts {
                    nss: nss.clone(),
                    install_records,
                    containers: InventorySourceOutcome::Complete(vec![]),
                    processes: InventorySourceOutcome::Complete(vec![]),
                    file_owners: InventorySourceOutcome::Complete(vec![]),
                },
            )
        };
        assert_eq!(
            verdict(collect_install_records(tmp.path(), &own)),
            ExclusivityVerdict::Exclusive
        );
        let other = tmp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("deployment.json"), b"test").unwrap();
        assert!(matches!(
            verdict(collect_install_records(tmp.path(), &own)),
            ExclusivityVerdict::Unproven { .. }
        ));
    }

    #[test]
    fn record_directories() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("records");
        let own = root.join("own");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("deployment.json"), b"test").unwrap();
        let external = tmp.path().join("external");
        std::fs::create_dir(&external).unwrap();
        std::fs::write(external.join("deployment.json"), b"test").unwrap();
        symlink(&external, root.join("link")).unwrap();
        assert_eq!(
            collect_install_records(&root, &own),
            InventorySourceOutcome::Complete(vec![])
        );
        std::fs::create_dir(root.join("other")).unwrap();
        std::fs::write(root.join("other/deployment.json"), b"test").unwrap();
        assert!(matches!(
            collect_install_records(&root, &own),
            InventorySourceOutcome::Incomplete(IncompleteReason::Other(_))
        ));
    }

    #[test]
    #[ignore = "需要 Linux root、CI 帳號 23001／群組 23004；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn real_getent_accounts() {
        let mut facts = DeploymentFacts {
            uid_gids: [(23001, [23004].into_iter().collect())]
                .into_iter()
                .collect(),
            gids: [23004].into_iter().collect(),
            cgroup: None,
        };
        let InventorySourceOutcome::Complete(records) = collect_nss(
            &facts,
            Instant::now() + Duration::from_secs(10),
            getent_lookup,
        ) else {
            panic!("NSS 不完整")
        };
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|r| r.ours));
        facts.uid_gids.insert(23001, [23001].into_iter().collect());
        let InventorySourceOutcome::Complete(records) = collect_nss(
            &facts,
            Instant::now() + Duration::from_secs(10),
            getent_lookup,
        ) else {
            panic!("NSS 不完整")
        };
        assert!(records
            .iter()
            .any(|r| r.kind == ResourceKind::Uid(23001) && !r.ours));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod process_inventory_tests {
    use super::*;
    use std::fs;

    #[test]
    fn mapping_and_process_are_reconciled() {
        let tmp = tempfile::tempdir().unwrap();
        let proc = tmp.path().join("proc");
        let pid = proc.join("123");
        fs::create_dir_all(&pid).unwrap();
        fs::write(pid.join("uid_map"), "0 23001 1\n").unwrap();
        fs::write(pid.join("gid_map"), "0 0 4294967295\n").unwrap();
        fs::write(pid.join("cgroup"), "0::/deployment/child\n").unwrap();
        fs::write(pid.join("status"), "State:\tS\nUid:\t23001 23001 23001 23001\nGid:\t23004 23004 23004 23004\nGroups:\t23004\n").unwrap();
        fs::write(
            pid.join("stat"),
            "123 (test) S 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 42\n",
        )
        .unwrap();
        let facts = DeploymentFacts {
            uid_gids: [(23001, [23004].into_iter().collect())]
                .into_iter()
                .collect(),
            gids: [23004].into_iter().collect(),
            cgroup: Some("/deployment".into()),
        };
        let mappings = collect_container_mappings(
            &facts,
            &proc,
            &tmp.path().join("subuid"),
            &tmp.path().join("subgid"),
        );
        assert!(
            matches!(mappings, InventorySourceOutcome::Complete(ref r) if r.len() == 1 && r[0].ours)
        );
        let processes = collect_processes(&facts, &proc);
        assert!(
            matches!(processes, InventorySourceOutcome::Complete(ref r) if r.iter().any(|x| x.ours && x.label.contains("123") && x.label.contains("42")))
        );
    }
}

fn inventory_error(e: io::Error) -> IncompleteReason {
    if e.kind() == io::ErrorKind::PermissionDenied {
        IncompleteReason::PermissionDenied
    } else {
        IncompleteReason::Other(format!("盤點讀取失敗：{}", e.kind()))
    }
}

fn process_dirs(root: &Path) -> Result<Vec<PathBuf>, IncompleteReason> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(root).map_err(inventory_error)? {
        let entry = entry.map_err(inventory_error)?;
        if entry.file_name().to_string_lossy().parse::<u32>().is_ok() {
            paths.push(entry.path());
        }
    }
    Ok(paths)
}

fn mapping(start: u32, count: u32, facts: &DeploymentFacts, uid: bool) -> Option<ResourceKind> {
    let end = start.saturating_add(count - 1);
    let matches = if uid {
        facts.uid_gids.keys().any(|id| (start..=end).contains(id))
    } else {
        facts.gids.iter().any(|id| (start..=end).contains(id))
    };
    matches.then_some(ResourceKind::Mapping { start, end })
}

fn group_ours(facts: &DeploymentFacts, text: &str) -> Result<bool, IncompleteReason> {
    let group = facts
        .cgroup
        .as_ref()
        .ok_or_else(|| IncompleteReason::Other("無法判定部署 cgroup".into()))?;
    let process = crate::uid_lease::direct_process::parse_cgroup(text)
        .ok_or_else(|| IncompleteReason::Other("無法判定程序 cgroup".into()))?;
    Ok(crate::uid_lease::direct_process::cgroup_contains(
        group, &process,
    ))
}

/// 收集執行中的對映及保留的 subuid／subgid。
pub fn collect_container_mappings(
    facts: &DeploymentFacts,
    proc_root: &Path,
    subuid: &Path,
    subgid: &Path,
) -> InventorySourceOutcome {
    fn scan(
        facts: &DeploymentFacts,
        proc_root: &Path,
        subuid: &Path,
        subgid: &Path,
    ) -> Result<Vec<ResourceRecord>, IncompleteReason> {
        let mut records = Vec::new();
        for dir in process_dirs(proc_root)? {
            let result = (|| -> Result<Vec<ResourceRecord>, IncompleteReason> {
                let mut found = Vec::new();
                for (file, uid) in [("uid_map", true), ("gid_map", false)] {
                    let text = std::fs::read_to_string(dir.join(file)).map_err(inventory_error)?;
                    if text.trim().is_empty() {
                        return Err(IncompleteReason::UnrecognizedContainerMapping);
                    }
                    for line in text.lines() {
                        let nums: Vec<u32> = line
                            .split_whitespace()
                            .map(str::parse)
                            .collect::<Result<_, _>>()
                            .map_err(|_| IncompleteReason::UnrecognizedContainerMapping)?;
                        if nums.len() != 3 || nums[2] == 0 {
                            return Err(IncompleteReason::UnrecognizedContainerMapping);
                        }
                        if nums == [0, 0, u32::MAX] {
                            continue;
                        }
                        if let Some(kind) = mapping(nums[1], nums[2], facts, uid) {
                            found.push(kind);
                        }
                    }
                }
                if found.is_empty() {
                    return Ok(vec![]);
                }
                let text = std::fs::read_to_string(dir.join("cgroup")).map_err(inventory_error)?;
                let ours = group_ours(facts, &text)?;
                Ok(found
                    .into_iter()
                    .map(|kind| {
                        ResourceRecord::new(
                            kind,
                            format!("程序 {} 對映", dir.file_name().unwrap().to_string_lossy()),
                            ours,
                        )
                    })
                    .collect())
            })();
            match result {
                Ok(items) => records.extend(items),
                Err(IncompleteReason::Other(ref s)) if !dir.exists() && !s.is_empty() => continue,
                Err(e) => return Err(e),
            }
        }
        for (path, uid) in [(subuid, true), (subgid, false)] {
            let text = match std::fs::read_to_string(path) {
                Ok(t) => t,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(inventory_error(e)),
            };
            for line in text.lines() {
                let fields: Vec<_> = line.split(':').collect();
                if fields.len() != 3 || fields[0].is_empty() {
                    return Err(IncompleteReason::UnrecognizedContainerMapping);
                }
                let start: u32 = fields[1]
                    .parse()
                    .map_err(|_| IncompleteReason::UnrecognizedContainerMapping)?;
                let count: u32 = fields[2]
                    .parse()
                    .map_err(|_| IncompleteReason::UnrecognizedContainerMapping)?;
                if count == 0 {
                    return Err(IncompleteReason::UnrecognizedContainerMapping);
                }
                if let Some(kind) = mapping(start, count, facts, uid) {
                    records.push(ResourceRecord::new(kind, "保留容器對映", false));
                }
            }
        }
        Ok(records)
    }
    match scan(facts, proc_root, subuid, subgid) {
        Ok(r) => InventorySourceOutcome::Complete(r),
        Err(e) => InventorySourceOutcome::Incomplete(e),
    }
}

/// 收集符合設定識別碼的程序與其 identity。
pub fn collect_processes(facts: &DeploymentFacts, proc_root: &Path) -> InventorySourceOutcome {
    fn scan(facts: &DeploymentFacts, root: &Path) -> Result<Vec<ResourceRecord>, IncompleteReason> {
        let mut records = Vec::new();
        for dir in process_dirs(root)? {
            let result = (|| -> io::Result<(String, String)> {
                Ok((
                    std::fs::read_to_string(dir.join("status"))?,
                    std::fs::read_to_string(dir.join("stat"))?,
                ))
            })();
            let (status, stat) = match result {
                Ok(v) => v,
                Err(e) if crate::isolation_run::proc_entry_vanished(&e) => continue,
                Err(e) => return Err(inventory_error(e)),
            };
            let mut uid = None;
            let mut gid = None;
            let mut groups = None;
            let mut state = None;
            for line in status.lines() {
                if let Some((key, value)) = line.split_once(':') {
                    match key {
                        "Uid" | "Gid" | "Groups" => {
                            let values: Vec<u32> = value
                                .split_whitespace()
                                .map(str::parse)
                                .collect::<Result<_, _>>()
                                .map_err(|_| {
                                    IncompleteReason::Other("程序 status 格式錯誤".into())
                                })?;
                            if key != "Groups" && values.len() != 4 {
                                return Err(IncompleteReason::Other("程序 status 格式錯誤".into()));
                            }
                            match key {
                                "Uid" => uid = Some(values),
                                "Gid" => gid = Some(values),
                                _ => groups = Some(values),
                            }
                        }
                        "State" => state = value.split_whitespace().next(),
                        _ => {}
                    }
                }
            }
            let bad = || IncompleteReason::Other("程序 status 格式錯誤".into());
            let mut found = BTreeSet::new();
            for id in uid.ok_or_else(bad)? {
                if facts.uid_gids.contains_key(&id) {
                    found.insert((true, id));
                }
            }
            for id in gid
                .ok_or_else(bad)?
                .into_iter()
                .chain(groups.ok_or_else(bad)?)
            {
                if facts.gids.contains(&id) {
                    found.insert((false, id));
                }
            }
            let state = state.ok_or_else(bad)?;
            if !matches!(
                state,
                "R" | "S" | "D" | "Z" | "T" | "t" | "X" | "x" | "K" | "W" | "P" | "I"
            ) {
                return Err(bad());
            }
            if found.is_empty() {
                continue;
            }
            if state == "Z" {
                return Err(IncompleteReason::Other("殭屍程序無法對回".into()));
            }
            let start = stat
                .rsplit_once(')')
                .and_then(|(_, s)| s.split_whitespace().nth(19))
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or_else(|| IncompleteReason::Other("程序 stat 格式錯誤".into()))?;
            let text = match std::fs::read_to_string(dir.join("cgroup")) {
                Ok(text) => text,
                Err(e) if crate::isolation_run::proc_entry_vanished(&e) => continue,
                Err(e) => return Err(inventory_error(e)),
            };
            let ours = group_ours(facts, &text)?;
            for (is_uid, id) in found {
                let kind = if is_uid {
                    ResourceKind::Uid(id)
                } else {
                    ResourceKind::Gid(id)
                };
                records.push(ResourceRecord::new(
                    kind,
                    format!(
                        "程序 {} start time {start}",
                        dir.file_name().unwrap().to_string_lossy()
                    ),
                    ours,
                ));
            }
        }
        Ok(records)
    }
    match scan(facts, proc_root) {
        Ok(r) => InventorySourceOutcome::Complete(r),
        Err(e) => InventorySourceOutcome::Incomplete(e),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod real_process_inventory_tests {
    use super::*;
    use std::os::unix::process::CommandExt;

    #[test]
    #[ignore = "需要 Linux root、CI 帳號 23001／群組 23004 與非根 cgroup v2；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn real_proc_cgroup_identity() {
        let group = crate::uid_lease::direct_process::deployment_cgroup_at(Path::new("/proc"))
            .expect("需要非根 cgroup v2");
        let mut child = Command::new("sleep")
            .arg("30")
            .uid(23001)
            .gid(23004)
            .spawn()
            .unwrap();
        struct Reap(std::process::Child);
        impl Drop for Reap {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let pid = child.id();
        let _ = &mut child;
        let _reap = Reap(child);
        let mut facts = DeploymentFacts {
            uid_gids: [(23001, [23004].into_iter().collect())]
                .into_iter()
                .collect(),
            gids: [23004].into_iter().collect(),
            cgroup: Some(group),
        };
        for ours in [true, false] {
            if !ours {
                facts.cgroup = Some("/nonexistent-thala-test-cgroup".into());
            }
            let InventorySourceOutcome::Complete(records) =
                collect_processes(&facts, Path::new("/proc"))
            else {
                panic!("程序盤點不完整")
            };
            assert!(records.iter().any(|r| r.kind == ResourceKind::Uid(23001)
                && r.ours == ours
                && r.label.contains(&format!("程序 {pid} "))));
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod inventory_failure_tests {
    use super::*;
    use crate::deployment::{
        judge_exclusivity, CandidateRangeFacts, ExclusivityVerdict, InventoryFacts,
    };
    use std::fs;

    #[test]
    fn invalid_process_states_are_unproven() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proc");
        let pid = root.join("123");
        fs::create_dir_all(&pid).unwrap();
        fs::write(
            pid.join("stat"),
            "123 (test) S 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 42\n",
        )
        .unwrap();
        fs::write(pid.join("cgroup"), "0::/ours\n").unwrap();
        let facts = DeploymentFacts {
            uid_gids: [(23001, [23004].into_iter().collect())]
                .into_iter()
                .collect(),
            gids: [23004].into_iter().collect(),
            cgroup: Some("/ours".into()),
        };
        for state in ["garbage", "ZZ", "Q"] {
            fs::write(
                pid.join("status"),
                format!("State: {state}\nUid: 23001 23001 23001 23001\nGid: 1 1 1 1\nGroups:\n"),
            )
            .unwrap();
            let processes = collect_processes(&facts, &root);
            assert!(matches!(
                processes,
                InventorySourceOutcome::Incomplete(IncompleteReason::Other(_))
            ));
            let verdict = judge_exclusivity(
                CandidateRangeFacts::new(23000, 23010).unwrap(),
                &InventoryFacts {
                    nss: InventorySourceOutcome::Complete(vec![]),
                    install_records: InventorySourceOutcome::Complete(vec![]),
                    containers: InventorySourceOutcome::Complete(vec![]),
                    processes,
                    file_owners: InventorySourceOutcome::Complete(vec![]),
                },
            );
            assert!(matches!(verdict, ExclusivityVerdict::Unproven { .. }));
        }
    }

    #[test]
    fn mappings_and_processes_fail_closed_and_affect_judgment() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proc");
        let pid = root.join("123");
        fs::create_dir_all(&pid).unwrap();
        let subuid = tmp.path().join("subuid");
        let subgid = tmp.path().join("subgid");
        let mut facts = DeploymentFacts {
            uid_gids: [(23001, [23004].into_iter().collect())]
                .into_iter()
                .collect(),
            gids: [23004].into_iter().collect(),
            cgroup: Some("/ours".into()),
        };
        fs::write(pid.join("uid_map"), "0 0 4294967295\n").unwrap();
        fs::write(pid.join("gid_map"), "0 0 4294967295\n").unwrap();
        fs::write(pid.join("cgroup"), "0::/external\n").unwrap();
        let containers = || collect_container_mappings(&facts, &root, &subuid, &subgid);
        assert_eq!(containers(), InventorySourceOutcome::Complete(vec![]));
        fs::write(&subuid, "x:100000:65536\nx:23000:10\n").unwrap();
        let collision = containers();
        assert!(
            matches!(&collision, InventorySourceOutcome::Complete(r) if r.len() == 1 && !r[0].ours)
        );
        fs::write(&subuid, "bad\n").unwrap();
        assert_eq!(
            containers(),
            InventorySourceOutcome::Incomplete(IncompleteReason::UnrecognizedContainerMapping)
        );
        fs::remove_file(&subuid).unwrap();
        fs::write(pid.join("uid_map"), "0 23001 1\n").unwrap();
        assert!(
            matches!(containers(), InventorySourceOutcome::Complete(r) if r.len() == 1 && !r[0].ours)
        );
        facts.cgroup = None;
        assert!(matches!(
            collect_container_mappings(&facts, &root, &subuid, &subgid),
            InventorySourceOutcome::Incomplete(IncompleteReason::Other(_))
        ));
        fs::write(
            pid.join("status"),
            "State:\tS\nUid:\t1 1 1 1\nGid:\t1 1 1 1\nGroups:\t23004\n",
        )
        .unwrap();
        fs::write(
            pid.join("stat"),
            "123 (test) S 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 42\n",
        )
        .unwrap();
        let unproven = collect_processes(&facts, &root);
        assert!(matches!(
            unproven,
            InventorySourceOutcome::Incomplete(IncompleteReason::Other(_))
        ));
        facts.cgroup = Some("/ours".into());
        let processes = collect_processes(&facts, &root);
        assert!(
            matches!(&processes, InventorySourceOutcome::Complete(r) if r.len() == 1 && !r[0].ours)
        );
        fs::write(
            pid.join("status"),
            "State:\tZ\nUid:\t23001 23001 23001 23001\nGid:\t1 1 1 1\nGroups:\n",
        )
        .unwrap();
        assert!(matches!(
            collect_processes(&facts, &root),
            InventorySourceOutcome::Incomplete(IncompleteReason::Other(_))
        ));
        fs::write(pid.join("status"), "State:\tS\nGid:\t1 1 1 1\nGroups:\n").unwrap();
        assert!(matches!(
            collect_processes(&facts, &root),
            InventorySourceOutcome::Incomplete(IncompleteReason::Other(_))
        ));
        fs::remove_file(pid.join("status")).unwrap();
        assert_eq!(
            collect_processes(&facts, &root),
            InventorySourceOutcome::Complete(vec![])
        );
        let verdict = |containers, processes| {
            judge_exclusivity(
                CandidateRangeFacts::new(23000, 23010).unwrap(),
                &InventoryFacts {
                    nss: InventorySourceOutcome::Complete(vec![]),
                    install_records: InventorySourceOutcome::Complete(vec![]),
                    containers,
                    processes,
                    file_owners: InventorySourceOutcome::Complete(vec![]),
                },
            )
        };
        assert!(matches!(
            verdict(collision, InventorySourceOutcome::Complete(vec![])),
            ExclusivityVerdict::Collision { .. }
        ));
        assert!(matches!(
            verdict(InventorySourceOutcome::Complete(vec![]), unproven),
            ExclusivityVerdict::Unproven { .. }
        ));
        assert_eq!(
            verdict(
                InventorySourceOutcome::Complete(vec![]),
                InventorySourceOutcome::Complete(vec![])
            ),
            ExclusivityVerdict::Exclusive
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod repair_tests {
    use super::*;
    use crate::deployment::{
        judge_exclusivity, CandidateRangeFacts, ExclusivityVerdict, InventoryFacts,
    };
    use std::fs;

    #[test]
    fn independent_paths_and_cgroup_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proc");
        let pid = root.join("123");
        fs::create_dir_all(&pid).unwrap();
        let mut facts = DeploymentFacts {
            uid_gids: [(23001, [23004].into_iter().collect())]
                .into_iter()
                .collect(),
            gids: [23004].into_iter().collect(),
            cgroup: Some("/ours".into()),
        };
        let subuid = tmp.path().join("subuid");
        let subgid = tmp.path().join("subgid");
        let maps =
            |facts: &DeploymentFacts| collect_container_mappings(facts, &root, &subuid, &subgid);
        fs::write(pid.join("uid_map"), "0 0 4294967295\n").unwrap();
        fs::write(pid.join("gid_map"), "0 0 4294967295\n").unwrap();
        fs::write(pid.join("cgroup"), "0::/ours/child\n").unwrap();
        for file in ["uid_map", "gid_map"] {
            for invalid in ["bad\n", "0 23001 0\n"] {
                fs::write(pid.join(file), invalid).unwrap();
                assert_eq!(
                    maps(&facts),
                    InventorySourceOutcome::Incomplete(
                        IncompleteReason::UnrecognizedContainerMapping
                    )
                );
            }
            fs::write(pid.join(file), "0 100000 5\n").unwrap();
            assert_eq!(maps(&facts), InventorySourceOutcome::Complete(vec![]));
            fs::write(pid.join(file), "0 0 4294967295\n").unwrap();
        }
        fs::write(pid.join("uid_map"), "0 23001 1\n").unwrap();
        let ours_maps = maps(&facts);
        assert!(
            matches!(&ours_maps, InventorySourceOutcome::Complete(r) if r.len() == 1 && r[0].ours)
        );
        fs::write(
            pid.join("stat"),
            "123 (test) S 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 42\n",
        )
        .unwrap();
        for (status, expected) in [
            (
                "State: S\nUid: 1 23001 1 1\nGid: 1 1 1 1\nGroups:\n",
                ResourceKind::Uid(23001),
            ),
            (
                "State: S\nUid: 1 1 1 1\nGid: 1 23004 1 1\nGroups:\n",
                ResourceKind::Gid(23004),
            ),
            (
                "State: S\nUid: 1 1 1 1\nGid: 1 1 1 1\nGroups: 23004\n",
                ResourceKind::Gid(23004),
            ),
        ] {
            fs::write(pid.join("status"), status).unwrap();
            assert!(
                matches!(collect_processes(&facts, &root), InventorySourceOutcome::Complete(r) if r.len() == 1 && r[0].kind == expected && r[0].ours && r[0].label.contains("123") && r[0].label.contains("42"))
            );
        }
        let ours_processes = collect_processes(&facts, &root);
        let verdict = judge_exclusivity(
            CandidateRangeFacts::new(23000, 23010).unwrap(),
            &InventoryFacts {
                nss: InventorySourceOutcome::Complete(vec![]),
                install_records: InventorySourceOutcome::Complete(vec![]),
                containers: ours_maps,
                processes: ours_processes,
                file_owners: InventorySourceOutcome::Complete(vec![]),
            },
        );
        assert_eq!(verdict, ExclusivityVerdict::Exclusive);
        facts.cgroup = None;
        fs::write(
            pid.join("status"),
            "State: S\nUid: 1 1 1 1\nGid: 1 1 1 1\nGroups:\n",
        )
        .unwrap();
        assert_eq!(
            collect_processes(&facts, &root),
            InventorySourceOutcome::Complete(vec![])
        );
        facts.cgroup = Some("/ours".into());
        fs::write(
            pid.join("status"),
            "State: S\nUid: 23001 23001 23001 23001\nGid: 1 1 1 1\nGroups:\n",
        )
        .unwrap();
        fs::remove_file(pid.join("cgroup")).unwrap();
        assert_eq!(
            collect_processes(&facts, &root),
            InventorySourceOutcome::Complete(vec![])
        );
        fs::create_dir(pid.join("cgroup")).unwrap();
        assert!(matches!(
            collect_processes(&facts, &root),
            InventorySourceOutcome::Incomplete(IncompleteReason::Other(_))
        ));
    }
}

mod file_owners;
pub use file_owners::*;

mod startup;
pub use startup::*;
