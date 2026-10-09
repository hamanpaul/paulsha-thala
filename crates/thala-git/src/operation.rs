use std::ffi::OsString;

use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
use thala_domain::git_operation::{
    GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult, ResyncReceipt,
};
use thala_domain::ids::{CandidateId, CommitId, TreeId};
use thala_domain::ports::{GitHistoryPort, GitOperationPort};
use thala_domain::ship_candidate::MergeStrategy;

use crate::cli::{GitCli, GitCliError};
use crate::identity::output_text;

impl GitOperationPort for GitCli {
    fn execute(
        &mut self,
        operation: &GitOperation,
    ) -> Result<GitOperationResult, thala_domain::git_operation::OutcomeUnknown> {
        match operation.kind {
            GitOperationKind::CreateCandidateRef => self.update_candidate_ref(operation, false),
            GitOperationKind::RecycleCandidateRef => self.update_candidate_ref(operation, true),
            GitOperationKind::DeleteBranch => self.delete_branch(operation),
            GitOperationKind::Resync => self.resync(operation),
            GitOperationKind::FormShipCandidate => self.form_ship_candidate(operation),
            GitOperationKind::Merge
            | GitOperationKind::CreatePullRequest
            | GitOperationKind::CloseIssue
            | GitOperationKind::Archive => Ok(failed(
                operation,
                "m2-not-implemented",
                "此 git 操作尚未由 M2 adapter 實作",
            )),
        }
    }
}

impl GitCli {
    fn update_candidate_ref(
        &self,
        operation: &GitOperation,
        delete: bool,
    ) -> Result<GitOperationResult, thala_domain::git_operation::OutcomeUnknown> {
        let Some(commit) = operation.expected_source.as_ref() else {
            return Ok(failed(
                operation,
                "m2-invalid-operation",
                "candidate ref 操作缺少 source commit",
            ));
        };
        let args = if delete {
            let prefix = format!("refs/thala/candidates/{}/", operation.claim.as_ref());
            let output = run_operation_command(self.run([
                OsString::from("for-each-ref"),
                OsString::from("--format=%(refname)"),
                OsString::from("--points-at"),
                commit.as_ref().into(),
                prefix.clone().into(),
            ]))?;
            let references = output_text(output.stdout, "for-each-ref candidate refs")
                .map_err(|_error| thala_domain::git_operation::OutcomeUnknown)?;
            let references = references
                .lines()
                .map(str::trim)
                .filter(|reference| reference.starts_with(&prefix))
                .collect::<Vec<_>>();
            let reference = match references.as_slice() {
                [] => {
                    return Ok(failed(
                        operation,
                        "git-candidate-ref-not-found",
                        "找不到指向 source commit 的 candidate ref",
                    ));
                }
                [reference] => *reference,
                _ => {
                    return Ok(failed(
                        operation,
                        "git-candidate-ref-ambiguous",
                        "同一 claim 有多個 candidate ref 指向 source commit",
                    ));
                }
            };
            vec![
                OsString::from("update-ref"),
                OsString::from("-d"),
                reference.into(),
                commit.as_ref().into(),
            ]
        } else {
            let Some(parents) = self.parents(commit) else {
                return Ok(failed(
                    operation,
                    "m2-invalid-operation",
                    "candidate ref 操作無法取得 source commit 的完整 parents",
                ));
            };
            let [base] = parents.as_slice() else {
                return Ok(failed(
                    operation,
                    "m2-invalid-operation",
                    "candidate ref 操作需要恰有一個 immutable source parent",
                ));
            };
            let Ok(identity) = self.candidate_identity_of(&operation.claim, commit, base) else {
                return Ok(failed(
                    operation,
                    "m2-invalid-operation",
                    "無法由 source commit 與 immutable parent 導出 candidate identity",
                ));
            };
            let candidate = candidate_id(operation.claim.clone(), identity);
            let reference = candidate_ref_name(operation.claim.as_ref(), &candidate);
            vec![
                OsString::from("update-ref"),
                reference.into(),
                commit.as_ref().into(),
            ]
        };
        let output = run_operation_command(self.run_raw(args.iter()))?;
        if output.status.success() {
            Ok(succeeded(operation, None, None))
        } else {
            Ok(provider_rejected(
                operation,
                "git-update-ref-failed",
                &output.stderr,
            ))
        }
    }

    fn delete_branch(
        &self,
        operation: &GitOperation,
    ) -> Result<GitOperationResult, thala_domain::git_operation::OutcomeUnknown> {
        let Some(target) = operation.expected_target.as_ref() else {
            return Ok(failed(
                operation,
                "m2-invalid-operation",
                "DeleteBranch 缺少 branch",
            ));
        };
        let reference = format!("refs/heads/{}", target.branch.as_ref());
        let output = run_operation_command(self.run_raw([
            OsString::from("update-ref"),
            OsString::from("-d"),
            reference.into(),
            target.commit.as_ref().into(),
        ]))?;
        if output.status.success() {
            Ok(succeeded(operation, None, None))
        } else {
            Ok(provider_rejected(
                operation,
                "git-update-ref-failed",
                &output.stderr,
            ))
        }
    }

