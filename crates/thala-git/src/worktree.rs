use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use thala_domain::digest::Digest;
use thala_domain::ids::{BranchName, CommitId, TreeId};
use thala_domain::job::TrackedFileBaseline;

use crate::cli::git_path;
use crate::cli::{GitCli, GitCliError};
use crate::identity::{encode_hex, output_text, sha256};

/// Digest raw file bytes using the shared artifact and baseline contract.
pub fn raw_bytes_digest(bytes: &[u8]) -> Digest {
    raw_digest(sha256(bytes))
}

/// 與 raw_bytes_digest 使用相同的封裝，讀取範圍由呼叫端決定。
pub fn raw_reader_digest(mut reader: impl Read) -> io::Result<Digest> {
    use sha2::{Digest as _, Sha256};
    let mut hash = Sha256::new();
    io::copy(&mut reader, &mut hash)?;
    Ok(raw_digest(hash.finalize().into()))
}

fn raw_digest(hash: [u8; 32]) -> Digest {
    Digest::of(&("raw", encode_hex(&hash)))
}

/// `git worktree list --porcelain -z` 的一筆。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWorktreeRecord {
    pub path: String,
    pub head: Option<CommitId>,
    pub branch: Option<String>,
    pub detached: bool,
    pub locked: bool,
    pub prunable: bool,
}

impl GitCli {
    pub fn worktree_add(
        &self,
        path: &Path,
        checkout: &CommitId,
        branch: Option<&BranchName>,
    ) -> Result<(), GitCliError> {
        let mut args = vec![OsString::from("worktree"), OsString::from("add")];
        if let Some(branch) = branch {
            args.extend([OsString::from("-b"), branch.as_ref().into()]);
        } else {
            args.push(OsString::from("--detach"));
        }
        args.extend([git_path(path).into(), checkout.as_ref().into()]);
        self.run(args).map(|_| ())
    }

    pub fn worktree_remove(&self, path: &Path) -> Result<(), GitCliError> {
        self.run([
            OsString::from("worktree"),
            OsString::from("remove"),
            OsString::from("--force"),
            git_path(path).into(),
        ])
        .map(|_| ())
    }

    pub fn worktree_prune(&self) -> Result<(), GitCliError> {
        self.run([
            OsString::from("worktree"),
            OsString::from("prune"),
            OsString::from("--expire=now"),
        ])
        .map(|_| ())
    }

    pub fn worktree_list(&self) -> Result<Vec<GitWorktreeRecord>, GitCliError> {
        let output = self.run([
            OsString::from("worktree"),
            OsString::from("list"),
            OsString::from("--porcelain"),
            OsString::from("-z"),
        ])?;
        parse_worktree_list(&output.stdout)
    }

    pub fn head_branch(&self, worktree: &Path) -> Result<Option<String>, GitCliError> {
        let output = self.run_in_worktree_allow_exit_one(
            worktree,
            [
                OsString::from("symbolic-ref"),
                OsString::from("-q"),
                OsString::from("HEAD"),
            ],
        )?;
        if output.status.success() {
            let value = output_text(output.stdout, "symbolic-ref HEAD")?;
            let reference = value.trim();
            if reference.is_empty() {
                return Err(GitCliError::Parse(
                    "symbolic-ref returned an empty ref name".into(),
                ));
            }
            let branch = reference.strip_prefix("refs/heads/").ok_or_else(|| {
                GitCliError::Parse(format!("HEAD does not name a local branch: {reference}"))
            })?;
            Ok(Some(branch.to_owned()))
        } else if output.status.code() == Some(1) {
            Ok(None)
        } else {
            Err(self.command_error(
                [
                    OsString::from("-C"),
                    worktree.as_os_str().to_os_string(),
                    OsString::from("symbolic-ref"),
                    OsString::from("-q"),
                    OsString::from("HEAD"),
                ],
                &output.stderr,
            ))
        }
    }

