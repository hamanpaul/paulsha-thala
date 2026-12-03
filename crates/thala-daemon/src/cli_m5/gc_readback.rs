//! §11.5：GC 讀回的子命令內前置檢查與保留中 candidate ref 的遞迴讀回。

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::process::Output;
use std::time::Duration;

use serde_json::json;
use thala_domain::measurement::ExitGateVerdict;

use crate::cli::CliError;
use crate::config::DaemonConfig;

pub(crate) fn run(config: &DaemonConfig) -> Result<String, CliError> {
    #[cfg(unix)]
    let is_root = crate::platform::unix::is_root();
    #[cfg(not(unix))]
    let is_root = false;

    run_with_checks(
        is_root,
        || runtime_facts(config),
        || super::exit_gate::exit_gate_view(config).map(|(_, verdict)| verdict),
        || {
            let connection =
                thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
                    .map_err(|_| CliError::Store)?;
            let git =
                thala_git::cli::GitCli::open(&config.repo_dir).map_err(|error| CliError::IoAt {
                    stage: "打開 Git 倉庫",
                    detail: error.to_string(),
                })?;
            // gc 以 root 重寫 .git/logs 等檔；無論成敗，結束後把擁有者還給 Core UID。
            #[cfg(unix)]
            let git_dir = Path::new(&config.repo_dir).join(".git");
            #[cfg(unix)]
            let original_owner = owner_of(&git_dir);
            let result = gc_readback_with_git(
                &connection,
                || {
                    run_with_checks(
                        is_root,
                        || runtime_facts(config),
                        || super::exit_gate::exit_gate_view(config).map(|(_, verdict)| verdict),
                        || Ok(String::new()),
                    )
                    .map(|_| ())
                },
                |args| {
                    git.run_with_timeout_env(
                        args,
                        Duration::from_secs(config.gate_timeout_secs),
                        &[],
                        false,
                    )
                    .map_err(|error| CliError::IoAt {
                        stage: "執行 GC 讀回 Git 命令",
                        detail: error.to_string(),
                    })
                },
                &mut io::stdout().lock(),
            );
            // gc 以 root 重寫檔案：擁有者要還給 Core；pack、info 等檔還帶著 root umask 的權限（實測 0440／0640），
            // 而共用物件必須是 0444／0755，否則 daemon 的啟動檢查拒絕啟動、job 也讀不到 pack。
            // 無論 gc 成敗都還原；兩項各自嘗試，其中一項失敗不影響另一項。
            #[cfg(unix)]
            restore_after_gc(&git_dir, original_owner, &mut |path, uid, gid| {
                crate::platform::unix::set_owner(path, uid, gid)
            })?;
            result
        },
    )
}

#[cfg(unix)]
fn owner_of(path: &Path) -> Option<(u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .ok()
        .map(|metadata| (metadata.uid(), metadata.gid()))
}

/// GC 讀回結束時的還原：擁有者（整個 `.git`）與共用物件權限（`.git/objects`）。兩項都會嘗試；
/// 任一失敗就回報（擁有者優先），訊息帶失敗的路徑。
#[cfg(unix)]
fn restore_after_gc(
    git_dir: &Path,
    original_owner: Option<(u32, u32)>,
    chown: &mut impl FnMut(&Path, u32, u32) -> io::Result<()>,
) -> Result<(), CliError> {
    let owner = match original_owner {
        Some((uid, gid)) => restore_owner(git_dir, uid, gid, &mut |path| {
            chown(path, uid, gid).map_err(|error| at_path(path, error))
        }),
        None => Ok(()),
    };
    let modes = restore_object_modes(&git_dir.join("objects"));
    owner.map_err(|error| CliError::IoAt {
        stage: "還原 GC 後擁有者",
        detail: error.to_string(),
    })?;
    modes.map_err(|error| CliError::IoAt {
        stage: "還原 GC 後物件檔權限",
        detail: error.to_string(),
    })
}

/// 在 io 錯誤前加上發生錯誤的路徑（保留 kind，呼叫端仍可判斷 NotFound）。
#[cfg(unix)]
fn at_path(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

/// 遞迴把共用物件樹還原成啟動檢查要求的權限：一般檔 0444、目錄 0755（與 `layout` 的共用物件檢查一致）。
/// 不跟隨 symlink，不動非一般檔；競爭消失的項目略過。
#[cfg(unix)]
fn restore_object_modes(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other.map_err(|error| at_path(path, error))?,
    };
    let expected = if metadata.is_dir() {
        0o755
    } else if metadata.is_file() {
        0o444
    } else {
        return Ok(());
    };
    if metadata.permissions().mode() & 0o7777 != expected {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(expected))
            .map_err(|error| at_path(path, error))?;
    }
    if metadata.is_dir() {
        for entry in std::fs::read_dir(path).map_err(|error| at_path(path, error))? {
            let entry = entry.map_err(|error| at_path(path, error))?;
            match restore_object_modes(&entry.path()) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                other => other?,
            }
        }
    }
    Ok(())
}

