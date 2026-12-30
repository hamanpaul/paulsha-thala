use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

use thala_domain::candidate::CandidateIdentity;
use thala_domain::git_operation::ExpectedResult;
use thala_domain::ids::{BranchName, CommitId, RepoId, TreeId};
use thala_domain::ports::{GitHistoryPort, MergePreview, Relation};
use thala_domain::ship_candidate::{
    ConflictHunk, DiffRegion, MergeStrategy, ResolutionDiff, TargetTip,
};

use crate::cli::{GitCli, GitCliError};
use crate::identity::output_text;

impl GitCli {
    pub fn is_shallow(&self) -> bool {
        self.shallow_status() == Some(true)
    }

    fn shallow_status(&self) -> Option<bool> {
        let output = self
            .run_raw([
                OsString::from("rev-parse"),
                OsString::from("--is-shallow-repository"),
            ])
            .ok()?;
        if !output.status.success() {
            return None;
        }
        match output_text(output.stdout, "rev-parse shallow status")
            .ok()?
            .trim()
        {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    fn is_shallow_boundary(&self, commit: &CommitId) -> Option<bool> {
        if !self.shallow_status()? {
            return Some(false);
        }
        let output = self
            .run([
                OsString::from("rev-parse"),
                OsString::from("--git-path"),
                OsString::from("shallow"),
            ])
            .ok()?;
        let path = output_text(output.stdout, "rev-parse shallow path").ok()?;
        let path = path.trim();
        let path = PathBuf::from(path);
        let path = if path.is_absolute() {
            path
        } else {
            self.repo_dir.join(path)
        };
        let contents = fs::read_to_string(path).ok()?;
        Some(contents.lines().any(|line| line.trim() == commit.as_ref()))
    }

    fn conflict_hunks(
        &self,
        base: &CommitId,
        target: &CommitId,
        source: &CommitId,
        result_tree: &TreeId,
        conflict_paths: &[String],
    ) -> Vec<ConflictHunk> {
        let fallback = || {
            conflict_paths
                .iter()
                .map(|file| ConflictHunk {
                    file: file.clone(),
                    start: 0,
                    end: 0,
                })
                .collect::<Vec<_>>()
        };
        let Ok(directory) = tempfile::tempdir() else {
            return fallback();
        };
        let merge_index = directory.path().join("merge.index");
        let result_index = directory.path().join("result.index");
        let work_tree = directory.path().join("work-tree");
        if fs::create_dir(&work_tree).is_err() {
            return fallback();
        }
        let merge_env = [("GIT_INDEX_FILE", merge_index.into_os_string())];
        let result_env = [
            ("GIT_INDEX_FILE", result_index.into_os_string()),
            ("GIT_WORK_TREE", work_tree.as_os_str().to_os_string()),
        ];
        let read_merge = self.run_raw_with_env(
            [
                OsString::from("read-tree"),
                OsString::from("-m"),
                base.as_ref().into(),
                target.as_ref().into(),
                source.as_ref().into(),
            ],
            &merge_env,
        );
        if !read_merge.is_ok_and(|output| output.status.success()) {
            return fallback();
        }
        let read_result = self.run_raw_with_env(
            [OsString::from("read-tree"), result_tree.as_ref().into()],
            &result_env,
        );
        if !read_result.is_ok_and(|output| output.status.success()) {
            return fallback();
        }
        let checkout = self.run_raw_with_env(
            [
                OsString::from("checkout-index"),
                OsString::from("-a"),
                OsString::from("--force"),
            ],
            &result_env,
        );
        if !checkout.is_ok_and(|output| output.status.success()) {
            return fallback();
        }
        let diff_env = [
            ("GIT_INDEX_FILE", merge_env[0].1.clone()),
            ("GIT_WORK_TREE", work_tree.into_os_string()),
        ];
        let Ok(diff) = self.run_raw_with_env(
            [
                OsString::from("-c"),
                OsString::from("core.quotePath=false"),
                OsString::from("diff"),
                OsString::from("--cc"),
                OsString::from("--no-color"),
                OsString::from("--unified=0"),
            ],
            &diff_env,
        ) else {
            return fallback();
        };
        if !diff.status.success() {
            return fallback();
        }
        let parsed = parse_conflict_hunks(&diff.stdout);
        if parsed.is_empty() {
            return fallback();
        }
        let mut output = parsed;
        for file in conflict_paths {
            if !output.iter().any(|hunk| &hunk.file == file) {
                output.push(ConflictHunk {
                    file: file.clone(),
                    start: 0,
                    end: 0,
                });
            }
        }
        output
    }

    /// --quiet 讓不存在的 revision 以 1 且無診斷結束，其他失敗不能解讀為不存在。
    fn verified_revision(&self, revision: String) -> Result<Option<CommitId>, GitCliError> {
        let args = [
            OsString::from("rev-parse"),
            OsString::from("--verify"),
            OsString::from("--quiet"),
            OsString::from("--end-of-options"),
            revision.into(),
        ];
        let output = self.run_raw(&args)?;
        match output.status.code() {
            Some(0) => {
                let oid = output_text(output.stdout, "rev-parse --verify")?;
                if oid.trim().is_empty() {
                    return Err(GitCliError::Parse("rev-parse returned no object".into()));
                }
                Ok(Some(CommitId::from(oid.trim())))
            }
            Some(1) if output.stderr.is_empty() => Ok(None),
            _ => Err(self.status_error(args, &output)),
        }
    }

    pub fn branch_tip(&self, branch: &BranchName) -> Result<CommitId, GitCliError> {
        Ok(self
            .verified_revision(format!("refs/heads/{}", branch.as_ref()))?
            .unwrap_or_else(|| CommitId::from("")))
    }

    pub fn branch_contains(
        &self,
        branch: &BranchName,
        commit: &CommitId,
    ) -> Result<bool, GitCliError> {
        let args = [
            OsString::from("merge-base"),
            OsString::from("--is-ancestor"),
            commit.as_ref().into(),
            format!("refs/heads/{}", branch.as_ref()).into(),
        ];
        let output = self.run_raw(&args)?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(self.status_error(args, &output)),
        }
    }
}

impl GitHistoryPort for GitCli {
    fn tip(&self, _repo: &RepoId, branch: &BranchName) -> CommitId {
        self.branch_tip(branch)
            .unwrap_or_else(|_| CommitId::from(""))
    }

