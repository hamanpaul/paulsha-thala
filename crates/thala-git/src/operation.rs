use std::collections::BTreeMap;
use std::ffi::OsString;

use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
    ResyncReceipt,
};
use thala_domain::ids::{CandidateId, CommitId, TreeId};
use thala_domain::ports::{GitHistoryPort, GitOperationPort};
use thala_domain::ship_candidate::{ConflictHunk, ConflictInfo, MergeStrategy};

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
    /// Preview the tree and work-diff a Resync would produce without changing refs or a worktree.
    pub fn resync_preview(
        &self,
        source_commit: &CommitId,
        new_base: &CommitId,
    ) -> Result<(TreeId, thala_domain::ids::WorkDiffId, CommitId), GitCliError> {
        let merge_base = self.unique_merge_base(source_commit, new_base)?;
        let output = self.run_raw([
            OsString::from("merge-tree"),
            OsString::from("--write-tree"),
            new_base.as_ref().into(),
            source_commit.as_ref().into(),
        ])?;
        let merged = if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let Some(tree) = stdout.lines().next() else {
                return Err(GitCliError::Parse("merge-tree returned no tree".into()));
            };
            let tree = tree.trim();
            if tree.is_empty() {
                return Err(GitCliError::Parse(
                    "merge-tree returned an empty tree id".into(),
                ));
            }
            MergeTreeOutcome::Tree(TreeId::from(tree))
        } else if output.status.code() == Some(1) {
            MergeTreeOutcome::Conflict
        } else {
            MergeTreeOutcome::Error(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        };
        let tree = match merged {
            MergeTreeOutcome::Tree(tree) => tree,
            MergeTreeOutcome::Conflict => {
                return Err(GitCliError::Conflict(
                    "merge-tree could not replay the source onto the new base".into(),
                ))
            }
            MergeTreeOutcome::Error(error) => return Err(GitCliError::Parse(error)),
        };
        let work_diff = self.work_diff_id_of(&merge_base, source_commit)?;
        Ok((tree, work_diff, merge_base))
    }

    /// Preview the result tree of a ship candidate without creating a commit or changing refs.
    /// `None` means the source and target conflict.
    pub fn form_ship_candidate_preview(
        &self,
        source_commit: &CommitId,
        target_commit: &CommitId,
    ) -> Result<Option<TreeId>, GitCliError> {
        match self.merge_tree(target_commit, source_commit) {
            Ok(MergeTreeOutcome::Tree(tree)) => Ok(Some(tree)),
            Ok(MergeTreeOutcome::Conflict) => Ok(None),
            Ok(MergeTreeOutcome::Error(error)) => Err(GitCliError::Parse(error)),
            Err(error) => Err(GitCliError::Command {
                command: "merge-tree --write-tree".into(),
                stderr: format!("git outcome unknown: {error:?}"),
            }),
        }
    }

    /// Read-only FormShipCandidate preview that also returns the file and line ranges reported
    /// by Git's merge-tree conflict stages. It does not create refs, commits, or worktree state.
    pub fn form_ship_candidate_preview_with_conflicts(
        &self,
        source_commit: &CommitId,
        target_commit: &CommitId,
    ) -> Result<Result<TreeId, ConflictInfo>, GitCliError> {
        let output = self.run_raw([
            OsString::from("merge-tree"),
            OsString::from("--write-tree"),
            OsString::from("-z"),
            target_commit.as_ref().into(),
            source_commit.as_ref().into(),
        ])?;
        if output.status.success() {
            let tree = output
                .stdout
                .split(|byte| *byte == 0)
                .next()
                .and_then(|value| std::str::from_utf8(value).ok())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| GitCliError::Parse("merge-tree returned no tree".into()))?;
            return Ok(Ok(TreeId::from(tree)));
        }
        if output.status.code() != Some(1) {
            return Err(self.command_error(
                [
                    OsString::from("merge-tree"),
                    OsString::from("--write-tree"),
                    OsString::from("-z"),
                    target_commit.as_ref().into(),
                    source_commit.as_ref().into(),
                ]
                .iter(),
                &output.stderr,
            ));
        }
        let mut stages: BTreeMap<String, [Option<String>; 3]> = BTreeMap::new();
        for field in output.stdout.split(|byte| *byte == 0).skip(1) {
            let Ok(field) = std::str::from_utf8(field) else {
                continue;
            };
            let Some((metadata, path)) = field.split_once('\t') else {
                continue;
            };
            let mut parts = metadata.split_whitespace();
            let (_mode, blob, stage) = (parts.next(), parts.next(), parts.next());
            let (Some(blob), Some(stage)) = (blob, stage) else {
                continue;
            };
            let Ok(index) = stage.parse::<usize>() else {
                continue;
            };
            if (1..=3).contains(&index) {
                stages.entry(path.to_owned()).or_insert([None, None, None])[index - 1] =
                    Some(blob.to_owned());
            }
        }
        if stages.is_empty() {
            return Err(GitCliError::Parse(
                "merge-tree reported conflict without file stages".into(),
            ));
        }
        let mut hunks = Vec::new();
        for (file, blobs) in stages {
            let mut ranges = Vec::new();
            for blob in blobs.iter().skip(1).flatten() {
                ranges.extend(self.blob_diff_added_ranges(&blobs[0], blob)?);
            }
            let (start, end) = ranges
                .iter()
                .fold(None::<(u32, u32)>, |range, (start, end)| match range {
                    Some((low, high)) => Some((low.min(*start), high.max(*end))),
                    None => Some((*start, *end)),
                })
                .unwrap_or((1, 1));
            hunks.push(ConflictHunk { file, start, end });
        }
        Ok(Err(ConflictInfo { hunks }))
    }

    fn blob_diff_added_ranges(
        &self,
        base: &Option<String>,
        changed: &str,
    ) -> Result<Vec<(u32, u32)>, GitCliError> {
        let Some(base) = base.as_deref() else {
            return Ok(vec![(1, 1)]);
        };
        let output = self.run_raw([
            OsString::from("diff"),
            OsString::from("--unified=0"),
            OsString::from(base),
            OsString::from(changed),
        ])?;
        if !output.status.success() && output.status.code() != Some(1) {
            return Err(GitCliError::Parse(
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(text
            .lines()
            .filter_map(parse_added_range)
            .collect::<Vec<_>>())
    }

    fn unique_merge_base(
        &self,
        source_commit: &CommitId,
        new_base: &CommitId,
    ) -> Result<CommitId, GitCliError> {
        let args = [
            OsString::from("merge-base"),
            OsString::from("--all"),
            source_commit.as_ref().into(),
            new_base.as_ref().into(),
        ];
        let output = self.run_raw(args.iter())?;
        if !output.status.success() {
            if output.status.code() == Some(1) {
                return Err(GitCliError::Unavailable(
                    "Resync source 與 new base 沒有共同 merge base".into(),
                ));
            }
            return Err(self.command_error(args.iter(), &output.stderr));
        }
        let merge_bases = output
            .stdout
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| {
                std::str::from_utf8(line)
                    .map(CommitId::from)
                    .map_err(|error| {
                        GitCliError::Parse(format!("merge-base output is not UTF-8: {error}"))
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        match merge_bases.as_slice() {
            [merge_base] => Ok(merge_base.clone()),
            [] => Err(GitCliError::Unavailable(
                "Resync requires exactly one merge base; git returned none".into(),
            )),
            _ => Err(GitCliError::Unavailable(format!(
                "Resync requires exactly one merge base; git returned {}",
                merge_bases.len()
            ))),
        }
    }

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
        let Some(candidate) = operation.candidate.as_ref() else {
            return Ok(failed(
                operation,
                "m2-invalid-operation",
                "candidate ref 操作缺少 candidate id",
            ));
        };
        let args = if delete {
            let reference = candidate_ref_name(operation.claim.as_ref(), candidate);
            let output = run_operation_command(self.run_raw([
                OsString::from("show-ref"),
                OsString::from("--verify"),
                OsString::from("--quiet"),
                reference.clone().into(),
            ]))?;
            if !output.status.success() {
                return Ok(failed(
                    operation,
                    "git-candidate-ref-not-found",
                    "找不到指定 candidate 的 canonical ref",
                ));
            }
            vec![
                OsString::from("update-ref"),
                OsString::from("-d"),
                reference.into(),
                commit.as_ref().into(),
            ]
        } else {
            let Some(ExpectedResult::ResultTree(expected_tree)) =
                operation.expected_result.as_ref()
            else {
                return Ok(failed(
                    operation,
                    "m2-invalid-operation",
                    "candidate ref 操作缺少 expected result tree",
                ));
            };
            let Some(actual_tree) = self.tree_of(commit) else {
                return Ok(failed(
                    operation,
                    "m2-candidate-tree-unavailable",
                    "candidate source commit 的 tree 無法讀取",
                ));
            };
            if &actual_tree != expected_tree {
                return Ok(failed(
                    operation,
                    "m2-candidate-tree-mismatch",
                    "candidate source commit tree 與 expected result tree 不一致",
                ));
            }
            let reference = candidate_ref_name(operation.claim.as_ref(), candidate);
            let existing = run_operation_command(self.run_raw([
                OsString::from("show-ref"),
                OsString::from("--hash"),
                OsString::from("--verify"),
                reference.clone().into(),
            ]))?;
            if existing.status.success() {
                let actual = String::from_utf8_lossy(&existing.stdout).trim().to_owned();
                return if actual == commit.as_ref() {
                    Ok(succeeded(operation, None, None))
                } else {
                    Ok(failed(
                        operation,
                        "m2-candidate-ref-conflict",
                        "candidate canonical ref 已指向另一個 commit",
                    ))
                };
            }

            // Empty old value makes creation a compare-and-swap: a competing writer cannot
            // replace the root after the existence check above.
            let zero_oid = "0".repeat(commit.as_ref().len());
            let output = run_operation_command(self.run_raw([
                OsString::from("update-ref"),
                reference.clone().into(),
                commit.as_ref().into(),
                zero_oid.into(),
            ]))?;
            if output.status.success() {
                return Ok(succeeded(operation, None, None));
            }

            let current = run_operation_command(self.run_raw([
                OsString::from("show-ref"),
                OsString::from("--hash"),
                OsString::from("--verify"),
                reference.into(),
            ]))?;
            if current.status.success()
                && String::from_utf8_lossy(&current.stdout).trim() == commit.as_ref()
            {
                return Ok(succeeded(operation, None, None));
            }
            if current.status.success() {
                return Ok(failed(
                    operation,
                    "m2-candidate-ref-conflict",
                    "candidate canonical ref 在建立期間被另一個 commit 佔用",
                ));
            }
            return Ok(provider_rejected(
                operation,
                "git-update-ref-failed",
                &output.stderr,
            ));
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
        let (expected_tree, source_work_diff, _merge_base) =
            match self.resync_preview(source, &target.commit) {
                Ok(preview) => preview,
                Err(GitCliError::Conflict(_)) => {
                    return Ok(GitOperationResult::Failed {
                        failure: GitOperationFailure::Conflict,
                        completed_seq: operation.requested_seq,
                    })
                }
                Err(error @ GitCliError::Unavailable(_)) => {
                    return Ok(failed(
                        operation,
                        "resync-merge-base-unavailable",
                        &error.to_string(),
                    ))
                }
                Err(error) => {
                    return Ok(failed(
                        operation,
                        "m2-git-command-failed",
                        &error.to_string(),
                    ))
                }
            };
        if let Some(expected_result) = operation.expected_result.as_ref() {
            match expected_result {
                ExpectedResult::ResultTree(expected) if expected != &expected_tree => {
                    return Ok(failed(
                        operation,
                        "resync-result-tree-mismatch",
                        "Resync preview tree differs from expected result tree",
                    ));
                }
                ExpectedResult::ResultTree(_) => {}
                ExpectedResult::MergeCommit(_) => {
                    return Ok(failed(
                        operation,
                        "m2-invalid-operation",
                        "Resync expected result must be a tree",
                    ));
                }
            }
        }
        let child_ref = operation
            .child_candidate
            .as_ref()
            .map(|child| candidate_ref_name(operation.claim.as_ref(), child));
        let existing_child = match child_ref.as_deref() {
            Some(reference) => match self.ref_target(reference) {
                Ok(commit) => commit,
                Err(error) => {
                    return Ok(failed(
                        operation,
                        "m2-git-command-failed",
                        &error.to_string(),
                    ))
                }
            },
            None => None,
        };
        let mut commit = if let Some(existing) = existing_child.as_ref() {
            if self.resync_commit_matches(
                existing,
                &target.commit,
                &expected_tree,
                &source_work_diff,
            ) {
                existing.clone()
            } else {
                return Ok(failed(
                    operation,
                    "m2-child-candidate-ref-conflict",
                    "Resync 子代 candidate ref 已指向不相符的 commit",
                ));
            }
        } else {
            match self.commit_tree(
                &expected_tree,
                std::slice::from_ref(&target.commit),
                &format!("thala resync {}", operation.id),
            )? {
                Ok(commit) => commit,
                Err(error) => return Ok(failed(operation, "git-commit-tree-failed", &error)),
            }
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
        let result_tree = match self.tree_id_of(&commit) {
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
        if let Some(reference) = child_ref.as_deref() {
            match self.update_ref_cas(reference, &commit, None) {
                Ok(true) => {}
                Ok(false) => {
                    let raced = match self.ref_target(reference) {
                        Ok(Some(commit)) => commit,
                        Ok(None) => {
                            return Ok(failed(
                                operation,
                                "git-child-candidate-ref-failed",
                                "Resync 子代 candidate ref 未能建立",
                            ))
                        }
                        Err(error) => {
                            return Ok(failed(
                                operation,
                                "m2-git-command-failed",
                                &error.to_string(),
                            ))
                        }
                    };
                    if !self.resync_commit_matches(
                        &raced,
                        &target.commit,
                        &expected_tree,
                        &source_work_diff,
                    ) {
                        return Ok(failed(
                            operation,
                            "m2-child-candidate-ref-conflict",
                            "Resync 子代 candidate ref 在建立期間被不相符的 commit 佔用",
                        ));
                    }
                    commit = raced;
                }
                Err(error) => {
                    return Ok(failed(
                        operation,
                        "git-child-candidate-ref-failed",
                        &error.to_string(),
                    ))
                }
            }
        }
        Ok(succeeded(
            operation,
            None,
            Some(ResyncReceipt {
                commit,
                tree: result_tree,
                work_diff: replayed_work_diff,
                touched_paths,
            }),
        ))
    }

    fn resync_commit_matches(
        &self,
        commit: &CommitId,
        target: &CommitId,
        expected_tree: &TreeId,
        expected_work_diff: &thala_domain::ids::WorkDiffId,
    ) -> bool {
        self.parents(commit).as_deref() == Some(std::slice::from_ref(target))
            && self.tree_id_of(commit).ok().as_ref() == Some(expected_tree)
            && self.work_diff_id_of(target, commit).ok().as_ref() == Some(expected_work_diff)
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

fn parse_added_range(line: &str) -> Option<(u32, u32)> {
    let hunk = line.strip_prefix("@@ ")?.split(" @@").next()?;
    let added = hunk.split_whitespace().nth(1)?.strip_prefix('+')?;
    let (start, count): (u32, u32) = match added.split_once(',') {
        Some((start, count)) => (start.parse().ok()?, count.parse().ok()?),
        None => (added.parse().ok()?, 1),
    };
    Some((start, start.saturating_add(count.saturating_sub(1))))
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
