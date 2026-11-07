//! §11.4 的唯讀 cleanup 檢查、純函式 ref 分類與 C-10 對照。
//!
//! | §11.4 暫存 ref 類別 | 產生點與處理 |
//! | --- | --- |
//! | 已結案 claim 的 builder 工作分支 (`refs/heads/thala/*`) | 不傳入本函式；由 `cli.rs:1233-1246` 的 `residual_local_branches` 計數。 |
//! | ship candidate 工作 ref | 本函式分類；`worktree.rs:2100,2122,2141,2172` 產生 `TemporaryRefResidual`，`disk.rs:349-352,417-421` 說明並產生 `ThalaRefResidual`。 |
//! | conflict preview 暫存 ref | `thala-git/src/operation.rs:280-282` 使用 `merge-tree`，不建立 ref。 |
//! | `refs/thala/audit/*` | 本函式分類為暫存 ref 殘留；`disk.rs:349-352` 的未知前綴規則一致。 |
//!
//! 分類器只接收 `refs/thala/*`；`exit_gate_view` 負責 Git 與 store 唯讀查詢。
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::OptionalExtension;
use thala_domain::candidate::candidate_ref_recyclable;
use thala_domain::ids::ClaimId;
use thala_domain::measurement::{cleanup_gate_verdict, CleanupGateView, ExitGateVerdict};
use thala_domain::projection::DoctorView;

use crate::cli::CliError;
use crate::config::DaemonConfig;

const CANDIDATE_REF_PREFIX: &str = "refs/thala/candidates/";
const SHIP_REF_PREFIX: &str = "refs/thala/ship/";
const AUDIT_REF_PREFIX: &str = "refs/thala/audit/";

/// `doctor --exit-gate`：拒絕時仍先輸出完整 view，再沿用退出碼 3。
pub(crate) fn run(config: &DaemonConfig, text: bool) -> Result<String, CliError> {
    let (view, verdict) = exit_gate_view(config)?;
    let output = if text {
        let heading = match &verdict {
            ExitGateVerdict::Pass => "PASS".to_owned(),
            ExitGateVerdict::Fail { .. } => "FAIL".to_owned(),
            ExitGateVerdict::RefusedActiveJobs => {
                format!("REFUSED active_jobs={}", view.active_jobs)
            }
        };
        format!(
            "{heading}\norphan_worktrees={}\nresidual_local_branches={}\nresidual_temporary_refs={}\ncandidate_refs_retained={}\ncandidate_refs_unaccounted={}\nactive_jobs={}",
            view.orphan_worktrees,
            view.residual_local_branches,
            view.residual_temporary_refs,
            view.candidate_refs_retained,
            view.candidate_refs_unaccounted,
            view.active_jobs,
        )
    } else {
        serde_json::to_string(&serde_json::json!({ "view": view, "verdict": verdict }))
            .map_err(|_| CliError::Store)?
    };
    match verdict {
        ExitGateVerdict::Pass => Ok(output),
        ExitGateVerdict::Fail { .. } | ExitGateVerdict::RefusedActiveJobs => {
            writeln!(io::stdout().lock(), "{output}").map_err(|error| CliError::IoAt {
                stage: "輸出 cleanup gate",
                detail: error.to_string(),
            })?;
            Err(CliError::Rejected("出關 cleanup gate 未通過"))
        }
    }
}