    pub fn head_tree(&self, worktree: &Path) -> Result<Option<TreeId>, GitCliError> {
        let output = self.run_in_worktree_allow_exit_one(
            worktree,
            [
                OsString::from("rev-parse"),
                OsString::from("--verify"),
                OsString::from("--quiet"),
                OsString::from("HEAD^{tree}"),
            ],
        )?;
        parse_resolved_id(output, "rev-parse HEAD tree").map(|value| value.map(TreeId::from))
    }

    pub fn head_commit(&self, worktree: &Path) -> Result<Option<CommitId>, GitCliError> {
        let output = self.run_in_worktree_allow_exit_one(
            worktree,
            [
                OsString::from("rev-parse"),
                OsString::from("--verify"),
                OsString::from("--quiet"),
                OsString::from("HEAD^{commit}"),
            ],
        )?;
        parse_resolved_id(output, "rev-parse HEAD commit").map(|value| value.map(CommitId::from))
    }

    /// Resolve `HEAD^{commit}` with caller-supplied object-directory environment and a deadline.
    /// Exit 1 is `Ok(None)`. A timeout is `Err`.
    pub fn head_commit_with_context(
        &self,
        worktree: &Path,
        extra_env: &[(&str, OsString)],
        timeout: std::time::Duration,
    ) -> Result<Option<CommitId>, GitCliError> {
        self.resolve_commit_with_context(Some(worktree), "HEAD^{commit}", extra_env, timeout)
    }

    /// Resolve one revision. `worktree` adds `-C` and `safe.directory` for that checkout.
    pub fn resolve_commit_with_context(
        &self,
        worktree: Option<&Path>,
        revision: &str,
        extra_env: &[(&str, OsString)],
        timeout: std::time::Duration,
    ) -> Result<Option<CommitId>, GitCliError> {
        let mut args = Vec::new();
        if let Some(worktree) = worktree {
            let worktree = worktree.canonicalize().map_err(|error| {
                GitCliError::Parse(format!(
                    "cannot resolve worktree {}: {error}",
                    worktree.display()
                ))
            })?;
            let worktree_path = git_path(&worktree);
            args.push(OsString::from("-c"));
            args.push(OsString::from(format!("safe.directory={worktree_path}")));
            args.push(OsString::from("-C"));
            args.push(OsString::from(worktree_path));
        }
        args.push(OsString::from("rev-parse"));
        args.push(OsString::from("--verify"));
        args.push(OsString::from("--quiet"));
        args.push(OsString::from(revision));
        let output = self.run_with_timeout_env(args, timeout, extra_env, false)?;
        parse_resolved_id(output, "rev-parse").map(|value| value.map(CommitId::from))
    }

    /// Return all untracked and ignored paths, sorted and de-duplicated.
    pub fn worktree_untracked_or_ignored(
        &self,
        worktree: &Path,
    ) -> Result<Vec<String>, GitCliError> {
        let mut paths = BTreeSet::new();
        for args in [
            vec![
                OsString::from("ls-files"),
                OsString::from("--others"),
                OsString::from("--exclude-standard"),
                OsString::from("-z"),
            ],
            vec![
                OsString::from("ls-files"),
                OsString::from("--others"),
                OsString::from("--ignored"),
                OsString::from("--exclude-standard"),
                OsString::from("-z"),
            ],
        ] {
            let output = self.run_in_worktree(worktree, args)?;
            for path in output
                .stdout
                .split(|byte| *byte == 0)
                .filter(|path| !path.is_empty())
            {
                let path = std::str::from_utf8(path).map_err(|error| {
                    GitCliError::Parse(format!("untracked path is not UTF-8: {error}"))
                })?;
                paths.insert(path.to_owned());
            }
        }
        Ok(paths.into_iter().collect())
    }

