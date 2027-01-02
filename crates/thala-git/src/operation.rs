use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;

use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
    MergeReceipt, OutcomeUnknown, ResyncReceipt,
};
use thala_domain::ids::{CandidateId, CommitId, TreeId};
use thala_domain::merge_queue::MergeIntentRecord;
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
            GitOperationKind::Merge => self.execute_merge_with_intent(operation, None, |_| Ok(())),
            GitOperationKind::CreatePullRequest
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
    /// Execute the local Merge after the caller durably records its intent. On recovery the
    /// supplied intent is authoritative even if the ship ref has disappeared or changed.
    /// The callback runs outside any Git ref lock and must commit before returning success.
    pub fn execute_merge_with_intent(
        &self,
        operation: &GitOperation,
        intent: Option<&MergeIntentRecord>,
        persist_intent: impl FnOnce(&MergeIntentRecord) -> Result<(), OutcomeUnknown>,
    ) -> Result<GitOperationResult, OutcomeUnknown> {
        let (
            Some(source),
            Some(target),
            Some(strategy),
            Some(ship),
            Some(ExpectedResult::ResultTree(expected_tree)),
        ) = (
            operation.expected_source.as_ref(),
            operation.expected_target.as_ref(),
            operation.strategy,
            operation.ship_candidate.as_ref(),
            operation.expected_result.as_ref(),
        )
        else {
            return Ok(failed(
                operation,
                "m4-invalid-operation",
                "Merge 缺少完整的 ship 綁定",
            ));
        };
        if operation.kind != GitOperationKind::Merge {
            return Ok(failed(
                operation,
                "m4-invalid-operation",
                "Merge 執行者只接受 Merge",
            ));
        }
        let planned = match intent {
            Some(intent) => intent.clone(),
            None => {
                let reference = format!("refs/thala/ship/{}/{}", operation.claim, ship);
                let Some(commit) = self.ref_target(&reference).map_err(|_| OutcomeUnknown)? else {
                    return Ok(GitOperationResult::Failed {
                        failure: GitOperationFailure::ExpectedSourceMissing,
                        completed_seq: operation.requested_seq,
                    });
                };
                MergeIntentRecord {
                    operation: operation.id.clone(),
                    planned_commit: commit,
                    planned_tree: expected_tree.clone(),
                    expected_old: target.commit.clone(),
                    strategy,
                    created_seq: operation.requested_seq,
                }
            }
        };
        let parents = match strategy {
            MergeStrategy::MergeCommit => vec![target.commit.clone(), source.clone()],
            MergeStrategy::Squash | MergeStrategy::Rebase => vec![target.commit.clone()],
        };
        if planned.operation != operation.id
            || planned.expected_old != target.commit
            || planned.strategy != strategy
            || &planned.planned_tree != expected_tree
        {
            return Ok(failed(
                operation,
                "ship-ref-mismatch",
                "ship ref 的 tree 或 parent topology 與核准的 ship 綁定不符",
            ));
        }
        // Read failures (including unavailable/shallow parents) are not proof of a
        // mismatch. A previous CAS may already have succeeded with its result lost;
        // keep that operation pending until Git can provide the validation facts.
        let tree = self
            .tree_id_of(&planned.planned_commit)
            .map_err(|_| OutcomeUnknown)?;
        let actual_parents = self
            .parents(&planned.planned_commit)
            .ok_or(OutcomeUnknown)?;
        if &tree != expected_tree || actual_parents != parents {
            return Ok(failed(
                operation,
                "ship-ref-mismatch",
                "ship ref 的 tree 或 parent topology 與核准的 ship 綁定不符",
            ));
        }
        persist_intent(&planned)?;
        let reference = format!("refs/heads/{}", target.branch);
        let in_history = || -> Result<bool, OutcomeUnknown> {
            let output = self
                .run_raw([
                    "merge-base",
                    "--is-ancestor",
                    planned.planned_commit.as_ref(),
                    &reference,
                ])
                .map_err(|_| OutcomeUnknown)?;
            match output.status.code() {
                Some(0) => Ok(true),
                Some(1) => Ok(false),
                _ => Err(OutcomeUnknown),
            }
        };
        let success = || {
            let mut result = succeeded(operation, None, None);
            if let GitOperationResult::Succeeded { receipt, .. } = &mut result {
                *receipt = Some(MergeReceipt {
                    commit: planned.planned_commit.clone(),
                    tree: planned.planned_tree.clone(),
                    strategy_used: planned.strategy,
                });
            }
            result
        };
        if in_history()? {
            return Ok(success());
        }
        match self.update_ref_cas(
            &reference,
            &planned.planned_commit,
            Some(&planned.expected_old),
        ) {
            Ok(true) => Ok(success()),
            Ok(false) => {
                // Another writer may have advanced past our commit after the CAS observation.
                if in_history()? {
                    return Ok(success());
                }
                let actual = self
                    .ref_target(&reference)
                    .map_err(|_| OutcomeUnknown)?
                    .unwrap_or_else(|| CommitId::from(""));
                Ok(GitOperationResult::Failed {
                    failure: GitOperationFailure::ExpectedTargetMismatch { actual },
                    completed_seq: operation.requested_seq,
                })
            }
            Err(_) => {
                if in_history()? {
                    Ok(success())
                } else {
                    Err(OutcomeUnknown)
                }
            }
        }
    }

    /// Check whether a commit object is readable without touching refs or worktrees.
    /// `Ok(false)` is reserved for Git's missing-object response; other Git failures stay errors.
    pub fn commit_object_exists(
        &self,
        commit: &thala_domain::ids::CommitId,
    ) -> Result<bool, GitCliError> {
        let args = [OsString::from("cat-file"), OsString::from("--batch-check")];
        let input = format!("{}\n", commit.as_ref());
        let output = self.run_input(args.iter(), input.as_bytes())?;
        if !output.status.success() {
            return Err(self.command_error(args.iter(), &output.stderr));
        }
        if !output.stderr.is_empty() {
            return Err(self.command_error(args.iter(), &output.stderr));
        }
        let response = String::from_utf8(output.stdout)
            .map_err(|error| GitCliError::Parse(format!("cat-file 回傳非 UTF-8 結果：{error}")))?;
        let fields = response.split_whitespace().collect::<Vec<_>>();
        match fields.as_slice() {
            [_, "missing"] => Ok(false),
            [_, "commit", _] => Ok(true),
            [_, object_type, _] => Err(GitCliError::Parse(format!(
                "預期 commit object，cat-file 回報 {object_type}"
            ))),
            _ => Err(GitCliError::Parse(format!(
                "cat-file --batch-check 回傳非預期結果：{}",
                response.trim()
            ))),
        }
    }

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
    ) -> Result<(TreeId, Option<ConflictInfo>), GitCliError> {
        let args = [
            OsString::from("-c"),
            OsString::from("merge.conflictStyle=merge"),
            OsString::from("merge-tree"),
            OsString::from("--write-tree"),
            OsString::from("-z"),
            target_commit.as_ref().into(),
            source_commit.as_ref().into(),
        ];
        let output = self.run_raw(args.iter())?;
        if !output.status.success() && (output.status.code() != Some(1) || output.stdout.is_empty())
        {
            return Err(self.status_error(args.iter(), &output));
        }
        let tree = output
            .stdout
            .split(|byte| *byte == 0)
            .next()
            .and_then(|value| std::str::from_utf8(value).ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| GitCliError::Parse("merge-tree returned no tree".into()))?;
        let tree = TreeId::from(tree);
        if output.status.success() {
            return Ok((tree, None));
        }
        let binary_conflicts = merge_tree_binary_conflict_paths(&output.stdout);
        let mut stages: BTreeMap<String, [Option<(String, String)>; 3]> = BTreeMap::new();
        for field in output.stdout.split(|byte| *byte == 0).skip(1) {
            let Ok(field) = std::str::from_utf8(field) else {
                continue;
            };
            let Some((metadata, path)) = field.split_once('\t') else {
                continue;
            };
            let mut parts = metadata.split_whitespace();
            let (mode, blob, stage) = (parts.next(), parts.next(), parts.next());
            let (Some(mode), Some(blob), Some(stage)) = (mode, blob, stage) else {
                continue;
            };
            let Ok(index) = stage.parse::<usize>() else {
                continue;
            };
            if (1..=3).contains(&index) {
                stages.entry(path.to_owned()).or_insert([None, None, None])[index - 1] =
                    Some((mode.to_owned(), blob.to_owned()));
            }
        }
        if stages.is_empty() {
            return Err(GitCliError::Parse(
                "merge-tree reported conflict without file stages".into(),
            ));
        }
        let mut hunks = Vec::new();
        for (file, file_stages) in &stages {
            if binary_conflicts.contains(file) {
                hunks.push(ConflictHunk {
                    file: file.clone(),
                    start: 0,
                    end: 0,
                });
                continue;
            }
            let non_text_mode = file_stages
                .iter()
                .flatten()
                .any(|(mode, _)| !matches!(mode.as_str(), "100644" | "100755"));
            let binary_input = self.conflict_has_binary_input(file_stages)?;
            if non_text_mode || binary_input {
                hunks.push(ConflictHunk {
                    file: file.clone(),
                    start: 0,
                    end: 0,
                });
                continue;
            }
            let non_text_attribute = self.conflict_has_non_text_attributes(target_commit, file)?;
            if non_text_attribute {
                hunks.push(ConflictHunk {
                    file: file.clone(),
                    start: 0,
                    end: 0,
                });
                continue;
            }
            let object = format!("{}:{file}", tree.as_ref());
            let blob = self.run([
                OsString::from("cat-file"),
                OsString::from("blob"),
                object.into(),
            ])?;
            let mut file_hunks = parse_conflict_marker_hunks(file, &blob.stdout)?;
            if file_hunks.is_empty() {
                // Binary and delete/modify conflicts have no textual marker range. Keep a
                // non-covering sentinel so they cannot authorize an unrelated text edit.
                file_hunks.push(ConflictHunk {
                    file: file.clone(),
                    start: 0,
                    end: 0,
                });
            }
            hunks.extend(file_hunks);
        }
        hunks.sort_by(|left, right| {
            (&left.file, left.start, left.end).cmp(&(&right.file, right.start, right.end))
        });
        Ok((tree, Some(ConflictInfo { hunks })))
    }

    fn conflict_has_binary_input(
        &self,
        file_stages: &[Option<(String, String)>; 3],
    ) -> Result<bool, GitCliError> {
        for (_, object) in file_stages.iter().flatten() {
            let blob = self.run([
                OsString::from("cat-file"),
                OsString::from("blob"),
                OsString::from(object),
            ])?;
            let sample = &blob.stdout[..blob.stdout.len().min(8_000)];
            if sample.contains(&0) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// 只看 `merge`。`-text` 只是不轉換行尾，Git 仍照文字合併並產生衝突標記。
    fn conflict_has_non_text_attributes(
        &self,
        target: &CommitId,
        file: &str,
    ) -> Result<bool, GitCliError> {
        let index = tempfile::Builder::new()
            .prefix("thala-git-target-attributes-")
            .tempfile()
            .map_err(|error| {
                GitCliError::Parse(format!("create target attribute index: {error}"))
            })?;
        let env = [("GIT_INDEX_FILE", index.path().as_os_str().to_os_string())];
        let read_tree =
            self.run_raw_with_env([OsString::from("read-tree"), target.as_ref().into()], &env)?;
        if !read_tree.status.success() {
            return Err(self.command_error(
                [OsString::from("read-tree"), target.as_ref().into()],
                &read_tree.stderr,
            ));
        }
        let output = self.run_raw_with_env(
            [
                OsString::from("check-attr"),
                OsString::from("--cached"),
                OsString::from("-z"),
                OsString::from("merge"),
                OsString::from("--"),
                OsString::from(file),
            ],
            &env,
        )?;
        if !output.status.success() {
            return Err(self.command_error(
                [
                    OsString::from("check-attr"),
                    OsString::from("--cached"),
                    OsString::from("-z"),
                    OsString::from("merge"),
                    OsString::from("--"),
                    OsString::from(file),
                ],
                &output.stderr,
            ));
        }
        let fields = output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|field| !field.is_empty())
            .collect::<Vec<_>>();
        for attributes in fields.chunks_exact(3) {
            if matches!(attributes[2], b"binary" | b"unset") {
                return Ok(true);
            }
        }
        Ok(false)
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
                let Some(ExpectedResult::ResultTree(expected_tree)) =
                    operation.expected_result.as_ref()
                else {
                    return Ok(failed(
                        operation,
                        "form-ship-conflict-preview-missing",
                        "衝突的 FormShipCandidate intent 缺少 expected result tree",
                    ));
                };
                let (actual_tree, conflict) =
                    match self.form_ship_candidate_preview_with_conflicts(source, &target.commit) {
                        Ok(preview) => preview,
                        Err(error) => {
                            return Ok(failed(
                                operation,
                                "form-ship-conflict-preview-failed",
                                &error.to_string(),
                            ));
                        }
                    };
                if &actual_tree != expected_tree || conflict.is_none() {
                    return Ok(failed(
                        operation,
                        "form-ship-conflict-preview-mismatch",
                        &format!(
                            "FormShipCandidate conflict preview changed: expected tree={expected_tree}, actual tree={actual_tree}, conflict={}",
                            conflict.is_some()
                        ),
                    ));
                }
                let reference = format!("refs/thala/ship/{}/{}", operation.claim, ship_candidate);
                let created = match self.update_ref_cas(&reference, source, None) {
                    Ok(true) => true,
                    Ok(false) | Err(_) => self
                        .ref_target(&reference)
                        .is_ok_and(|existing| existing.as_ref() == Some(source)),
                };
                if !created {
                    return Ok(failed(
                        operation,
                        "git-ship-conflict-ref-failed",
                        "衝突處理 ship ref 未建立或已指向不同 commit",
                    ));
                }
                return Ok(GitOperationResult::Failed {
                    failure: GitOperationFailure::Conflict,
                    completed_seq: operation.requested_seq,
                });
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

fn merge_tree_binary_conflict_paths(output: &[u8]) -> BTreeSet<String> {
    let fields = output.split(|byte| *byte == 0).collect::<Vec<_>>();
    let mut files = BTreeSet::new();
    for (index, field) in fields.iter().enumerate() {
        if field
            .windows(b"CONFLICT (binary)".len())
            .any(|window| window == b"CONFLICT (binary)")
        {
            if let Some(path) = index
                .checked_sub(1)
                .and_then(|previous| fields.get(previous))
                .and_then(|path| std::str::from_utf8(path).ok())
                .filter(|path| !path.is_empty() && path.parse::<u32>().is_err())
            {
                files.insert(path.to_owned());
            }
        }
        if let Ok(message) = std::str::from_utf8(field) {
            if let Some((_, detail)) = message.split_once("Cannot merge binary files: ") {
                if let Some(path) = detail
                    .split_once(" (")
                    .map_or(Some(detail), |(path, _)| Some(path))
                {
                    if !path.is_empty() {
                        files.insert(path.to_owned());
                    }
                }
            }
        }
    }
    files
}

fn parse_conflict_marker_hunks(file: &str, bytes: &[u8]) -> Result<Vec<ConflictHunk>, GitCliError> {
    // Git treats a NUL byte in the first 8 KiB as a binary blob, even when the
    // surrounding bytes happen to form valid UTF-8.
    if bytes[..bytes.len().min(8_000)].contains(&0) {
        return Ok(vec![ConflictHunk {
            file: file.to_owned(),
            start: 0,
            end: 0,
        }]);
    }
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            return Ok(vec![ConflictHunk {
                file: file.to_owned(),
                start: 0,
                end: 0,
            }]);
        }
    };
    let mut start = None;
    let mut separator_seen = false;
    let mut hunks = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line_number = u32::try_from(index + 1).unwrap_or(u32::MAX);
        if start.is_none() {
            if line.starts_with("<<<<<<<") {
                start = Some(line_number);
                separator_seen = false;
            }
            continue;
        }
        if !separator_seen && line.starts_with("=======") {
            separator_seen = true;
        } else if separator_seen && line.starts_with(">>>>>>>") {
            hunks.push(ConflictHunk {
                file: file.to_owned(),
                start: start.take().expect("active conflict marker has a start"),
                end: line_number,
            });
            separator_seen = false;
        }
    }
    if start.is_some() {
        return Err(GitCliError::Parse(format!(
            "merge-tree conflict markers are incomplete in {file}"
        )));
    }
    Ok(hunks)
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::{Command, Output};

    use super::*;

    fn git(repo: &std::path::Path, args: &[&str]) -> Output {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .expect("run Git fixture command");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    fn commit_id(repo: &std::path::Path) -> CommitId {
        CommitId::from(
            String::from_utf8(git(repo, &["rev-parse", "HEAD"]).stdout)
                .expect("commit id is UTF-8")
                .trim(),
        )
    }

    // F-MQ1..5: real local refs, object trees and parent topology. Returning the M2
    // placeholder, skipping CAS, or merging a different tree must make these red.
    fn local_merge_fixture(
        strategy: MergeStrategy,
    ) -> (crate::fixture::RepoFixture, GitOperation, CommitId) {
        use thala_domain::ids::{BranchName, ClaimId, OperationId, RepoId, Seq, ShipCandidateId};
        use thala_domain::ship_candidate::TargetTip;
        let mut fixture = crate::fixture::RepoFixture::init(false);
        let target = fixture.cli.ref_target("refs/heads/main").unwrap().unwrap();
        let source = fixture.commit_file("change.txt", b"tested change\n", "source");
        fixture.branch("source", &source);
        fixture.branch("main", &target);
        let tree = fixture
            .cli
            .form_ship_candidate_preview(&source, &target)
            .unwrap()
            .unwrap();
        let mut op = GitOperation {
            id: OperationId::from("form"),
            claim: ClaimId::from("merge-claim"),
            kind: GitOperationKind::FormShipCandidate,
            expected_source: Some(source),
            expected_target: Some(TargetTip {
                repo: RepoId::from("repo"),
                branch: BranchName::from("main"),
                commit: target,
            }),
            strategy: Some(strategy),
            expected_result: Some(ExpectedResult::ResultTree(tree)),
            ship_candidate: Some(ShipCandidateId::from("tested-ship")),
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(10),
            result: None,
        };
        assert!(matches!(
            fixture.cli.execute(&op).unwrap(),
            GitOperationResult::Succeeded { .. }
        ));
        let planned = fixture
            .cli
            .ref_target("refs/thala/ship/merge-claim/tested-ship")
            .unwrap()
            .unwrap();
        op.id = OperationId::from("merge");
        op.kind = GitOperationKind::Merge;
        (fixture, op, planned)
    }

    #[test]
    fn c7_c_live_strategy_parity_merged_tree_equals_tested() {
        for strategy in [
            MergeStrategy::MergeCommit,
            MergeStrategy::Squash,
            MergeStrategy::Rebase,
        ] {
            let (mut fixture, operation, planned) = local_merge_fixture(strategy);
            let result = fixture.cli.execute(&operation).unwrap();
            let GitOperationResult::Succeeded {
                receipt: Some(receipt),
                ..
            } = result
            else {
                panic!("Merge must return a receipt: {result:?}")
            };
            assert_eq!(receipt.commit, planned);
            assert_eq!(receipt.tree, fixture.cli.tree_of(&planned).unwrap());
            assert_eq!(receipt.strategy_used, strategy);
            assert_eq!(
                fixture.cli.ref_target("refs/heads/main").unwrap(),
                Some(planned)
            );
        }
    }

    #[test]
    fn c7_b_live_target_moves_after_approval_cas_fails_and_rebinds() {
        let (mut fixture, operation, planned) = local_merge_fixture(MergeStrategy::MergeCommit);
        let target = operation.expected_target.as_ref().unwrap();
        let moved = fixture
            .cli
            .commit_tree(
                &fixture.cli.tree_of(&target.commit).unwrap(),
                std::slice::from_ref(&target.commit),
                "external target advance",
            )
            .unwrap()
            .unwrap();
        fixture.branch("main", &moved);
        assert!(
            matches!(fixture.cli.execute(&operation).unwrap(), GitOperationResult::Failed {
            failure: GitOperationFailure::ExpectedTargetMismatch { actual }, ..
        } if actual == moved)
        );
        assert_eq!(
            fixture.cli.ref_target("refs/heads/main").unwrap(),
            Some(moved)
        );
        assert!(!fixture.cli.commit_is_ancestor(&planned, &target.commit));
    }

    #[test]
    fn s7_merge_ship_ref_missing_tree_or_topology_mismatch_never_updates_target() {
        for case in ["missing", "tree", "parents"] {
            let (mut fixture, operation, _) = local_merge_fixture(MergeStrategy::MergeCommit);
            let target = &operation.expected_target.as_ref().unwrap().commit;
            let reference = "refs/thala/ship/merge-claim/tested-ship";
            if case == "missing" {
                fixture.cli.run(["update-ref", "-d", reference]).unwrap();
            } else {
                let tree = if case == "tree" {
                    fixture.cli.tree_of(target).unwrap()
                } else {
                    fixture
                        .cli
                        .tree_of(operation.expected_source.as_ref().unwrap())
                        .unwrap()
                };
                let parents = if case == "parents" {
                    vec![target.clone()]
                } else {
                    vec![
                        target.clone(),
                        operation.expected_source.as_ref().unwrap().clone(),
                    ]
                };
                let replacement = fixture
                    .cli
                    .commit_tree(&tree, &parents, "invalid ship")
                    .unwrap()
                    .unwrap();
                fixture.branch("unused", &replacement);
                fixture
                    .cli
                    .run(["update-ref", reference, replacement.as_ref()])
                    .unwrap();
            }
            let result = fixture.cli.execute(&operation).unwrap();
            if case == "missing" {
                assert!(matches!(
                    result,
                    GitOperationResult::Failed {
                        failure: GitOperationFailure::ExpectedSourceMissing,
                        ..
                    }
                ));
            } else {
                assert!(
                    matches!(result, GitOperationResult::Failed { failure: GitOperationFailure::ProviderRejected { code, .. }, .. } if code == "ship-ref-mismatch")
                );
            }
            assert_eq!(
                fixture.cli.ref_target("refs/heads/main").unwrap().as_ref(),
                Some(target)
            );
        }
    }

    fn local_ship(operation: &GitOperation) -> thala_domain::ship_candidate::ShipCandidate {
        let Some(ExpectedResult::ResultTree(tree)) = &operation.expected_result else {
            panic!("fixture tree")
        };
        thala_domain::ship_candidate::ShipCandidate::new(
            operation.claim.clone(),
            CandidateId::from("source"),
            operation.expected_target.clone().unwrap(),
            operation.strategy.unwrap(),
            tree.clone(),
            None,
            operation.requested_seq,
        )
    }

    #[test]
    fn v8_r1_live_external_advance_after_merge_still_done() {
        let (mut fixture, mut operation, planned) = local_merge_fixture(MergeStrategy::MergeCommit);
        operation.result = Some(fixture.cli.execute(&operation).unwrap());
        let advanced = fixture
            .cli
            .commit_tree(
                &fixture.cli.tree_of(&planned).unwrap(),
                std::slice::from_ref(&planned),
                "after merge",
            )
            .unwrap()
            .unwrap();
        fixture.branch("main", &advanced);
        assert_eq!(
            thala_domain::git_operation::reconcile_merge(
                &operation,
                &local_ship(&operation),
                &fixture.cli
            ),
            thala_domain::git_operation::MergeReconciliation::Done {
                merge_commit: planned
            }
        );
    }

    #[test]
    fn v8_r2_live_receipt_lost_recovered_without_remerge() {
        let (mut fixture, operation, planned) = local_merge_fixture(MergeStrategy::MergeCommit);
        assert!(matches!(
            fixture.cli.execute(&operation).unwrap(),
            GitOperationResult::Succeeded { .. }
        ));
        fixture
            .cli
            .run([
                "update-ref",
                "-d",
                "refs/thala/ship/merge-claim/tested-ship",
            ])
            .unwrap();
        assert_eq!(
            thala_domain::git_operation::reconcile_merge(
                &operation,
                &local_ship(&operation),
                &fixture.cli
            ),
            thala_domain::git_operation::MergeReconciliation::ReceiptMissingRecovered {
                merge_commit: planned
            }
        );
    }

    #[test]
    fn v8_live_tree_mismatch_never_done() {
        let (fixture, mut operation, _) = local_merge_fixture(MergeStrategy::MergeCommit);
        let target = operation.expected_target.as_ref().unwrap();
        let wrong_tree = fixture.cli.tree_of(&target.commit).unwrap();
        let wrong = fixture
            .cli
            .commit_tree(
                &wrong_tree,
                &[
                    target.commit.clone(),
                    operation.expected_source.clone().unwrap(),
                ],
                "wrong tree",
            )
            .unwrap()
            .unwrap();
        fixture.branch("main", &wrong);
        operation.result = Some(GitOperationResult::Succeeded {
            receipt: Some(MergeReceipt {
                commit: wrong,
                tree: wrong_tree.clone(),
                strategy_used: MergeStrategy::MergeCommit,
            }),
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: operation.requested_seq,
        });
        assert!(
            matches!(thala_domain::git_operation::reconcile_merge(&operation, &local_ship(&operation), &fixture.cli), thala_domain::git_operation::MergeReconciliation::TreeMismatch { actual, .. } if actual == wrong_tree)
        );
    }

    #[test]
    fn s7_merge_intent_reused_after_kill_before_cas() {
        for after_cas in [false, true] {
            let (fixture, operation, planned) = local_merge_fixture(MergeStrategy::MergeCommit);
            let mut saved = None;
            let first = fixture
                .cli
                .execute_merge_with_intent(&operation, None, |intent| {
                    saved = Some(intent.clone());
                    if after_cas {
                        Ok(())
                    } else {
                        Err(OutcomeUnknown)
                    }
                });
            if after_cas {
                assert!(matches!(
                    first.unwrap(),
                    GitOperationResult::Succeeded { .. }
                ));
            } else {
                assert_eq!(first, Err(OutcomeUnknown));
                assert_eq!(
                    fixture.cli.ref_target("refs/heads/main").unwrap(),
                    Some(operation.expected_target.as_ref().unwrap().commit.clone())
                );
            }
            fixture
                .cli
                .run([
                    "update-ref",
                    "-d",
                    "refs/thala/ship/merge-claim/tested-ship",
                ])
                .unwrap();
            let intent = saved.unwrap();
            assert_eq!(intent.planned_commit, planned);
            let second = fixture
                .cli
                .execute_merge_with_intent(&operation, Some(&intent), |reused| {
                    assert_eq!(reused, &intent);
                    Ok(())
                })
                .unwrap();
            assert!(
                matches!(second, GitOperationResult::Succeeded { receipt: Some(receipt), .. } if receipt.commit == planned)
            );
            assert_eq!(
                fixture.cli.ref_target("refs/heads/main").unwrap(),
                Some(planned)
            );
        }
    }

    #[test]
    fn binary_conflict_blob_uses_non_text_conflict_sentinel() {
        assert_eq!(
            parse_conflict_marker_hunks("binary.dat", &[0, 0xff, 0, 1])
                .expect("binary conflicts are represented, not rejected"),
            vec![ConflictHunk {
                file: "binary.dat".into(),
                start: 0,
                end: 0,
            }]
        );
    }

    #[test]
    fn binary_conflict_blob_with_utf8_nul_uses_non_text_conflict_sentinel() {
        let bytes = b"<<<<<<< source\nvalid utf8\0 payload\n=======\n>>>>>>> target\n";
        assert_eq!(
            parse_conflict_marker_hunks("binary.dat", bytes)
                .expect("binary conflicts are represented, not rejected"),
            vec![ConflictHunk {
                file: "binary.dat".into(),
                start: 0,
                end: 0,
            }]
        );
    }

    #[test]
    fn merge_binary_conflict_with_incomplete_utf8_marker_uses_git_conflict_type() {
        let fixture = crate::fixture::RepoFixture::init(false);
        fixture.commit_file(
            ".gitattributes",
            b"marker.txt merge=binary\n",
            "set binary merge driver",
        );
        let base = fixture.commit_file("marker.txt", b"base\n", "base marker");
        let source = git(
            fixture.dir.path(),
            &["switch", "--quiet", "-c", "source", base.as_ref()],
        );
        assert!(source.status.success());
        let source = fixture.commit_file("marker.txt", b"source side\n", "source");
        let target_switch = git(fixture.dir.path(), &["switch", "--quiet", "main"]);
        assert!(target_switch.status.success());
        let target = fixture.commit_file("marker.txt", b"<<<<<<< incomplete marker\n", "target");

        let (_tree, conflict) = fixture
            .cli
            .form_ship_candidate_preview_with_conflicts(&source, &target)
            .expect("a binary merge conflict is represented as facts");

        let hunks = conflict.expect("Git reports a conflict").hunks;
        assert_eq!(
            hunks,
            vec![ConflictHunk {
                file: "marker.txt".into(),
                start: 0,
                end: 0,
            }],
            "merge=binary must be classified before parsing the legal UTF-8 marker-like content"
        );
    }

    struct ConflictPreviewFixture {
        _worktree_repo: crate::fixture::RepoFixture,
        _bare_dir: Option<tempfile::TempDir>,
        cli: GitCli,
        source: CommitId,
        target: CommitId,
    }

    fn conflict_preview_fixture(input_has_nul: bool, bare: bool) -> ConflictPreviewFixture {
        let fixture = crate::fixture::RepoFixture::init(false);
        let base_attributes = b"marker.txt text\n";
        fixture.commit_file(".gitattributes", base_attributes, "base attributes");
        let base = fixture.commit_file("marker.txt", b"base\n", "base file");
        let switched = git(
            fixture.dir.path(),
            &["switch", "--quiet", "-c", "source", base.as_ref()],
        );
        assert!(switched.status.success());
        fixture.commit_file(".gitattributes", base_attributes, "source attributes");
        let source_bytes: &[u8] = if input_has_nul {
            b"source\0binary payload\n"
        } else {
            b"source side\n"
        };
        let source = fixture.commit_file("marker.txt", source_bytes, "source change");

        let switched = git(fixture.dir.path(), &["switch", "--quiet", "main"]);
        assert!(switched.status.success());
        let target_attributes: &[u8] = if input_has_nul {
            base_attributes
        } else {
            b"marker.txt -merge\n"
        };
        fixture.commit_file(".gitattributes", target_attributes, "target attributes");
        let target = fixture.commit_file(
            "marker.txt",
            b"<<<<<<< incomplete marker\n",
            "target change",
        );
        let switched = git(fixture.dir.path(), &["switch", "--quiet", "source"]);
        assert!(switched.status.success());

        if bare {
            let bare_dir = tempfile::tempdir().expect("create bare repository parent");
            let bare_path = bare_dir.path().join("repository.git");
            let bare_path = bare_path.to_string_lossy().into_owned();
            let cloned = git(
                fixture.dir.path(),
                &["clone", "--quiet", "--bare", ".", &bare_path],
            );
            assert!(cloned.status.success());
            let cli = GitCli::open(&bare_path).expect("open bare fixture repository");
            ConflictPreviewFixture {
                _worktree_repo: fixture,
                _bare_dir: Some(bare_dir),
                cli,
                source,
                target,
            }
        } else {
            ConflictPreviewFixture {
                cli: fixture.cli.clone(),
                _worktree_repo: fixture,
                _bare_dir: None,
                source,
                target,
            }
        }
    }

    fn assert_conflict_sentinel(fixture: &ConflictPreviewFixture) {
        let (_, conflict) = fixture
            .cli
            .form_ship_candidate_preview_with_conflicts(&fixture.source, &fixture.target)
            .expect("preview should classify non-text conflict instead of parsing markers");
        assert_eq!(
            conflict.expect("Git reports a merge conflict").hunks,
            vec![ConflictHunk {
                file: "marker.txt".into(),
                start: 0,
                end: 0,
            }]
        );
    }

    fn binary_driver_message_fixture() -> ConflictPreviewFixture {
        let fixture = crate::fixture::RepoFixture::init(false);
        fixture.commit_file(".gitattributes", b"marker.txt text\n", "base attributes");
        let base = fixture.commit_file("marker.txt", b"base\n", "base file");
        let switched = git(
            fixture.dir.path(),
            &["switch", "--quiet", "-c", "source", base.as_ref()],
        );
        assert!(switched.status.success());
        fixture.commit_file(
            ".gitattributes",
            b"marker.txt merge=binary\n",
            "source binary driver",
        );
        let source = fixture.commit_file("marker.txt", b"source side\n", "source change");
        let switched = git(fixture.dir.path(), &["switch", "--quiet", "main"]);
        assert!(switched.status.success());
        fixture.commit_file(
            ".gitattributes",
            b"marker.txt text\n",
            "target text attributes",
        );
        let target = fixture.commit_file(
            "marker.txt",
            b"<<<<<<< incomplete marker\n",
            "target change",
        );
        let switched = git(fixture.dir.path(), &["switch", "--quiet", "source"]);
        assert!(switched.status.success());
        ConflictPreviewFixture {
            cli: fixture.cli.clone(),
            _worktree_repo: fixture,
            _bare_dir: None,
            source,
            target,
        }
    }

    #[test]
    fn wp10_r16_merge_tree_binary_conflict_message_precedes_target_text_attributes() {
        assert_conflict_sentinel(&binary_driver_message_fixture());
    }

    #[test]
    fn wp10_r16_minus_merge_attribute_uses_target_tree_in_worktree_layout() {
        assert_conflict_sentinel(&conflict_preview_fixture(false, false));
    }

    #[test]
    fn wp10_r16_minus_merge_attribute_uses_target_tree_in_bare_layout() {
        assert_conflict_sentinel(&conflict_preview_fixture(false, true));
    }

    #[test]
    fn wp10_r16_input_side_nul_is_binary_in_worktree_layout() {
        assert_conflict_sentinel(&conflict_preview_fixture(true, false));
    }

    #[test]
    fn wp10_r16_input_side_nul_is_binary_in_bare_layout() {
        assert_conflict_sentinel(&conflict_preview_fixture(true, true));
    }

    /// 固定行尾的檔案會設 `-text`。Git 照文字合併，範圍就是標記所在的行。
    #[test]
    fn minus_text_conflict_keeps_its_marker_range() {
        let fixture = crate::fixture::RepoFixture::init(false);
        fixture.commit_file(
            ".gitattributes",
            b"marker.txt -text\n",
            "fixed line endings",
        );
        let base = fixture.commit_file("marker.txt", b"1\r\nbase\r\n3\r\n", "base file");
        assert!(git(
            fixture.dir.path(),
            &["switch", "--quiet", "-c", "source", base.as_ref()],
        )
        .status
        .success());
        let source = fixture.commit_file("marker.txt", b"1\r\nsource\r\n3\r\n", "source");
        assert!(git(fixture.dir.path(), &["switch", "--quiet", "main"])
            .status
            .success());
        let target = fixture.commit_file("marker.txt", b"1\r\ntarget\r\n3\r\n", "target");

        let (_, conflict) = fixture
            .cli
            .form_ship_candidate_preview_with_conflicts(&source, &target)
            .expect("preview a text conflict");
        assert_eq!(
            conflict.expect("Git reports a conflict").hunks,
            vec![ConflictHunk {
                file: "marker.txt".into(),
                start: 2,
                end: 6,
            }]
        );
    }

    #[test]
    fn commit_object_exists_rejects_ambiguous_short_object_id() {
        let fixture = crate::fixture::RepoFixture::init(false);
        let mut prefixes = std::collections::BTreeMap::new();
        let ambiguous = (0..10_000)
            .find_map(|index| {
                let content = format!("ambiguous object {index}");
                let output = fixture
                    .cli
                    .run_input(["hash-object", "-w", "--stdin"], content.as_bytes())
                    .expect("write real Git blob");
                let id = String::from_utf8(output.stdout)
                    .expect("Git object id is UTF-8")
                    .trim()
                    .to_owned();
                let prefix = id[..4].to_owned();
                prefixes.insert(prefix.clone(), id).map(|_| prefix)
            })
            .expect("find two real Git objects with the same four-character prefix");

        let error = fixture
            .cli
            .commit_object_exists(&CommitId::from(ambiguous))
            .expect_err("ambiguous object ids must remain retryable errors");
        assert!(format!("{error}").contains("ambiguous"), "{error}");
    }

    #[test]
    fn commit_object_exists_rejects_object_that_is_not_a_commit() {
        let fixture = crate::fixture::RepoFixture::init(false);
        let blob = fixture
            .cli
            .run_input(["hash-object", "-w", "--stdin"], b"blob object")
            .expect("write real Git blob");
        let blob_id = String::from_utf8(blob.stdout)
            .expect("Git object id is UTF-8")
            .trim()
            .to_owned();

        let error = fixture
            .cli
            .commit_object_exists(&CommitId::from(blob_id))
            .expect_err("a blob must not be treated as a missing commit");
        assert!(format!("{error}").contains("blob"), "{error}");
    }

    #[test]
    fn commit_object_exists_rejects_git_stderr_even_when_batch_check_says_missing() {
        let fixture = crate::fixture::RepoFixture::init(false);
        let blob = fixture
            .cli
            .run_input(["hash-object", "-w", "--stdin"], b"corruptible blob")
            .expect("write real Git blob");
        let blob_id = String::from_utf8(blob.stdout)
            .expect("Git object id is UTF-8")
            .trim()
            .to_owned();
        let object_path = fixture
            .dir
            .path()
            .join(".git/objects")
            .join(&blob_id[..2])
            .join(&blob_id[2..]);
        fs::remove_file(&object_path).expect("remove real loose object");
        fs::write(&object_path, b"corrupt object bytes").expect("corrupt real loose object");

        let error = fixture
            .cli
            .commit_object_exists(&CommitId::from(blob_id))
            .expect_err("Git stderr must not be converted to missing-object success");
        assert!(format!("{error}").contains("inflate"), "{error}");
    }

    #[test]
    fn conflict_preview_reconstructs_resolution_tree_after_gc_prune_now() {
        use thala_domain::ports::GitHistoryPort;

        let repo = tempfile::tempdir().expect("temporary Git repository");
        git(repo.path(), &["init", "--quiet", "--initial-branch=main"]);
        git(repo.path(), &["config", "user.name", "Thala test"]);
        git(
            repo.path(),
            &["config", "user.email", "thala-test@example.invalid"],
        );
        fs::write(repo.path().join("conflict.txt"), "base\n").expect("write base");
        git(repo.path(), &["add", "conflict.txt"]);
        git(repo.path(), &["commit", "--quiet", "-m", "base"]);
        git(repo.path(), &["checkout", "--quiet", "-b", "source"]);
        fs::write(repo.path().join("conflict.txt"), "source\n").expect("write source");
        git(repo.path(), &["commit", "--quiet", "-am", "source"]);
        let source = commit_id(repo.path());
        git(repo.path(), &["checkout", "--quiet", "main"]);
        fs::write(repo.path().join("conflict.txt"), "target\n").expect("write target");
        git(repo.path(), &["commit", "--quiet", "-am", "target"]);
        let target = commit_id(repo.path());
        let cli = GitCli::open(repo.path()).expect("open Git adapter");
        let (conflict_tree, conflict) = cli
            .form_ship_candidate_preview_with_conflicts(&source, &target)
            .expect("build conflict preview");
        assert!(conflict.is_some());

        fs::write(repo.path().join("conflict.txt"), "resolved\n").expect("write resolution");
        git(repo.path(), &["commit", "--quiet", "-am", "resolution"]);
        let resolved_tree = cli
            .tree_of(&commit_id(repo.path()))
            .expect("resolution tree");
        git(repo.path(), &["gc", "--prune=now", "--quiet"]);

        let (rebuilt_tree, rebuilt_conflict) = cli
            .form_ship_candidate_preview_with_conflicts(&source, &target)
            .expect("rebuild conflict preview after pruning");
        assert_eq!(rebuilt_tree, conflict_tree);
        assert_eq!(rebuilt_conflict, conflict);
        GitHistoryPort::resolution_diff_checked(&cli, &rebuilt_tree, &resolved_tree)
            .expect("reconstructed conflict tree supports resolution diff");
    }

    #[test]
    fn form_ship_conflict_hunks_exclude_non_conflicting_changes_between_conflicts() {
        let repo = tempfile::tempdir().expect("temporary Git repository");
        git(repo.path(), &["init", "--quiet", "--initial-branch=main"]);
        git(repo.path(), &["config", "user.name", "Thala test"]);
        git(
            repo.path(),
            &["config", "user.email", "thala-test@example.invalid"],
        );

        let base = (1..=100)
            .map(|line| format!("base-{line}\n"))
            .collect::<String>();
        let source = base
            .lines()
            .enumerate()
            .map(|(index, line)| match index + 1 {
                10 => "source-10\n".to_owned(),
                50 => "source-50\n".to_owned(),
                90 => "source-90\n".to_owned(),
                _ => format!("{line}\n"),
            })
            .collect::<String>();
        let target = base
            .lines()
            .enumerate()
            .map(|(index, line)| match index + 1 {
                10 => "target-10\n".to_owned(),
                90 => "target-90\n".to_owned(),
                _ => format!("{line}\n"),
            })
            .collect::<String>();

        fs::write(repo.path().join("conflict.txt"), base).expect("write common base");
        git(repo.path(), &["add", "conflict.txt"]);
        git(repo.path(), &["commit", "--quiet", "-m", "base"]);
        git(repo.path(), &["checkout", "--quiet", "-b", "source"]);
        fs::write(repo.path().join("conflict.txt"), source).expect("write source side");
        git(repo.path(), &["commit", "--quiet", "-am", "source"]);
        let source_commit = commit_id(repo.path());
        git(repo.path(), &["checkout", "--quiet", "main"]);
        fs::write(repo.path().join("conflict.txt"), target).expect("write target side");
        git(repo.path(), &["commit", "--quiet", "-am", "target"]);
        let target_commit = commit_id(repo.path());

        let git_cli = GitCli::open(repo.path()).expect("open fixture repository");
        let (result_tree, conflict) = git_cli
            .form_ship_candidate_preview_with_conflicts(&source_commit, &target_commit)
            .expect("preview conflict");
        let conflict = conflict.expect("the two overlapping edits must conflict");
        let source_tree = git_cli.tree_of(&source_commit).expect("source tree");
        assert_ne!(
            result_tree, source_tree,
            "use merge-tree's conflict-marker tree"
        );
        let conflict_blob = git(
            repo.path(),
            &[
                "cat-file",
                "blob",
                &format!("{}:conflict.txt", result_tree.as_ref()),
            ],
        );
        let conflict_text = String::from_utf8(conflict_blob.stdout).expect("conflict blob UTF-8");
        assert!(
            conflict_text.contains("<<<<<<<"),
            "result tree keeps conflict markers"
        );

        assert_eq!(conflict.hunks.len(), 2, "keep the two separate conflicts");
        assert!(conflict
            .hunks
            .iter()
            .all(|hunk| hunk.file == "conflict.txt"));
        assert!(
            conflict
                .hunks
                .iter()
                .all(|hunk| !(hunk.start <= 50 && 50 <= hunk.end)),
            "the source-only edit at line 50 must not be included: {:?}",
            conflict.hunks
        );
        assert!(conflict.hunks[0].end < conflict.hunks[1].start);
    }

    #[test]
    fn form_ship_candidate_conflict_creates_source_checkout_ref_after_intent() {
        use thala_domain::git_operation::{GitOperation, GitOperationFailure, GitOperationKind};
        use thala_domain::ids::{ClaimId, OperationId, Seq, ShipCandidateId};
        use thala_domain::ports::GitOperationPort;
        use thala_domain::ship_candidate::{MergeStrategy, TargetTip};

        let repo = tempfile::tempdir().expect("temporary Git repository");
        git(repo.path(), &["init", "--quiet", "--initial-branch=main"]);
        git(repo.path(), &["config", "user.name", "Thala test"]);
        git(
            repo.path(),
            &["config", "user.email", "thala-test@example.invalid"],
        );
        fs::write(repo.path().join("conflict.txt"), "base\n").expect("write common base");
        git(repo.path(), &["add", "conflict.txt"]);
        git(repo.path(), &["commit", "--quiet", "-m", "base"]);
        git(repo.path(), &["checkout", "--quiet", "-b", "source"]);
        fs::write(repo.path().join("conflict.txt"), "source\n").expect("write source side");
        git(repo.path(), &["commit", "--quiet", "-am", "source"]);
        let source = commit_id(repo.path());
        git(repo.path(), &["checkout", "--quiet", "main"]);
        fs::write(repo.path().join("conflict.txt"), "target\n").expect("write target side");
        git(repo.path(), &["commit", "--quiet", "-am", "target"]);
        let target = commit_id(repo.path());

        let mut cli = GitCli::open(repo.path()).expect("open fixture repository");
        let (result_tree, conflict) = cli
            .form_ship_candidate_preview_with_conflicts(&source, &target)
            .expect("preview source and target");
        assert!(conflict.is_some(), "fixture must contain a conflict");
        let ship_candidate = ShipCandidateId::from("conflict-ship");
        let operation = GitOperation {
            id: OperationId::from("form-conflict-ship"),
            claim: ClaimId::from("claim-conflict"),
            kind: GitOperationKind::FormShipCandidate,
            expected_source: Some(source.clone()),
            expected_target: Some(TargetTip {
                repo: thala_domain::ids::RepoId::from("repo-conflict"),
                branch: thala_domain::ids::BranchName::from("main"),
                commit: target,
            }),
            strategy: Some(MergeStrategy::MergeCommit),
            expected_result: Some(ExpectedResult::ResultTree(result_tree)),
            ship_candidate: Some(ship_candidate.clone()),
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(50),
            result: None,
        };

        let result = cli.execute(&operation).expect("execute conflict operation");
        assert!(matches!(
            result,
            GitOperationResult::Failed {
                failure: GitOperationFailure::Conflict,
                ..
            }
        ));
        let reference = format!("refs/thala/ship/claim-conflict/{ship_candidate}");
        assert_eq!(
            cli.ref_target(&reference).expect("read ship ref"),
            Some(source),
            "conflict checkout ref must target the source candidate commit"
        );
    }
}