/// CLI 與 GC 讀回共用的唯讀出關檢查；不清除 worktree、branch 或 ref。
pub(crate) fn exit_gate_view(
    config: &DaemonConfig,
) -> Result<(CleanupGateView, ExitGateVerdict), CliError> {
    let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .map_err(|_| CliError::Store)?;
    let mut doctor = DoctorView {
        orphan_worktrees: 0,
        residual_local_branches: 0,
        temporary_refs: 0,
        candidate_refs: 0,
        entries: Vec::new(),
        volumes: Vec::new(),
        worktree_bytes: None,
        thala_refs: Vec::new(),
    };
    crate::cli::add_live_doctor_counts(config, &BTreeMap::new(), &mut doctor)?;
    let runtime = crate::release::runtime_facts(&connection, config).map_err(|_| CliError::Io)?;
    let mut view = CleanupGateView {
        orphan_worktrees: doctor.orphan_worktrees,
        residual_local_branches: doctor.residual_local_branches,
        residual_temporary_refs: 0,
        candidate_refs_retained: 0,
        candidate_refs_unaccounted: 0,
        active_jobs: runtime.active_jobs,
    };
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CliError::Io)?
        .as_secs();
    let now_unix = i64::try_from(now_unix).map_err(|_| CliError::Io)?;
    let git = thala_git::cli::GitCli::open(&config.repo_dir).map_err(|error| CliError::IoAt {
        stage: "打開 Git 倉庫",
        detail: error.to_string(),
    })?;
    for (reference, _) in git
        .for_each_ref("refs/thala/")
        .map_err(|error| CliError::IoAt {
            stage: "列出 thala ref",
            detail: error.to_string(),
        })?
    {
        let registration: Option<(String, bool)> = connection
            .query_row(
                "SELECT claim_id, recycled_by IS NOT NULL FROM candidate_refs WHERE ref_name = ?1",
                [&reference],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|_| CliError::Store)?;
        let claim = registration
            .as_ref()
            .map(|(claim, _)| claim.as_str())
            .or_else(|| {
                reference
                    .strip_prefix(CANDIDATE_REF_PREFIX)
                    .or_else(|| reference.strip_prefix(SHIP_REF_PREFIX))?
                    .rsplit_once('/')
                    .filter(|(claim, candidate)| !claim.is_empty() && !candidate.is_empty())
                    .map(|(claim, _)| claim)
            });
        let claim_open = match claim {
            Some(claim) => connection
                .query_row(
                    "SELECT closure_kind IS NULL FROM claims WHERE claim_id = ?1",
                    [claim],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|_| CliError::Store)?,
            None => None,
        };
        let candidate_ref = match (registration.as_ref(), claim_open) {
            (Some((claim, recycled)), Some(false)) => {
                let has_retain_reason = if *recycled {
                    false
                } else {
                    let facts = thala_store::facts::load_claim_facts(
                        &connection,
                        &ClaimId::from(claim.clone()),
                    )
                    .map_err(|_| CliError::Store)?;
                    let record = facts
                        .candidate_refs
                        .iter()
                        .find(|record| record.ref_name == reference);
                    let parent_closed = match facts.claim.parent.as_ref() {
                        Some(parent) => connection
                            .query_row(
                                "SELECT closure_kind IS NOT NULL FROM claims WHERE claim_id = ?1",
                                [parent.as_ref()],
                                |row| row.get(0),
                            )
                            .optional()
                            .map_err(|_| CliError::Store)?,
                        None => None,
                    };
                    record.is_some_and(|record| {
                        candidate_ref_recyclable(record, &facts, parent_closed, now_unix).is_err()
                    })
                };
                Some(CandidateRefRegistration {
                    recycled: *recycled,
                    has_retain_reason,
                })
            }
            (Some((_, recycled)), _) => Some(CandidateRefRegistration {
                recycled: *recycled,
                has_retain_reason: false,
            }),
            (None, _) => None,
        };
        match classify_temporary_ref(ExitRefInput {
            reference: &reference,
            claim_open,
            candidate_ref,
        }) {
            ExitRefClass::TemporaryResidual => {
                view.residual_temporary_refs = view.residual_temporary_refs.saturating_add(1);
            }
            ExitRefClass::CandidateRetained => {
                view.candidate_refs_retained = view.candidate_refs_retained.saturating_add(1);
            }
            ExitRefClass::CandidateUnaccounted => {
                view.candidate_refs_unaccounted = view.candidate_refs_unaccounted.saturating_add(1);
            }
            ExitRefClass::OpenClaim => {}
        }
    }
    let git_effects_open = crate::gates::git_effects_open(&connection).map_err(|_| CliError::Io)?;
    let verdict = final_exit_gate_verdict(&view, git_effects_open, runtime.pending_git_operations);
    Ok((view, verdict))
}