    fn resync(
        &self,
        operation: &GitOperation,
    ) -> Result<GitOperationResult, thala_domain::git_operation::OutcomeUnknown> {
        let (Some(source), Some(target)) = (
            operation.expected_source.as_ref(),
            operation.expected_target.as_ref(),
        ) else {
            return Ok(failed(
                operation,
                "m2-invalid-operation",
                "Resync 缺少 source commit 或 new base",
            ));
        };
        let Some(parents) = self.parents(source) else {
            return Ok(failed(
                operation,
                "m2-invalid-operation",
                "Resync 無法取得 source commit 的完整 parents",
            ));
        };
        if parents.len() != 1 {
            return Ok(failed(
                operation,
                "m2-invalid-operation",
                "M2 Resync 只接受有一個 direct parent 的 source commit",
            ));
        }
        let original_base = &parents[0];
        let merged = self.merge_tree(&target.commit, source)?;
        match merged {
            MergeTreeOutcome::Error(error) => Ok(failed(operation, "git-command-failed", &error)),
            MergeTreeOutcome::Conflict => Ok(GitOperationResult::Failed {
                failure: GitOperationFailure::Conflict,
                completed_seq: operation.requested_seq,
            }),
            MergeTreeOutcome::Tree(tree) => {
                let source_work_diff = match self.work_diff_id_of(original_base, source) {
                    Ok(work_diff) => work_diff,
                    Err(error) => {
                        return Ok(failed(
                            operation,
                            "m2-git-command-failed",
                            &error.to_string(),
                        ))
                    }
                };
                let commit = match self.commit_tree(
                    &tree,
                    std::slice::from_ref(&target.commit),
                    &format!("thala resync {}", operation.id),
                )? {
                    Ok(commit) => commit,
                    Err(error) => return Ok(failed(operation, "git-commit-tree-failed", &error)),
                };
                let replayed_work_diff = match self.work_diff_id_of(&target.commit, &commit) {
                    Ok(work_diff) => work_diff,
                    Err(error) => {
                        return Ok(failed(
                            operation,
                            "m2-git-command-failed",
                            &error.to_string(),
                        ))
                    }
                };
                if replayed_work_diff != source_work_diff {
                    return Ok(failed(
                        operation,
                        "resync-diff-drift",
                        "重放後 patch-id 與 source work-diff 不同",
                    ));
                }
                let tree = match self.tree_id_of(&commit) {
                    Ok(tree) => tree,
                    Err(error) => {
                        return Ok(failed(
                            operation,
                            "m2-git-command-failed",
                            &error.to_string(),
                        ))
                    }
                };
                let touched_paths = match self.touched_paths(&commit, &target.commit) {
                    Ok(paths) => paths,
                    Err(error) => {
                        return Ok(failed(
                            operation,
                            "m2-git-command-failed",
                            &error.to_string(),
                        ))
                    }
                };
                Ok(succeeded(
                    operation,
                    None,
                    Some(ResyncReceipt {
                        commit,
                        tree,
                        work_diff: replayed_work_diff,
                        touched_paths,
                    }),
                ))
            }
        }
    }

    fn form_ship_candidate(
        &self,
        operation: &GitOperation,
    ) -> Result<GitOperationResult, thala_domain::git_operation::OutcomeUnknown> {
        let (Some(source), Some(target), Some(strategy), Some(ship_candidate)) = (
            operation.expected_source.as_ref(),
            operation.expected_target.as_ref(),
            operation.strategy,
            operation.ship_candidate.as_ref(),
        ) else {
            return Ok(failed(
                operation,
                "m2-invalid-operation",
                "FormShipCandidate 缺少 source、target、strategy 或 ship candidate",
            ));
        };
        let tree = match self.merge_tree(&target.commit, source)? {
            MergeTreeOutcome::Error(error) => {
                return Ok(failed(operation, "git-command-failed", &error));
            }
            MergeTreeOutcome::Conflict => {
                return Ok(GitOperationResult::Failed {
                    failure: GitOperationFailure::Conflict,
                    completed_seq: operation.requested_seq,
                })
            }
            MergeTreeOutcome::Tree(tree) => tree,
        };
        let parents = match strategy {
            MergeStrategy::MergeCommit => vec![target.commit.clone(), source.clone()],
            MergeStrategy::Squash | MergeStrategy::Rebase => vec![target.commit.clone()],
        };
        let message = format!("thala ship candidate {ship_candidate}");
        let commit = match self.commit_tree(&tree, &parents, &message)? {
            Ok(commit) => commit,
            Err(error) => return Ok(failed(operation, "git-commit-tree-failed", &error)),
        };
        let reference = format!("refs/thala/ship/{}/{}", operation.claim, ship_candidate);
        let output = run_operation_command(self.run_raw([
            OsString::from("update-ref"),
            reference.into(),
            commit.as_ref().into(),
        ]))?;
        if output.status.success() {
            Ok(succeeded(operation, Some(ship_candidate.clone()), None))
        } else {
            Ok(provider_rejected(
                operation,
                "git-update-ref-failed",
                &output.stderr,
            ))
        }
    }