    /// Capture tracked worktree bytes and Git-style file modes without filters.
    pub fn tracked_file_baseline(
        &self,
        worktree: &Path,
    ) -> Result<Vec<TrackedFileBaseline>, GitCliError> {
        let output = self.run_in_worktree(
            worktree,
            [
                OsString::from("ls-files"),
                OsString::from("-s"),
                OsString::from("-z"),
            ],
        )?;
        let root = worktree.canonicalize().map_err(|error| {
            GitCliError::Parse(format!(
                "cannot resolve worktree {}: {error}",
                worktree.display()
            ))
        })?;
        let mut baseline = Vec::new();
        for record in output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
        {
            let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
                return Err(GitCliError::Parse(
                    "ls-files --stage record has no path separator".into(),
                ));
            };
            let metadata = std::str::from_utf8(&record[..tab]).map_err(|error| {
                GitCliError::Parse(format!("ls-files metadata is not UTF-8: {error}"))
            })?;
            let mut fields = metadata.split_ascii_whitespace();
            let mode = fields
                .next()
                .and_then(|mode| u32::from_str_radix(mode, 8).ok())
                .ok_or_else(|| GitCliError::Parse("ls-files returned an invalid mode".into()))?;
            let _object = fields
                .next()
                .ok_or_else(|| GitCliError::Parse("ls-files returned no object id".into()))?;
            let stage = fields
                .next()
                .and_then(|stage| stage.parse::<u8>().ok())
                .ok_or_else(|| GitCliError::Parse("ls-files returned an invalid stage".into()))?;
            if stage != 0 {
                return Err(GitCliError::Parse(format!(
                    "cannot baseline unmerged tracked path at stage {stage}"
                )));
            }
            if mode == 0o160000 {
                return Err(GitCliError::Parse(
                    "tracked gitlink is unsupported for worktree baselines".into(),
                ));
            }
            let path = std::str::from_utf8(&record[tab + 1..]).map_err(|error| {
                GitCliError::Parse(format!("tracked path is not UTF-8: {error}"))
            })?;
            let full_path = root.join(PathBuf::from(path));
            let metadata = fs::symlink_metadata(&full_path).map_err(|error| {
                GitCliError::Parse(format!("cannot inspect tracked path {path:?}: {error}"))
            })?;
            let (digest, actual_mode) = tracked_path_digest_and_mode(&full_path, &metadata, mode)?;
            baseline.push(TrackedFileBaseline {
                path: path.to_owned(),
                mode: actual_mode,
                digest,
            });
        }
        baseline.sort_by(|left, right| left.path.cmp(&right.path));
        Ok(baseline)
    }

    fn run_in_worktree<I, S>(
        &self,
        worktree: &Path,
        args: I,
    ) -> Result<std::process::Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        self.run_in_worktree_with_exit_one(worktree, args, false)
    }

    fn run_in_worktree_allow_exit_one<I, S>(
        &self,
        worktree: &Path,
        args: I,
    ) -> Result<std::process::Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        self.run_in_worktree_with_exit_one(worktree, args, true)
    }

    fn run_in_worktree_with_exit_one<I, S>(
        &self,
        worktree: &Path,
        args: I,
        allow_exit_one: bool,
    ) -> Result<std::process::Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let worktree = worktree.canonicalize().map_err(|error| {
            GitCliError::Parse(format!(
                "cannot resolve worktree {}: {error}",
                worktree.display()
            ))
        })?;
        let worktree_path = git_path(&worktree);
        let safe_directory = format!("safe.directory={worktree_path}");
        let mut command_args = vec![
            OsString::from("-c"),
            safe_directory.into(),
            OsString::from("-C"),
            worktree_path.into(),
        ];
        command_args.extend(args.into_iter().map(|arg| arg.as_ref().to_os_string()));
        let output = self.run_raw(command_args.iter())?;
        if output.status.success() || (allow_exit_one && output.status.code() == Some(1)) {
            Ok(output)
        } else {
            Err(self.command_error(command_args.iter(), &output.stderr))
        }
    }
}