    fn contains(&self, _repo: &RepoId, branch: &BranchName, commit: &CommitId) -> bool {
        self.branch_contains(branch, commit).unwrap_or(false)
    }

    fn tree_of(&self, commit: &CommitId) -> Option<TreeId> {
        self.tree_id_of(commit).ok()
    }

    fn parents(&self, commit: &CommitId) -> Option<Vec<CommitId>> {
        if self.is_shallow_boundary(commit)? {
            return None;
        }
        let output = self
            .run([
                OsString::from("rev-list"),
                OsString::from("--parents"),
                OsString::from("-n1"),
                OsString::from("--end-of-options"),
                commit.as_ref().into(),
            ])
            .ok()?;
        let line = output_text(output.stdout, "rev-list --parents").ok()?;
        let mut tokens = line.split_whitespace();
        let actual_commit = tokens.next()?;
        if actual_commit.is_empty() {
            return None;
        }
        Some(tokens.map(CommitId::from).collect())
    }

    fn relation_to_tip(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> Relation {
        if self.tip(repo, branch) == *commit {
            Relation::IsTip
        } else if self.contains(repo, branch, commit) {
            Relation::Ancestor
        } else {
            Relation::NotInHistory
        }
    }

    fn merge_preview(
        &self,
        target: &TargetTip,
        source: &CommitId,
        _strategy: MergeStrategy,
    ) -> MergePreview {
        let output = self.run_raw([
            OsString::from("-c"),
            OsString::from("core.quotePath=false"),
            OsString::from("merge-tree"),
            OsString::from("--write-tree"),
            OsString::from("--name-only"),
            OsString::from("--messages"),
            target.commit.as_ref().into(),
            source.as_ref().into(),
        ]);
        let Ok(output) = output else {
            return MergePreview {
                result_tree: TreeId::from(""),
                conflicts: Vec::new(),
            };
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let mut lines = text.lines();
        let result_tree = lines.next().unwrap_or_default().trim().to_owned();
        if result_tree.is_empty() {
            return MergePreview {
                result_tree: TreeId::from(""),
                conflicts: Vec::new(),
            };
        }
        let mut conflict_paths = Vec::new();
        let mut in_conflicted_path_list = true;
        for line in lines {
            if line.is_empty() {
                in_conflicted_path_list = false;
                continue;
            }
            if in_conflicted_path_list {
                conflict_paths.push(line.to_owned());
            }
        }
        let conflicts = if output.status.success() {
            Vec::new()
        } else if output.status.code() == Some(1) {
            let base = self
                .run([
                    OsString::from("merge-base"),
                    target.commit.as_ref().into(),
                    source.as_ref().into(),
                ])
                .ok()
                .and_then(|output| output_text(output.stdout, "merge-base").ok())
                .map(|base| CommitId::from(base.trim()));
            base.map(|base| {
                self.conflict_hunks(
                    &base,
                    &target.commit,
                    source,
                    &TreeId::from(result_tree.clone()),
                    &conflict_paths,
                )
            })
            .unwrap_or_else(|| {
                conflict_paths
                    .iter()
                    .map(|file| ConflictHunk {
                        file: file.clone(),
                        start: 0,
                        end: 0,
                    })
                    .collect()
            })
        } else {
            Vec::new()
        };
        MergePreview {
            result_tree: TreeId::from(result_tree),
            conflicts,
        }
    }

    fn find_by_expected_result(
        &self,
        _repo: &RepoId,
        branch: &BranchName,
        expected_target: &CommitId,
        expected_source: Option<&CommitId>,
        strategy: MergeStrategy,
        expected: &ExpectedResult,
    ) -> Option<CommitId> {
        let reference = format!("refs/heads/{}", branch.as_ref());
        let output = self
            .run([
                OsString::from("rev-list"),
                OsString::from("--end-of-options"),
                reference.into(),
            ])
            .ok()?;
        let commits = output_text(output.stdout, "rev-list target history").ok()?;
        for line in commits.lines() {
            let candidate = CommitId::from(line.trim());
            let Some(parents) = self.parents(&candidate) else {
                continue;
            };
            let target_is_parent = parents.contains(expected_target);
            let source_is_parent = expected_source.is_some_and(|source| parents.contains(source));
            let topology_matches = match strategy {
                MergeStrategy::MergeCommit => target_is_parent && source_is_parent,
                MergeStrategy::Squash => parents.as_slice() == [expected_target.clone()],
                MergeStrategy::Rebase => target_is_parent,
            };
            if !topology_matches {
                continue;
            }
            let matches_result = match expected {
                ExpectedResult::MergeCommit(expected_commit) => &candidate == expected_commit,
                ExpectedResult::ResultTree(expected_tree) => {
                    self.tree_of(&candidate).as_ref() == Some(expected_tree)
                }
            };
            if matches_result {
                return Some(candidate);
            }
        }
        None
    }

    fn commit_of_candidate(&self, candidate: &CandidateIdentity) -> Option<CommitId> {
        // M1 semantics (same as 56ec893): a commit whose lookup fails is skipped; a failed
        // `rev-list` or no match is `None`.
        self.commit_of_candidate_checked(candidate).ok().flatten()
    }

    /// R102-F20: `Ok(None)` only after the whole history was scanned without a match and without
    /// a failed per-commit query. A failed git subprocess is an `Err`, never a silent "not found".
    /// A per-commit failure does not stop the scan: a fully verified match later in the history
    /// is still returned (`Ok(Some)`); if nothing matches, the first failure and the number of
    /// failed commits are reported as `Err`.
    fn commit_of_candidate_checked(
        &self,
        candidate: &CandidateIdentity,
    ) -> Result<Option<CommitId>, String> {
        let CandidateIdentity::Git {
            tree,
            base,
            work_diff,
        } = candidate
        else {
            return Ok(None);
        };
        // 錯誤訊息保留「rev-list --all」：這是同一個歷史掃描（只略過 tip 物件不存在的 ref），失敗的實際命令與
        // 退出碼接在後面。
        let commits = self
            .commits_reachable_from_existing_refs()
            .map_err(|error| format!("rev-list --all（略過缺物件的 ref）：{error}"))?;
        let mut first_error: Option<String> = None;
        let mut failed = 0usize;
        for line in commits.lines() {
            let commit = CommitId::from(line.trim());
            let commit_tree = match self.tree_id_of(&commit) {
                Ok(commit_tree) => commit_tree,
                Err(error) => {
                    failed += 1;
                    first_error.get_or_insert_with(|| error.to_string());
                    continue;
                }
            };
            if &commit_tree != tree {
                continue;
            }
            match self.work_diff_id_of(base, &commit) {
                Ok(found) if &found == work_diff => return Ok(Some(commit)),
                Ok(_) => {}
                Err(error) => {
                    failed += 1;
                    first_error.get_or_insert_with(|| error.to_string());
                }
            }
        }
        match first_error {
            Some(error) => Err(format!(
                "{error} (per-commit query failed for {failed} commit(s); no verified match)"
            )),
            None => Ok(None),
        }
    }

    fn resolution_diff(&self, auto_merge: &TreeId, resolved: &TreeId) -> ResolutionDiff {
        self.resolution_diff_checked(auto_merge, resolved)
            .unwrap_or_else(|_| ResolutionDiff {
                // Git paths cannot be empty; this preserves fail-closed behavior for legacy callers.
                regions: vec![DiffRegion {
                    file: String::new(),
                    start: 0,
                    end: 0,
                }],
            })
    }

    fn resolution_diff_checked(
        &self,
        auto_merge: &TreeId,
        resolved: &TreeId,
    ) -> Result<ResolutionDiff, String> {
        let mut args = resolution_diff_config();
        args.extend([
            OsString::from("diff"),
            OsString::from("--no-ext-diff"),
            OsString::from("--no-textconv"),
            OsString::from("--no-color"),
            OsString::from("--no-renames"),
            OsString::from("--unified=0"),
            auto_merge.as_ref().into(),
            resolved.as_ref().into(),
        ]);
        let output = self.run(args).map_err(|error| error.to_string())?;
        Ok(ResolutionDiff {
            regions: parse_resolution_regions(&output.stdout)?,
        })
    }

    fn changed_paths(
        &self,
        base: &CommitId,
        commit: &CommitId,
    ) -> Option<std::collections::BTreeSet<String>> {
        self.touched_paths(commit, base).ok()
    }

    fn reachable(&self, commit: &CommitId) -> Option<bool> {
        let commit_expression = format!("{}^{{commit}}", commit.as_ref());
        let object = self
            .run_raw([
                OsString::from("cat-file"),
                OsString::from("-e"),
                commit_expression.into(),
            ])
            .ok()?;
        if !object.status.success() {
            return Some(false);
        }
        let argument = format!("--contains={}", commit.as_ref());
        let output = self
            .run_raw([
                OsString::from("for-each-ref"),
                argument.into(),
                OsString::from("--format=%(refname)"),
            ])
            .ok()?;
        if !output.status.success() {
            return None;
        }
        Some(!output.stdout.is_empty())
    }
}

fn resolution_diff_config() -> Vec<OsString> {
    [
        "core.quotePath=false",
        "diff.algorithm=myers",
        "diff.indentHeuristic=true",
        "diff.interHunkContext=0",
        "diff.noprefix=false",
        "diff.mnemonicPrefix=false",
        "diff.relative=false",
    ]
    .into_iter()
    .flat_map(|setting| [OsString::from("-c"), OsString::from(setting)])
    .collect()
}

fn parse_conflict_hunks(output: &[u8]) -> Vec<ConflictHunk> {
    let text = String::from_utf8_lossy(output);
    let mut file = None;
    let mut hunks = Vec::new();
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("diff --cc ") {
            file = Some(path.to_owned());
        } else if line.starts_with("@@@") {
            if let (Some(file), Some((start, count))) = (file.as_ref(), added_range(line)) {
                hunks.push(ConflictHunk {
                    file: file.clone(),
                    start,
                    end: start.saturating_add(count.saturating_sub(1)),
                });
            }
        }
    }
    hunks
}

fn parse_resolution_regions(output: &[u8]) -> Result<Vec<DiffRegion>, String> {
    let text = std::str::from_utf8(output)
        .map_err(|error| format!("resolution diff is not UTF-8: {error}"))?;
    let mut current_file: Option<ResolutionFileBlock> = None;
    let mut regions = Vec::new();
    for line in text.lines() {
        if let Some(header) = line.strip_prefix("diff --git ") {
            if let Some(block) = current_file.take() {
                validate_resolution_file_block(&block)?;
            }
            let (_, path) = header
                .rsplit_once(" b/")
                .ok_or_else(|| format!("resolution diff has an invalid file header: {header}"))?;
            current_file = Some(ResolutionFileBlock {
                path: path.to_owned(),
                has_text_hunk: false,
            });
        } else if let Some(block) = current_file.as_mut() {
            if let Some(marker) = resolution_scope_marker(line) {
                return Err(format!(
                    "resolution diff file block {} contains {marker}",
                    block.path
                ));
            }
            if line.starts_with("@@ ") {
                let (start, count) = removed_range(line)
                    .ok_or_else(|| format!("resolution diff has an invalid hunk: {line}"))?;
                block.has_text_hunk = true;
                // The left side is the conflict-marker tree. A zero-length left range marks
                // an insertion after `start`, represented by the following line.
                let start = if count == 0 {
                    start.saturating_add(1)
                } else {
                    start
                };
                let count = count.max(1);
                regions.push(DiffRegion {
                    file: block.path.clone(),
                    start,
                    end: start.saturating_add(count.saturating_sub(1)),
                });
            }
        }
    }
    if let Some(block) = current_file {
        validate_resolution_file_block(&block)?;
    }
    Ok(regions)
}

struct ResolutionFileBlock {
    path: String,
    has_text_hunk: bool,
}

fn validate_resolution_file_block(block: &ResolutionFileBlock) -> Result<(), String> {
    if block.has_text_hunk {
        Ok(())
    } else {
        Err(format!(
            "resolution diff file block {} has no text hunk",
            block.path
        ))
    }
}

fn resolution_scope_marker(line: &str) -> Option<&'static str> {
    [
        "Binary files",
        "GIT binary patch",
        "old mode",
        "new mode",
        "new file mode",
        "deleted file mode",
        "rename from",
        "copy from",
        "similarity index",
    ]
    .into_iter()
    .find(|marker| line.starts_with(marker))
}

fn added_range(header: &str) -> Option<(u32, u32)> {
    range_for_side(header, '+')
}

fn removed_range(header: &str) -> Option<(u32, u32)> {
    range_for_side(header, '-')
}

fn range_for_side(header: &str, side: char) -> Option<(u32, u32)> {
    let closing = if header.starts_with("@@@") {
        "@@@"
    } else {
        "@@"
    };
    let body = header.strip_prefix(closing)?.trim_start();
    let body = body.split_once(closing)?.0.trim_end();
    body.split_whitespace()
        .find(|range| range.starts_with(side))
        .and_then(|range| parse_range(range.trim_start_matches(side)))
}

fn parse_range(range: &str) -> Option<(u32, u32)> {
    let (start, count) = range
        .split_once(',')
        .map_or((range, "1"), |(start, count)| (start, count));
    Some((start.parse().ok()?, count.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::{added_range, parse_range};
    use crate::cli::GitCli;
    use std::fs;
    use std::path::Path;
    use std::process::{Command, Output};
    use thala_domain::ids::TreeId;
    use thala_domain::ports::GitHistoryPort;
    use thala_domain::ship_candidate::{resolution_within_hunks, ResolutionSurface};

    fn git(repo: &Path, args: &[&str]) -> Output {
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

    fn output_text(output: Output) -> String {
        String::from_utf8(output.stdout)
            .expect("Git fixture output is UTF-8")
            .trim()
            .to_owned()
    }

    fn resolution_fixture(
        outside_change: bool,
        remove_conflict_range: bool,
    ) -> (
        tempfile::TempDir,
        GitCli,
        TreeId,
        TreeId,
        Vec<thala_domain::ship_candidate::ConflictHunk>,
    ) {
        let repo = tempfile::tempdir().expect("temporary Git repository");
        git(repo.path(), &["init", "--quiet", "--initial-branch=main"]);
        git(repo.path(), &["config", "user.name", "Thala test"]);
        git(
            repo.path(),
            &["config", "user.email", "thala-test@example.invalid"],
        );
        let before = (1..=9)
            .map(|line| format!("line-{line}\n"))
            .collect::<String>();
        let after = (11..=30)
            .map(|line| format!("line-{line}\n"))
            .collect::<String>();
        let conflict_text = format!(
            "{before}<<<<<<< target\ntarget-line-10\n=======\nsource-line-10\n>>>>>>> source\n{after}"
        );
        fs::write(repo.path().join("conflict.txt"), conflict_text)
            .expect("write conflict-tree content");
        git(repo.path(), &["add", "conflict.txt"]);
        git(repo.path(), &["commit", "--quiet", "-m", "conflict tree"]);
        let conflict_tree =
            TreeId::from(output_text(git(repo.path(), &["rev-parse", "HEAD^{tree}"])));

        let mut resolution = if remove_conflict_range {
            format!("{before}{after}")
        } else {
            format!("{before}source-line-10\n{after}")
        };
        if outside_change {
            resolution = resolution.replace("line-14\n", "outside-change-original-line-14\n");
        }
        fs::write(repo.path().join("conflict.txt"), resolution).expect("write resolved content");
        git(repo.path(), &["add", "conflict.txt"]);
        git(repo.path(), &["commit", "--quiet", "-m", "resolution"]);
        let resolved_tree =
            TreeId::from(output_text(git(repo.path(), &["rev-parse", "HEAD^{tree}"])));
        let git_cli = GitCli::open(repo.path()).expect("open GitCli");
        let hunk = thala_domain::ship_candidate::ConflictHunk {
            file: "conflict.txt".to_owned(),
            start: 10,
            end: 14,
        };
        (repo, git_cli, conflict_tree, resolved_tree, vec![hunk])
    }

    #[test]
    fn diff_hunk_range_parsers_handle_omitted_count_and_combined_headers() {
        assert_eq!(parse_range("4"), Some((4, 1)));
        assert_eq!(parse_range("4,0"), Some((4, 0)));
        assert_eq!(added_range("@@ -3,1 +4 @@"), Some((4, 1)));
        assert_eq!(added_range("@@@ -2,1 -2,1 +2,5 @@@"), Some((2, 5)));
    }

    #[test]
    fn resolution_diff_checked_rejects_outside_change_in_conflict_tree_coordinates() {
        let (_repo, git, conflict_tree, resolved_tree, hunks) = resolution_fixture(true, false);
        let resolution =
            GitHistoryPort::resolution_diff_checked(&git, &conflict_tree, &resolved_tree)
                .expect("compute resolution diff from the recorded conflict tree");
        assert!(
            matches!(resolution_within_hunks(&resolution, &hunks),
                ResolutionSurface::OutsideHunks { first_violation }
                    if first_violation.start == 18 && first_violation.end == 18),
            "a second edit at original line 14 is outside the marker block: {resolution:?}, {hunks:?}"
        );
    }

    #[test]
    fn resolution_diff_checked_accepts_empty_new_range_inside_conflict_hunk() {
        let (_repo, git, conflict_tree, resolved_tree, hunks) = resolution_fixture(false, true);
        let resolution =
            GitHistoryPort::resolution_diff_checked(&git, &conflict_tree, &resolved_tree)
                .expect("compute deletion-only resolution diff");
        assert!(
            matches!(
                resolution_within_hunks(&resolution, &hunks),
                ResolutionSurface::WithinHunks
            ),
            "deleting content at the conflict hunk has a zero-length new range but remains in scope: {resolution:?}, {hunks:?}"
        );
    }
}