/// 遞迴把擁有者不符的項目交給 `chown`；不跟隨 symlink，競爭消失的項目略過。
#[cfg(unix)]
fn restore_owner(
    path: &Path,
    uid: u32,
    gid: u32,
    chown: &mut impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(path).map_err(|error| at_path(path, error))?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    if (metadata.uid(), metadata.gid()) != (uid, gid) {
        chown(path)?;
    }
    if metadata.is_dir() {
        for entry in std::fs::read_dir(path).map_err(|error| at_path(path, error))? {
            let entry = entry.map_err(|error| at_path(path, error))?;
            match restore_owner(&entry.path(), uid, gid, chown) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                other => other?,
            }
        }
    }
    Ok(())
}

fn runtime_facts(config: &DaemonConfig) -> Result<(bool, u32), CliError> {
    let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .map_err(|_| CliError::Store)?;
    let runtime = crate::release::runtime_facts(&connection, config).map_err(|_| CliError::Io)?;
    Ok((runtime.drain_gate_active, runtime.active_jobs))
}

fn gc_readback_precheck(
    is_root: bool,
    drain_gate_active: bool,
    active_jobs: u32,
    exit_gate: &ExitGateVerdict,
) -> Result<(), &'static str> {
    if !is_root {
        Err("root_required")
    } else if !drain_gate_active {
        Err("drain_gate_inactive")
    } else if active_jobs > 0 {
        Err("active_jobs")
    } else if !matches!(exit_gate, ExitGateVerdict::Pass) {
        Err("exit_gate_not_pass")
    } else {
        Ok(())
    }
}

fn run_with_checks(
    is_root: bool,
    runtime_facts: impl FnOnce() -> Result<(bool, u32), CliError>,
    exit_gate_view: impl FnOnce() -> Result<ExitGateVerdict, CliError>,
    git_readback: impl FnOnce() -> Result<String, CliError>,
) -> Result<String, CliError> {
    if !is_root {
        return Err(CliError::Rejected("root_required"));
    }
    let (drain_gate_active, active_jobs) = runtime_facts()?;
    // 先只驗前三項；實際 exit-gate 查詢含唯讀 git，必須等前三項通過。
    gc_readback_precheck(
        is_root,
        drain_gate_active,
        active_jobs,
        &ExitGateVerdict::Pass,
    )
    .map_err(CliError::Rejected)?;
    let exit_gate = exit_gate_view()?;
    gc_readback_precheck(is_root, drain_gate_active, active_jobs, &exit_gate)
        .map_err(CliError::Rejected)?;
    git_readback()
}

fn gc_readback_with_git(
    connection: &rusqlite::Connection,
    precheck: impl FnOnce() -> Result<(), CliError>,
    mut git: impl FnMut(&[&str]) -> Result<Output, CliError>,
    output: &mut impl Write,
) -> Result<String, CliError> {
    let mut scenarios = BTreeMap::from([
        ("reject", Vec::new()),
        ("squash_merge", Vec::new()),
        ("child_closed", Vec::new()),
    ]);
    let mut trees = Vec::new();
    for (reference, kinds) in readback_refs(connection)? {
        let resolved = git(&[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{tree}}"),
        ])?;
        let tree = if resolved.status.success() {
            Some(
                String::from_utf8(resolved.stdout)
                    .map_err(|_| CliError::Io)?
                    .trim()
                    .to_owned(),
            )
        } else {
            None
        };
        let row = json!({"ref": reference, "tree": tree});
        for kind in kinds {
            scenarios
                .get_mut(kind)
                .expect("known readback scenario")
                .push(row.clone());
        }
        trees.push((row, tree));
    }

    // 清單與 tree 已固定，再查一次 drain／active jobs／exit-gate，通過才可 prune。
    precheck()?;
    let gc = git(&["gc", "--prune=now"])?;
    if !gc.status.success() {
        return Err(CliError::IoAt {
            stage: "執行 git gc",
            detail: String::from_utf8_lossy(&gc.stderr).trim().to_owned(),
        });
    }
    let mut missing = Vec::new();
    for (row, tree) in trees {
        let readable = match tree {
            Some(tree) => tree_readable(&tree, &mut git)?,
            None => false,
        };
        if !readable {
            missing.push(row);
        }
    }
    // 三情境全空時明示 empty，讓 host 腳本可依 --require-nonempty 判定。
    let empty = scenarios.values().all(Vec::is_empty);
    let report =
        serde_json::to_string(&json!({"scenarios": scenarios, "missing": missing, "empty": empty}))
            .map_err(|_| CliError::Store)?;
    if missing.is_empty() {
        Ok(report)
    } else {
        // 讀回缺物件是 T4 的 FAIL 條件，不是前置拒絕：先印完整報告，再以退出碼 4（FAILED）結束。
        // host 腳本依 stderr 的「診斷：GC 讀回：缺少物件」辨識並保存報告。
        writeln!(output, "{report}").map_err(|error| CliError::IoAt {
            stage: "輸出 GC 讀回",
            detail: error.to_string(),
        })?;
        Err(CliError::IoAt {
            stage: "GC 讀回",
            detail: "缺少物件".to_owned(),
        })
    }
}