fn final_exit_gate_verdict(
    view: &CleanupGateView,
    git_effects_open: bool,
    pending_git_operations: u32,
) -> ExitGateVerdict {
    match cleanup_gate_verdict(view) {
        ExitGateVerdict::Pass if !git_effects_open || pending_git_operations > 0 => {
            ExitGateVerdict::Fail {
                reasons: vec!["git_effects_gate_closed".into()],
            }
        }
        verdict => verdict,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExitRefClass {
    TemporaryResidual,
    CandidateRetained,
    CandidateUnaccounted,
    OpenClaim,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct CandidateRefRegistration {
    pub(super) recycled: bool,
    pub(super) has_retain_reason: bool,
}

pub(super) struct ExitRefInput<'a> {
    pub(super) reference: &'a str,
    pub(super) claim_open: Option<bool>,
    pub(super) candidate_ref: Option<CandidateRefRegistration>,
}

pub(super) fn classify_temporary_ref(input: ExitRefInput<'_>) -> ExitRefClass {
    if input.reference.starts_with(CANDIDATE_REF_PREFIX) {
        return match input.claim_open {
            Some(true) => ExitRefClass::OpenClaim,
            Some(false) => match input.candidate_ref {
                Some(CandidateRefRegistration {
                    recycled: false,
                    has_retain_reason: true,
                }) => ExitRefClass::CandidateRetained,
                Some(CandidateRefRegistration { .. }) | None => ExitRefClass::CandidateUnaccounted,
            },
            None => ExitRefClass::CandidateUnaccounted,
        };
    }

    if input.reference.starts_with(SHIP_REF_PREFIX) && input.claim_open == Some(true) {
        return ExitRefClass::OpenClaim;
    }

    if input.reference.starts_with(AUDIT_REF_PREFIX) {
        return ExitRefClass::TemporaryResidual;
    }

    // Ship refs on closed or missing claims and all other refs/thala prefixes are residual.
    ExitRefClass::TemporaryResidual
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m5_exit_gate_view_reads_live_counts_without_cleanup() {
        use crate::config::{runtime_paths_from, DaemonConfig};
        use serde_json::json;

        let temporary = tempfile::tempdir().unwrap();
        let repo = thala_git::fixture::RepoFixture::init(false);
        let mut paths =
            serde_json::to_value(runtime_paths_from(temporary.path(), temporary.path())).unwrap();
        for (name, value) in paths.as_object_mut().unwrap() {
            *value = json!(temporary.path().join(name));
        }
        let config: DaemonConfig = serde_json::from_value(json!({
            "paths": paths,
            "repo_dir": repo.dir.path(),
            "harness_tables": [],
            "persona_uids": {},
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 3600,
            "tick_interval_ms": 100,
            "worktree_capacity": 2,
            "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {}
        }))
        .unwrap();
        let connection =
            thala_store::connection::open_path(std::path::Path::new(&config.paths.state_db))
                .unwrap();
        assert_eq!(exit_gate_view(&config).unwrap().1, ExitGateVerdict::Pass);

        let facts = thala_testkit::builders::ClaimFactsBuilder::new("open/child").build();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
        let orphan = std::path::Path::new(&config.paths.worktree_root).join("orphan");
        std::fs::create_dir_all(&orphan).unwrap();
        std::fs::write(orphan.join(".git"), b"fixture").unwrap();
        let tip = repo.commit_file("file", b"fixture", "fixture");
        repo.branch("thala/residual", &tip);
        for reference in [
            "refs/thala/audit/session",
            "refs/thala/ship/missing/ship",
            "refs/thala/candidates/missing/candidate",
            "refs/thala/ship/open/child/ship",
            "refs/thala/candidates/open/child/candidate",
        ] {
            assert!(repo.cli.update_ref_cas(reference, &tip, None).unwrap());
        }
        let refs_before = repo.cli.for_each_ref("refs/").unwrap();
        let audit_before: u64 = connection
            .query_row("SELECT count(*) FROM mutation_audit", [], |row| row.get(0))
            .unwrap();
        let (view, verdict) = exit_gate_view(&config).unwrap();
        assert_eq!(
            view,
            CleanupGateView {
                orphan_worktrees: 1,
                residual_local_branches: 1,
                residual_temporary_refs: 2,
                candidate_refs_retained: 0,
                candidate_refs_unaccounted: 1,
                active_jobs: 0,
            }
        );
        assert_eq!(
            verdict,
            ExitGateVerdict::Fail {
                reasons: vec![
                    "orphan_worktrees=1".into(),
                    "residual_local_branches=1".into(),
                    "residual_temporary_refs=2".into(),
                    "candidate_refs_unaccounted=1".into(),
                ],
            }
        );
        assert_eq!(repo.cli.for_each_ref("refs/").unwrap(), refs_before);
        assert!(orphan.join(".git").is_file());
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM mutation_audit", [], |row| row
                    .get::<_, u64>(0))
                .unwrap(),
            audit_before
        );
    }

    #[test]
    fn m5_exit_gate_final_verdict_waits_for_git_effects_gate() {
        let mut view = CleanupGateView {
            orphan_worktrees: 0,
            residual_local_branches: 0,
            residual_temporary_refs: 0,
            candidate_refs_retained: 0,
            candidate_refs_unaccounted: 0,
            active_jobs: 0,
        };
        assert_eq!(
            final_exit_gate_verdict(&view, false, 0),
            ExitGateVerdict::Fail {
                reasons: vec!["git_effects_gate_closed".into()],
            }
        );
        assert_eq!(
            final_exit_gate_verdict(&view, true, 1),
            ExitGateVerdict::Fail {
                reasons: vec!["git_effects_gate_closed".into()],
            }
        );
        assert_eq!(
            final_exit_gate_verdict(&view, true, 0),
            ExitGateVerdict::Pass
        );
        view.active_jobs = 1;
        assert_eq!(
            final_exit_gate_verdict(&view, false, 1),
            ExitGateVerdict::RefusedActiveJobs
        );
        view.active_jobs = 0;
        view.residual_temporary_refs = 1;
        assert_eq!(
            final_exit_gate_verdict(&view, false, 1),
            ExitGateVerdict::Fail {
                reasons: vec!["residual_temporary_refs=1".into()],
            }
        );
    }

    #[test]
    fn s17f_6_expired_unrecycled_registered_candidate_ref_is_unaccounted() {
        use thala_domain::candidate::CandidateRefRecord;
        use thala_domain::closure::Closure;
        use thala_domain::ids::{CandidateId, DecisionId, NonEmptyString, OperationId};
        use thala_testkit::builders::ClaimFactsBuilder;

        let mut facts = ClaimFactsBuilder::new("exit-gate-expired-ref").build();
        facts.claim.closure = Some(Closure::Reject {
            reason: NonEmptyString::new("fixture closed").unwrap(),
            decided_by: DecisionId::from("exit-gate-close"),
        });
        let now_unix = i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        )
        .unwrap();
        let record = CandidateRefRecord {
            claim: facts.claim.id.clone(),
            candidate: CandidateId::from("expired-candidate"),
            ref_name: "refs/thala/candidates/exit-gate-expired-ref/expired-candidate".into(),
            created_by: OperationId::from("exit-gate-create-expired-ref"),
            recycled_by: None,
            retain_until_unix: Some(now_unix - 1),
        };

        let has_retain_reason = candidate_ref_recyclable(&record, &facts, None, now_unix).is_err();
        assert!(
            !has_retain_reason,
            "expired ref without references is recyclable"
        );
        let class = classify_temporary_ref(ExitRefInput {
            reference: &record.ref_name,
            claim_open: Some(false),
            candidate_ref: Some(CandidateRefRegistration {
                recycled: false,
                has_retain_reason,
            }),
        });
        assert_eq!(class, ExitRefClass::CandidateUnaccounted);
    }

    #[test]
    fn s17f_6_temporary_ref_classification_matches_plan() {
        let cases = [
            (
                "refs/thala/candidates/claim-open/candidate",
                Some(true),
                None,
                false,
                ExitRefClass::OpenClaim,
            ),
            (
                "refs/thala/candidates/claim-closed/retained",
                Some(false),
                Some(false),
                true,
                ExitRefClass::CandidateRetained,
            ),
            (
                "refs/thala/candidates/claim-closed/expired-unrecycled",
                Some(false),
                Some(false),
                false,
                ExitRefClass::CandidateUnaccounted,
            ),
            (
                "refs/thala/candidates/claim-closed/unregistered",
                Some(false),
                None,
                false,
                ExitRefClass::CandidateUnaccounted,
            ),
            (
                "refs/thala/candidates/claim-closed/recycled",
                Some(false),
                Some(true),
                false,
                ExitRefClass::CandidateUnaccounted,
            ),
            (
                "refs/thala/candidates/missing-claim/candidate",
                None,
                None,
                false,
                ExitRefClass::CandidateUnaccounted,
            ),
            (
                "refs/thala/ship/claim-open/candidate",
                Some(true),
                None,
                false,
                ExitRefClass::OpenClaim,
            ),
            (
                "refs/thala/ship/claim-closed/candidate",
                Some(false),
                None,
                false,
                ExitRefClass::TemporaryResidual,
            ),
            (
                "refs/thala/ship/missing-claim/candidate",
                None,
                None,
                false,
                ExitRefClass::TemporaryResidual,
            ),
            (
                "refs/thala/audit/session",
                None,
                None,
                false,
                ExitRefClass::TemporaryResidual,
            ),
            (
                "refs/thala/unknown/session",
                None,
                None,
                false,
                ExitRefClass::TemporaryResidual,
            ),
        ];

        for (reference, claim_open, candidate_ref_recycled, has_retain_reason, expected) in cases {
            let candidate_ref = candidate_ref_recycled.map(|recycled| CandidateRefRegistration {
                recycled,
                has_retain_reason,
            });
            let actual = classify_temporary_ref(ExitRefInput {
                reference,
                claim_open,
                candidate_ref,
            });
            assert_eq!(actual, expected, "{reference}");
        }
    }
}
