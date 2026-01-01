//! 本部署以設定的 UID 與主要 GID 對回 NSS；空成員群組視為本部署。
//! 本切片尚未接線；b1b 處理容器與程序，b2 處理檔案，b3 負責接線。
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
        std::thread::sleep(
            Duration::from_millis(5).min(deadline.saturating_duration_since(Instant::now())),
        );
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