fn readback_refs(
    connection: &rusqlite::Connection,
) -> Result<BTreeMap<String, Vec<&'static str>>, CliError> {
    // closure_kind 與 DoneRecord 的 JSON 形狀沿用 facts::load_claim_row；
    // squash 必須有該 closure 綁定的成功 merge receipt，不能只憑歷史操作判定。
    let mut statement = connection.prepare(
        "SELECT r.ref_name, c.closure_kind, c.parent_claim_id IS NOT NULL,
                coalesce(g.kind = 'merge' AND g.result_kind = 'succeeded'
                         AND g.receipt_strategy = 'squash', 0)
         FROM candidate_refs r JOIN claims c ON c.claim_id = r.claim_id
         LEFT JOIN git_operations g ON g.operation_id = json_extract(c.closure_json, '$.done.merge_operation')
                                    AND g.claim_id = c.claim_id
         WHERE r.recycled_by IS NULL AND c.closure_kind IS NOT NULL
         ORDER BY r.ref_name",
    ).map_err(|_| CliError::Store)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, bool>(3)?,
            ))
        })
        .map_err(|_| CliError::Store)?;
    let mut references = BTreeMap::new();
    for row in rows {
        let (reference, closure, child, squash) = row.map_err(|_| CliError::Store)?;
        let mut kinds = Vec::new();
        if closure == "reject" {
            kinds.push("reject");
        }
        if closure == "done" && squash {
            kinds.push("squash_merge");
        }
        if child {
            kinds.push("child_closed");
        }
        if !kinds.is_empty() {
            references.insert(reference, kinds);
        }
    }
    Ok(references)
}