fn parse_worktree_list(output: &[u8]) -> Result<Vec<GitWorktreeRecord>, GitCliError> {
    let mut records = Vec::new();
    let mut current: Option<GitWorktreeRecord> = None;
    for field in output
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
    {
        let field = std::str::from_utf8(field).map_err(|error| {
            GitCliError::Parse(format!("worktree list field is not UTF-8: {error}"))
        })?;
        if let Some(path) = field.strip_prefix("worktree ") {
            if let Some(record) = current.take() {
                records.push(record);
            }
            if path.is_empty() {
                return Err(GitCliError::Parse(
                    "worktree list returned an empty path".into(),
                ));
            }
            current = Some(GitWorktreeRecord {
                path: path.to_owned(),
                head: None,
                branch: None,
                detached: false,
                locked: false,
                prunable: false,
            });
            continue;
        }
        let record = current.as_mut().ok_or_else(|| {
            GitCliError::Parse("worktree list field preceded its worktree path".into())
        })?;
        if let Some(head) = field.strip_prefix("HEAD ") {
            if head.is_empty() {
                return Err(GitCliError::Parse(
                    "worktree list returned an empty HEAD".into(),
                ));
            }
            record.head = Some(CommitId::from(head));
        } else if let Some(branch) = field.strip_prefix("branch ") {
            record.branch = Some(branch.to_owned());
        } else if field == "detached" {
            record.detached = true;
        } else if field == "locked" || field.starts_with("locked ") {
            record.locked = true;
        } else if field == "prunable" || field.starts_with("prunable ") {
            record.prunable = true;
        } else if field == "bare" {
            // The M3 record shape has no bare flag; preserving it as a normal record is sufficient.
        } else {
            return Err(GitCliError::Parse(format!(
                "unknown worktree list field: {field}"
            )));
        }
    }
    if let Some(record) = current {
        records.push(record);
    }
    Ok(records)
}

fn parse_resolved_id(
    output: std::process::Output,
    label: &str,
) -> Result<Option<String>, GitCliError> {
    if output.status.success() {
        let value = output_text(output.stdout, label)?;
        let value = value.trim();
        if value.is_empty() {
            return Err(GitCliError::Parse(format!(
                "{label} returned an empty object id"
            )));
        }
        Ok(Some(value.to_owned()))
    } else if output.status.code() == Some(1) {
        Ok(None)
    } else {
        Err(GitCliError::Command {
            command: label.to_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }
}

fn tracked_path_digest_and_mode(
    path: &Path,
    metadata: &fs::Metadata,
    index_mode: u32,
) -> Result<(Digest, u32), GitCliError> {
    if metadata.file_type().is_symlink() {
        let target = fs::read_link(path).map_err(|error| {
            GitCliError::Parse(format!(
                "cannot read tracked symlink {}: {error}",
                path.display()
            ))
        })?;
        #[cfg(unix)]
        let bytes = {
            use std::os::unix::ffi::OsStrExt;
            target.as_os_str().as_bytes().to_vec()
        };
        #[cfg(not(unix))]
        let bytes = target.to_string_lossy().as_bytes().to_vec();
        return Ok((raw_bytes_digest(&bytes), 0o120000));
    }
    if index_mode == 0o160000 {
        return Err(GitCliError::Parse(format!(
            "tracked gitlink has no regular worktree bytes: {}",
            path.display()
        )));
    }
    if !metadata.is_file() {
        return Err(GitCliError::Parse(format!(
            "tracked path is not a file: {}",
            path.display()
        )));
    }
    let mode = worktree_file_mode(metadata, index_mode);
    let digest = fs::File::open(path)
        .and_then(raw_reader_digest)
        .map_err(|error| {
            GitCliError::Parse(format!(
                "cannot read tracked path {}: {error}",
                path.display()
            ))
        })?;
    Ok((digest, mode))
}

#[cfg(unix)]
fn worktree_file_mode(metadata: &fs::Metadata, _index_mode: u32) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    if metadata.permissions().mode() & 0o111 != 0 {
        0o100755
    } else {
        0o100644
    }
}

#[cfg(windows)]
fn worktree_file_mode(_metadata: &fs::Metadata, index_mode: u32) -> u32 {
    index_mode
}

#[cfg(test)]
mod tests {
    use thala_domain::digest::Digest;

    #[test]
    fn raw_bytes_digest_matches_the_shared_raw_sha256_formula() {
        let bytes = b"tracked worktree bytes\r\n";
        let expected = Digest::of(&("raw", super::encode_hex(&super::sha256(bytes))));
        assert_eq!(super::raw_bytes_digest(bytes), expected);
    }
}

#[cfg(not(any(unix, windows)))]
fn worktree_file_mode(_metadata: &fs::Metadata, index_mode: u32) -> u32 {
    index_mode
}