    fn merge_tree(
        &self,
        target: &CommitId,
        source: &CommitId,
    ) -> Result<MergeTreeOutcome, thala_domain::git_operation::OutcomeUnknown> {
        let output = run_operation_command(self.run_raw([
            OsString::from("merge-tree"),
            OsString::from("--write-tree"),
            target.as_ref().into(),
            source.as_ref().into(),
        ]))?;
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let Some(tree) = stdout.lines().next() else {
                return Ok(MergeTreeOutcome::Error(
                    "merge-tree returned no tree".into(),
                ));
            };
            let tree = tree.trim();
            if tree.is_empty() {
                return Ok(MergeTreeOutcome::Error(
                    "merge-tree returned an empty tree id".into(),
                ));
            }
            return Ok(MergeTreeOutcome::Tree(TreeId::from(tree)));
        }
        if output.status.code() == Some(1) {
            return Ok(MergeTreeOutcome::Conflict);
        }
        Ok(MergeTreeOutcome::Error(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
    }

    fn commit_tree(
        &self,
        tree: &TreeId,
        parents: &[CommitId],
        message: &str,
    ) -> Result<Result<CommitId, String>, thala_domain::git_operation::OutcomeUnknown> {
        let mut args = vec![OsString::from("commit-tree"), tree.as_ref().into()];
        for parent in parents {
            args.push(OsString::from("-p"));
            args.push(parent.as_ref().into());
        }
        args.push(OsString::from("-m"));
        args.push(message.into());
        let env = commit_identity_env();
        let output = run_operation_command(self.run_raw_with_env(args.iter(), &env))?;
        if !output.status.success() {
            return Ok(Err(String::from_utf8_lossy(&output.stderr)
                .trim()
                .to_owned()));
        }
        let commit = output_text(output.stdout, "commit-tree")
            .map_err(|_error| thala_domain::git_operation::OutcomeUnknown)?;
        let commit = commit.trim();
        if commit.is_empty() {
            return Ok(Err("commit-tree returned an empty commit id".into()));
        }
        Ok(Ok(CommitId::from(commit)))
    }
}

enum MergeTreeOutcome {
    Tree(TreeId),
    Conflict,
    Error(String),
}

fn candidate_id(claim: thala_domain::ids::ClaimId, identity: CandidateIdentity) -> CandidateId {
    Candidate::new(
        claim,
        identity,
        1,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    )
    .id
}

fn candidate_ref_name(claim: &str, candidate: &CandidateId) -> String {
    format!("refs/thala/candidates/{claim}/{candidate}")
}

fn succeeded(
    operation: &GitOperation,
    ship_candidate: Option<thala_domain::ids::ShipCandidateId>,
    resync: Option<ResyncReceipt>,
) -> GitOperationResult {
    GitOperationResult::Succeeded {
        receipt: None,
        ship_candidate,
        pr_number: None,
        resync,
        archive: None,
        completed_seq: operation.requested_seq,
    }
}

fn failed(operation: &GitOperation, code: &str, message: &str) -> GitOperationResult {
    GitOperationResult::Failed {
        failure: GitOperationFailure::ProviderRejected {
            code: code.to_owned(),
            message: message.to_owned(),
        },
        completed_seq: operation.requested_seq,
    }
}

fn provider_rejected(operation: &GitOperation, code: &str, stderr: &[u8]) -> GitOperationResult {
    failed(operation, code, String::from_utf8_lossy(stderr).trim())
}

fn commit_identity_env() -> [(&'static str, OsString); 6] {
    [
        ("GIT_AUTHOR_NAME", "thala".into()),
        ("GIT_AUTHOR_EMAIL", "thala@example.invalid".into()),
        ("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z".into()),
        ("GIT_COMMITTER_NAME", "thala".into()),
        ("GIT_COMMITTER_EMAIL", "thala@example.invalid".into()),
        ("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z".into()),
    ]
}

fn run_operation_command<T>(
    output: Result<T, GitCliError>,
) -> Result<T, thala_domain::git_operation::OutcomeUnknown> {
    output.map_err(|_| thala_domain::git_operation::OutcomeUnknown)
}