fn tree_readable(
    tree: &str,
    git: &mut impl FnMut(&[&str]) -> Result<Output, CliError>,
) -> Result<bool, CliError> {
    // -t 包含巢狀 tree，-z 讓路徑中的 tab／換行不影響 metadata 的解析。
    let listing = git(&["ls-tree", "-r", "-t", "-z", tree])?;
    let mut readable = listing.status.success();
    if readable {
        for record in listing
            .stdout
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
        {
            let metadata = record
                .split(|byte| *byte == b'\t')
                .next()
                .ok_or(CliError::Io)?;
            let mut fields = std::str::from_utf8(metadata)
                .map_err(|_| CliError::Io)?
                .split_ascii_whitespace();
            let mode = fields.next().ok_or(CliError::Io)?;
            let object = fields.nth(1).ok_or(CliError::Io)?;
            // gitlink（子模組，mode 160000）指向別的 repo 的 commit，本庫不含該物件。
            if mode == "160000" {
                continue;
            }
            if !git(&["cat-file", "-e", object])?.status.success() {
                readable = false;
            }
        }
    }
    let root = git(&["cat-file", "-p", tree])?;
    Ok(readable && root.status.success())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[cfg(unix)]
    mod readback {
        use std::collections::BTreeSet;
        use std::process::Output;
        use std::time::Duration;

        use serde_json::{json, Value};
        use thala_domain::candidate::{Candidate, CandidateOrigin, CandidateRefRecord, Lineage};
        use thala_domain::closure::Closure;
        use thala_domain::git_operation::{
            ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
        };
        use thala_domain::ids::{
            ClaimId, CommitId, DecisionId, JobId, NonEmptyString, OperationId, Seq,
        };
        use thala_domain::job::JobRef;
        use thala_domain::ports::{GitHistoryPort, GitOperationPort};
        use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
        use thala_git::fixture::RepoFixture;
        use thala_store::connection::{open_path, open_read_only, Connection};
        use thala_store::write;
        use thala_testkit::builders::ClaimFactsBuilder;

        use super::*;

        fn git(repo: &RepoFixture, args: &[&str]) -> Result<Output, CliError> {
            repo.cli
                .run_with_timeout_env(args, Duration::from_secs(30), &[], false)
                .map_err(|_| CliError::Io)
        }

        fn checked_git(repo: &RepoFixture, args: &[&str]) -> Output {
            let output = git(repo, args).unwrap();
            assert!(
                output.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            output
        }

        fn insert_claim(connection: &Connection, name: &str, parent: Option<&str>) -> ClaimId {
            let mut facts = ClaimFactsBuilder::new(name).build();
            facts.claim.parent = parent.map(ClaimId::from);
            if let Some(parent) = parent {
                facts.claim.root = ClaimId::from(parent);
            }
            write::insert_spec(connection, &facts.spec).unwrap();
            write::insert_workflow(connection, &facts.workflow).unwrap();
            write::insert_claim(connection, &facts.claim).unwrap();
            write::insert_authorization_version(
                connection,
                &facts.claim.id,
                1,
                &facts.authorization,
            )
            .unwrap();
            facts.claim.id
        }

        // 真實 schema／store 寫入路徑與 Git ref；各 candidate 都從 base 分叉。
        fn retained_ref(
            connection: &Connection,
            repo: &RepoFixture,
            name: &str,
            parent: Option<&str>,
            closure: Option<&str>,
        ) -> Value {
            let claim = insert_claim(connection, name, parent);
            let base = CommitId::from(
                String::from_utf8(checked_git(repo, &["rev-parse", "HEAD"]).stdout)
                    .unwrap()
                    .trim(),
            );
            let path = format!("{name}/nested/data\tfile.txt");
            let source = repo.commit_file(&path, name.as_bytes(), name);
            let tree = repo.cli.tree_of(&source).unwrap();
            let candidate = Candidate::new(
                claim.clone(),
                repo.cli
                    .candidate_identity_of(&claim, &source, &base)
                    .unwrap(),
                1,
                Lineage {
                    parent: None,
                    origin: CandidateOrigin::JobOutput(JobRef {
                        job: JobId::from(format!("builder-{name}")),
                        attempt: 1,
                    }),
                },
                None,
            );
            write::insert_candidate_with_touched_paths(
                connection,
                &candidate,
                Some(&BTreeSet::from([path])),
            )
            .unwrap();
            let mut operation = GitOperation {
                id: OperationId::from(format!("ref-{name}")),
                claim: claim.clone(),
                kind: GitOperationKind::CreateCandidateRef,
                expected_source: Some(source.clone()),
                expected_target: Some(TargetTip {
                    repo: "repo".into(),
                    branch: "main".into(),
                    commit: base.clone(),
                }),
                strategy: None,
                expected_result: Some(ExpectedResult::ResultTree(tree.clone())),
                ship_candidate: None,
                candidate: Some(candidate.id.clone()),
                child_candidate: None,
                requested_seq: Seq(10),
                result: None,
            };
            let result = repo.cli.clone().execute(&operation).unwrap();
            assert!(matches!(result, GitOperationResult::Succeeded { .. }));
            operation.result = Some(result);
            write::insert_git_operation(connection, &operation).unwrap();
            let reference = format!("refs/thala/candidates/{claim}/{}", candidate.id);
            write::insert_candidate_ref(
                connection,
                &CandidateRefRecord {
                    claim: claim.clone(),
                    candidate: candidate.id.clone(),
                    ref_name: reference.clone(),
                    created_by: operation.id.clone(),
                    recycled_by: None,
                    retain_until_unix: None,
                },
            )
            .unwrap();
            checked_git(repo, &["reset", "--hard", base.as_ref()]);
            match closure {
                Some("reject") => write::close_claim(
                    connection,
                    &claim,
                    &Closure::Reject {
                        reason: NonEmptyString::new("fixture reject").unwrap(),
                        decided_by: DecisionId::from("fixture-decision"),
                    },
                    1,
                    0,
                )
                .unwrap(),
                Some(strategy) => {
                    let strategy = match strategy {
                        "squash" => MergeStrategy::Squash,
                        "merge_commit" => MergeStrategy::MergeCommit,
                        _ => panic!("unknown fixture strategy"),
                    };
                    let ship = ShipCandidate::new(
                        claim.clone(),
                        candidate.id,
                        operation.expected_target.clone().unwrap(),
                        strategy,
                        tree.clone(),
                        None,
                        Seq(20),
                    );
                    write::insert_ship_candidate(connection, &ship).unwrap();
                    operation.id = OperationId::from(format!("merge-{name}"));
                    operation.kind = GitOperationKind::Merge;
                    operation.strategy = Some(strategy);
                    operation.ship_candidate = Some(ship.id.clone());
                    operation.candidate = None;
                    operation.result = None;
                    let mut form = operation.clone();
                    form.kind = GitOperationKind::FormShipCandidate;
                    assert!(matches!(
                        repo.cli.clone().execute(&form).unwrap(),
                        GitOperationResult::Succeeded { .. }
                    ));
                    operation.result = Some(repo.cli.clone().execute(&operation).unwrap());
                    let Some(GitOperationResult::Succeeded {
                        receipt: Some(receipt),
                        ..
                    }) = &operation.result
                    else {
                        panic!("merge failed: {:?}", operation.result)
                    };
                    let merge_commit = receipt.commit.clone();
                    write::insert_git_operation(connection, &operation).unwrap();
                    write::close_claim(
                        connection,
                        &claim,
                        &Closure::Done(thala_domain::closure::DoneRecord {
                            ship_candidate: ship.id.clone(),
                            merge_operation: operation.id,
                            merge_commit,
                            closing_operations: Vec::new(),
                        }),
                        1,
                        0,
                    )
                    .unwrap();
                    checked_git(repo, &["reset", "--hard", base.as_ref()]);
                    checked_git(
                        repo,
                        &[
                            "update-ref",
                            "-d",
                            &format!("refs/thala/ship/{claim}/{}", ship.id),
                        ],
                    );
                }
                None => {}
            }
            json!({"ref": reference, "tree": tree})
        }

        fn expire_reflogs(repo: &RepoFixture) {
            checked_git(
                repo,
                &[
                    "reflog",
                    "expire",
                    "--expire=now",
                    "--expire-unreachable=now",
                    "--all",
                ],
            );
        }

        #[test]
        fn m5_gc_readback_trees_survive_prune_when_ref_retained() {
            let temp = tempfile::tempdir().unwrap();
            let db = temp.path().join("state.db");
            let connection = open_path(&db).unwrap();
            let repo = RepoFixture::init(false);
            let reject = retained_ref(&connection, &repo, "rejected", None, Some("reject"));
            let squash = retained_ref(&connection, &repo, "squashed", None, Some("squash"));
            insert_claim(&connection, "parent", None);
            let child = retained_ref(&connection, &repo, "child", Some("parent"), Some("reject"));
            // 不納入未結案 claim 與其他 merge strategy。
            retained_ref(&connection, &repo, "open", None, None);
            retained_ref(&connection, &repo, "merged", None, Some("merge_commit"));
            let recycled = retained_ref(&connection, &repo, "recycled", None, Some("reject"));
            let reference = recycled["ref"].as_str().unwrap();
            let candidate: String = connection
                .query_row(
                    "SELECT candidate_id FROM candidate_refs WHERE ref_name = ?1",
                    [reference],
                    |row| row.get(0),
                )
                .unwrap();
            let recycle = GitOperation {
                id: OperationId::from("recycle"),
                claim: ClaimId::from("recycled"),
                kind: GitOperationKind::RecycleCandidateRef,
                expected_source: Some(CommitId::from(
                    String::from_utf8(checked_git(&repo, &["rev-parse", reference]).stdout)
                        .unwrap()
                        .trim(),
                )),
                expected_target: None,
                strategy: None,
                expected_result: None,
                ship_candidate: None,
                candidate: Some(candidate.into()),
                child_candidate: None,
                requested_seq: Seq(30),
                result: None,
            };
            let result = repo.cli.clone().execute(&recycle).unwrap();
            assert!(matches!(result, GitOperationResult::Succeeded { .. }));
            let recycle = GitOperation {
                result: Some(result),
                ..recycle
            };
            write::insert_git_operation(&connection, &recycle).unwrap();
            let snapshot_facts = ClaimFactsBuilder::new("gc-snapshot-fixture").build();
            thala_testkit::builders::fixture_writer::write_claim_facts_fixture(
                &connection,
                &snapshot_facts,
            )
            .unwrap();
            write::recycle_candidate_ref(&connection, reference, &recycle.id, 2).unwrap();
            expire_reflogs(&repo);
            let refs_before = repo.cli.for_each_ref("refs/").unwrap();
            let readonly = open_read_only(&db).unwrap();
            let result = gc_readback_with_git(
                &readonly,
                || Ok(()),
                |args| git(&repo, args),
                &mut Vec::new(),
            );
            let output: Value =
                serde_json::from_str(&result.expect("GC readback should succeed")).unwrap();
            assert_eq!(
                output,
                json!({"scenarios": {"reject": [child.clone(), reject], "squash_merge": [squash], "child_closed": [child]}, "missing": [], "empty": false})
            );
            assert_eq!(repo.cli.for_each_ref("refs/").unwrap(), refs_before);
        }

        #[test]
        fn m5_gc_readback_reports_missing_tree_without_ref() {
            let temp = tempfile::tempdir().unwrap();
            let db = temp.path().join("state.db");
            let connection = open_path(&db).unwrap();
            let repo = RepoFixture::init(false);
            let row = retained_ref(&connection, &repo, "rejected", None, Some("reject"));
            let readonly = open_read_only(&db).unwrap();
            let mut stdout = Vec::new();
            let result = gc_readback_with_git(
                &readonly,
                || {
                    // 清單已記住 tree 後才移除 ref，使真正的 prune 回收它。
                    checked_git(&repo, &["update-ref", "-d", row["ref"].as_str().unwrap()]);
                    expire_reflogs(&repo);
                    Ok(())
                },
                |args| git(&repo, args),
                &mut stdout,
            );
            assert!(
                matches!(
                    &result,
                    Err(CliError::IoAt {
                        stage: "GC 讀回",
                        ..
                    })
                ),
                "{result:?}"
            );
            let output: Value =
                serde_json::from_slice(&stdout).expect("rejected readback still prints JSON");
            assert_eq!(
                output,
                json!({"scenarios": {"reject": [row.clone()], "squash_merge": [], "child_closed": []}, "missing": [row.clone()], "empty": false})
            );
            assert!(
                !git(&repo, &["cat-file", "-e", row["tree"].as_str().unwrap()])
                    .unwrap()
                    .status
                    .success()
            );
        }

        #[test]
        fn m5_gc_readback_detects_missing_nested_blob_with_readable_root() {
            let repo = RepoFixture::init(false);
            let commit = repo.commit_file("nested/deeper/file", b"nested blob", "nested candidate");
            let tree = repo.cli.tree_of(&commit).unwrap();
            let blob = String::from_utf8(
                checked_git(&repo, &["rev-parse", "HEAD:nested/deeper/file"]).stdout,
            )
            .unwrap();
            let blob = blob.trim();
            std::fs::remove_file(
                repo.dir
                    .path()
                    .join(".git/objects")
                    .join(&blob[..2])
                    .join(&blob[2..]),
            )
            .unwrap();
            // 頂層 tree 仍存在；只讀頂層、漏掉遞迴 cat-file -e 必須失敗。
            checked_git(&repo, &["cat-file", "-p", tree.as_ref()]);
            assert!(!tree_readable(tree.as_ref(), &mut |args| git(&repo, args)).unwrap());
        }

        #[test]
        fn m5_gc_readback_empty_scenarios_succeed() {
            let temp = tempfile::tempdir().unwrap();
            let db = temp.path().join("state.db");
            let _connection = open_path(&db).unwrap();
            let repo = RepoFixture::init(false);
            let output = gc_readback_with_git(
                &open_read_only(&db).unwrap(),
                || Ok(()),
                |args| git(&repo, args),
                &mut Vec::new(),
            )
            .unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&output).unwrap(),
                json!({"scenarios": {"reject": [], "squash_merge": [], "child_closed": []}, "missing": [], "empty": true})
            );
        }

        #[test]
        fn m5_gc_readback_skips_gitlink_entries() {
            let repo = RepoFixture::init(false);
            repo.commit_file("plain.txt", b"x", "plain");
            // 子模組 gitlink 指向本庫沒有的 commit；cat-file -e 必失敗，但不是缺物件。
            checked_git(
                &repo,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    "160000,1111111111111111111111111111111111111111,sub",
                ],
            );
            let tree = String::from_utf8(checked_git(&repo, &["write-tree"]).stdout).unwrap();
            assert!(tree_readable(tree.trim(), &mut |args| git(&repo, args)).unwrap());
        }

        #[test]
        fn m5_gc_readback_rechecks_after_tree_capture_before_gc() {
            let temp = tempfile::tempdir().unwrap();
            let db = temp.path().join("state.db");
            let connection = open_path(&db).unwrap();
            let repo = RepoFixture::init(false);
            retained_ref(&connection, &repo, "rejected", None, Some("reject"));
            let tree_captured = Cell::new(false);
            let result = gc_readback_with_git(
                &open_read_only(&db).unwrap(),
                || {
                    assert!(tree_captured.get(), "precheck must follow tree capture");
                    Err(CliError::Rejected("active_jobs"))
                },
                |args| {
                    assert_ne!(args[0], "gc", "failed recheck must prevent prune");
                    if args[0] == "rev-parse" {
                        tree_captured.set(true);
                    }
                    git(&repo, args)
                },
                &mut Vec::new(),
            );
            assert!(
                matches!(result, Err(CliError::Rejected("active_jobs"))),
                "{result:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn m5_gc_readback_restores_owner_after_root_gc() {
        let temp = tempfile::tempdir().unwrap();
        let logs = temp.path().join("logs/refs/heads");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("main"), b"x").unwrap();
        std::os::unix::fs::symlink("main", logs.join("link")).unwrap();
        let (uid, gid) = owner_of(temp.path()).unwrap();

        // 擁有者已符合：不得呼叫 chown。
        let mut touched = Vec::new();
        restore_owner(temp.path(), uid, gid, &mut |path| {
            touched.push(path.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert!(touched.is_empty());

        // 模擬 root 重寫後擁有者不同：每個非 symlink 項目都要被還原，symlink 不跟隨。
        let mut touched = Vec::new();
        restore_owner(temp.path(), uid + 1, gid, &mut |path| {
            touched.push(path.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert!(touched.contains(&temp.path().to_path_buf()));
        assert!(touched.contains(&logs.join("main")));
        assert!(!touched.contains(&logs.join("link")));
    }

    /// M5 v8：gc 以 root 的 umask 重寫 pack、info 檔後（正式環境實測 0440／0640），daemon 的啟動檢查
    /// 要求共用物件一律 0444／0755；GC 讀回結束時必須還原，否則 daemon 無法再啟動。
    #[cfg(unix)]
    #[test]
    fn m5_v8_gc_readback_restores_shared_object_modes() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let objects = temp.path().join("objects");
        let mode = |path: &Path| {
            std::fs::symlink_metadata(path)
                .unwrap()
                .permissions()
                .mode()
                & 0o7777
        };
        for directory in ["pack", "info", "ab"] {
            std::fs::create_dir_all(objects.join(directory)).unwrap();
        }
        let files = [
            ("pack/pack-1.pack", 0o440),
            ("pack/pack-1.idx", 0o440),
            ("pack/pack-1.rev", 0o440),
            ("info/packs", 0o640),
            ("info/commit-graph", 0o644),
            ("ab/cdef", 0o444),
        ];
        for (name, bits) in files {
            let path = objects.join(name);
            std::fs::write(&path, b"x").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(bits)).unwrap();
        }
        std::fs::set_permissions(objects.join("info"), std::fs::Permissions::from_mode(0o750))
            .unwrap();
        // symlink 不跟隨：目標在物件樹之外，權限不得被改。
        let outside = temp.path().join("outside");
        std::fs::write(&outside, b"x").unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&outside, objects.join("pack/link")).unwrap();

        restore_object_modes(&objects).unwrap();

        for (name, _) in files {
            assert_eq!(mode(&objects.join(name)), 0o444, "{name}");
        }
        for directory in ["", "pack", "info", "ab"] {
            assert_eq!(mode(&objects.join(directory)), 0o755, "{directory}");
        }
        assert_eq!(mode(&outside), 0o600, "symlink 目標不得被改");
        // 不存在的物件樹不是錯誤（例如尚未初始化的 repo）。
        restore_object_modes(&temp.path().join("missing")).unwrap();
    }

    /// 遍歷本身的錯誤（讀不到 metadata、列不出目錄）也要帶路徑；「不存在」仍視為已消失而略過。
    #[cfg(unix)]
    #[test]
    fn m5_v8_gc_readback_traversal_errors_carry_the_path() {
        let error = at_path(
            Path::new("/objects/ab"),
            io::Error::from(io::ErrorKind::PermissionDenied),
        );
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().starts_with("/objects/ab: "), "{error}");
        // 路徑中間是一般檔：symlink_metadata 回 NotADirectory，不是 NotFound，必須回報並帶路徑。
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        let below = file.join("child");
        let error = restore_object_modes(&below).unwrap_err();
        assert!(error.to_string().contains("file/child"), "{error}");
        let error = restore_owner(&below, 0, 0, &mut |_| Ok(())).unwrap_err();
        assert!(error.to_string().contains("file/child"), "{error}");
    }

    /// 擁有者還原失敗時，物件檔權限仍要還原（兩項各自嘗試）；回報的錯誤是擁有者那一項並帶路徑。
    #[cfg(unix)]
    #[test]
    fn m5_v8_gc_readback_restores_object_modes_even_when_owner_restore_fails() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        let pack = git_dir.join("objects/pack");
        std::fs::create_dir_all(&pack).unwrap();
        let file = pack.join("pack-1.pack");
        std::fs::write(&file, b"x").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o440)).unwrap();
        let (uid, gid) = owner_of(&git_dir).unwrap();

        // 擁有者不符（uid + 1）而 chown 失敗。
        let error = restore_after_gc(&git_dir, Some((uid + 1, gid)), &mut |_, _, _| {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        })
        .unwrap_err();
        let CliError::IoAt { stage, detail } = error else {
            panic!("預期 IoAt");
        };
        assert_eq!(stage, "還原 GC 後擁有者");
        assert!(detail.contains(".git"), "{detail}");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o7777,
            0o444,
            "擁有者還原失敗不得略過權限還原"
        );

        // 兩項都成功：沒有錯誤；沒有原始擁有者時只還原權限。
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        restore_after_gc(&git_dir, None, &mut |_, _, _| unreachable!()).unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o7777,
            0o444
        );
    }

    #[test]
    fn m5_gc_readback_precheck_non_root() {
        assert!(gc_readback_precheck(false, true, 0, &ExitGateVerdict::Pass).is_err());
    }

    #[test]
    fn m5_gc_readback_precheck_drain_inactive() {
        assert!(gc_readback_precheck(true, false, 0, &ExitGateVerdict::Pass).is_err());
    }

    #[test]
    fn m5_gc_readback_precheck_active_job() {
        assert!(gc_readback_precheck(true, true, 1, &ExitGateVerdict::Pass).is_err());
    }

    #[test]
    fn m5_gc_readback_precheck_exit_gate_fail() {
        let verdict = ExitGateVerdict::Fail {
            reasons: vec!["residual_local_branches".into()],
        };
        assert!(gc_readback_precheck(true, true, 0, &verdict).is_err());
    }

    #[test]
    fn m5_gc_readback_precheck_exit_gate_refused_active_jobs() {
        assert!(gc_readback_precheck(true, true, 0, &ExitGateVerdict::RefusedActiveJobs).is_err());
    }

    #[test]
    fn m5_gc_readback_precheck_all_satisfied() {
        assert_eq!(
            gc_readback_precheck(true, true, 0, &ExitGateVerdict::Pass),
            Ok(())
        );
    }

    // 拿掉前三項檢查，或把 exit-gate 查詢提前，必須讓本組測試失敗。
    fn assert_early_refusal(is_root: bool, drain_gate_active: bool, active_jobs: u32) {
        let runtime_calls = Cell::new(0);
        let exit_gate_calls = Cell::new(0);
        let git_calls = Cell::new(0);
        let result = run_with_checks(
            is_root,
            || {
                runtime_calls.set(runtime_calls.get() + 1);
                Ok((drain_gate_active, active_jobs))
            },
            || {
                exit_gate_calls.set(exit_gate_calls.get() + 1);
                Ok(ExitGateVerdict::Pass)
            },
            || {
                git_calls.set(git_calls.get() + 1);
                Ok(String::new())
            },
        );
        assert_eq!(exit_gate_calls.get(), 0);
        assert_eq!(git_calls.get(), 0);
        assert_eq!(runtime_calls.get(), u32::from(is_root));
        assert!(matches!(result, Err(CliError::Rejected(_))), "{result:?}");
    }

    #[test]
    fn m5_gc_readback_precheck_non_root_skips_exit_gate_and_git() {
        assert_early_refusal(false, false, 1);
    }

    #[test]
    fn m5_gc_readback_precheck_drain_inactive_skips_exit_gate_and_git() {
        assert_early_refusal(true, false, 1);
    }

    #[test]
    fn m5_gc_readback_precheck_active_job_skips_exit_gate_and_git() {
        assert_early_refusal(true, true, 1);
    }

    fn assert_exit_gate_refusal(verdict: ExitGateVerdict) {
        let exit_gate_calls = Cell::new(0);
        let git_calls = Cell::new(0);
        let result = run_with_checks(
            true,
            || Ok((true, 0)),
            || {
                exit_gate_calls.set(exit_gate_calls.get() + 1);
                Ok(verdict)
            },
            || {
                git_calls.set(git_calls.get() + 1);
                Ok(String::new())
            },
        );
        assert_eq!(exit_gate_calls.get(), 1);
        assert_eq!(git_calls.get(), 0);
        assert!(matches!(result, Err(CliError::Rejected(_))), "{result:?}");
    }

    #[test]
    fn m5_gc_readback_precheck_exit_gate_fail_skips_git() {
        assert_exit_gate_refusal(ExitGateVerdict::Fail {
            reasons: vec!["residual_local_branches".into()],
        });
    }

    #[test]
    fn m5_gc_readback_precheck_exit_gate_refused_active_jobs_skips_git() {
        assert_exit_gate_refusal(ExitGateVerdict::RefusedActiveJobs);
    }

    #[test]
    fn m5_gc_readback_precheck_pass_reaches_readback_after_exit_gate() {
        let exit_gate_calls = Cell::new(0);
        let git_calls = Cell::new(0);
        let result = run_with_checks(
            true,
            || Ok((true, 0)),
            || {
                exit_gate_calls.set(exit_gate_calls.get() + 1);
                Ok(ExitGateVerdict::Pass)
            },
            || {
                assert_eq!(exit_gate_calls.get(), 1);
                git_calls.set(git_calls.get() + 1);
                Err(CliError::Input(crate::cli_m4::NOT_IMPLEMENTED))
            },
        );
        assert_eq!(git_calls.get(), 1);
        assert!(matches!(
            result,
            Err(CliError::Input(crate::cli_m4::NOT_IMPLEMENTED))
        ));
    }
}
