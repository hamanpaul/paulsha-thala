use std::ffi::OsString;

use thala_domain::ids::{BranchName, CommitId};

use crate::cli::{GitCli, GitCliError};

impl GitCli {
    /// List ref names matching a Git ref prefix together with their object ids.
    pub fn for_each_ref(&self, prefix: &str) -> Result<Vec<(String, CommitId)>, GitCliError> {
        let mut args = vec![
            OsString::from("for-each-ref"),
            OsString::from("--format=%(refname)%00%(objectname)"),
        ];
        if !prefix.is_empty() {
            args.push(prefix.into());
        }
        let output = self.run(args)?;
        let mut refs = Vec::new();
        for line in output.stdout.split(|byte| *byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let Some((name, object)) = split_once_byte(line, 0) else {
                return Err(GitCliError::Parse(
                    "for-each-ref output has no object id separator".into(),
                ));
            };
            let name = std::str::from_utf8(name)
                .map_err(|error| GitCliError::Parse(format!("ref name is not UTF-8: {error}")))?;
            let object = std::str::from_utf8(object).map_err(|error| {
                GitCliError::Parse(format!("ref object id is not UTF-8: {error}"))
            })?;
            if name.is_empty() || object.is_empty() {
                return Err(GitCliError::Parse(
                    "for-each-ref output contains an empty name or object id".into(),
                ));
            }
            refs.push((name.to_owned(), CommitId::from(object)));
        }
        Ok(refs)
    }

    /// List local branch names below a short branch prefix.
    pub fn local_branches(&self, prefix: &str) -> Result<Vec<BranchName>, GitCliError> {
        let full_prefix = if prefix.is_empty() {
            "refs/heads".to_owned()
        } else {
            format!("refs/heads/{prefix}")
        };
        self.for_each_ref(&full_prefix)?
            .into_iter()
            .map(|(name, _)| {
                name.strip_prefix("refs/heads/")
                    .map(BranchName::from)
                    .ok_or_else(|| {
                        GitCliError::Parse(format!(
                            "local branch ref is outside refs/heads/: {name}"
                        ))
                    })
            })
            .collect()
    }

    /// Resolve a full ref name to the commit it points at. Read-only: no ref and no working tree is
    /// changed. `Ok(None)` means the ref does not exist (m3-wp12b-r6-rulings (a)).
    pub fn resolve_ref(&self, reference: &str) -> Result<Option<CommitId>, GitCliError> {
        self.ref_target(reference)
    }

    /// Read the commit stored directly at a full ref name.
    pub(crate) fn ref_target(&self, reference: &str) -> Result<Option<CommitId>, GitCliError> {
        validate_full_ref(reference)?;
        Ok(self
            .for_each_ref(reference)?
            .into_iter()
            .find_map(|(name, object)| (name == reference).then_some(object)))
    }

    /// Update a full ref only when its current target equals `expected_old`.
    /// `None` means the ref must not exist.
    pub fn update_ref_cas(
        &self,
        reference: &str,
        new: &CommitId,
        expected_old: Option<&CommitId>,
    ) -> Result<bool, GitCliError> {
        validate_full_ref(reference)?;
        if self.ref_is_symbolic(reference)? {
            return Err(GitCliError::Parse(format!(
                "cannot update symbolic ref with compare-and-swap: {reference}"
            )));
        }
        if self.ref_target(reference)?.as_ref() != expected_old {
            return Ok(false);
        }
        let expected = expected_old
            .map(|commit| commit.as_ref().to_owned())
            .unwrap_or_else(|| "0".repeat(new.as_ref().len()));
        let args = [
            OsString::from("update-ref"),
            OsString::from("--no-deref"),
            OsString::from(reference),
            new.as_ref().into(),
            expected.into(),
        ];
        let output = self.run_raw(args.iter())?;
        if output.status.success() {
            return Ok(true);
        }
        if self.ref_target(reference)?.as_ref() != expected_old {
            return Ok(false);
        }
        Err(self.command_error(args.iter(), &output.stderr))
    }

    fn ref_is_symbolic(&self, reference: &str) -> Result<bool, GitCliError> {
        let args = [
            OsString::from("symbolic-ref"),
            OsString::from("--quiet"),
            OsString::from(reference),
        ];
        let output = self.run_raw(args.iter())?;
        if output.status.success() {
            Ok(true)
        } else if output.status.code() == Some(1) {
            Ok(false)
        } else {
            Err(self.command_error(args.iter(), &output.stderr))
        }
    }

    /// Read a blob from a commit without consulting the working tree.
    pub fn read_blob_at(
        &self,
        commit: &CommitId,
        path: &str,
    ) -> Result<Option<Vec<u8>>, GitCliError> {
        let object = format!("{}:{path}", commit.as_ref());
        let args = [
            OsString::from("cat-file"),
            OsString::from("blob"),
            object.into(),
        ];
        let output = self.run_raw(args.iter())?;
        if output.status.success() {
            Ok(Some(output.stdout))
        } else if output.status.code() == Some(128) {
            Ok(None)
        } else {
            Err(self.command_error(args.iter(), &output.stderr))
        }
    }

    /// List tracked paths beneath a tree directory.
    pub fn list_tree_at(&self, commit: &CommitId, dir: &str) -> Result<Vec<String>, GitCliError> {
        let mut args = vec![
            OsString::from("ls-tree"),
            OsString::from("-r"),
            OsString::from("-z"),
            OsString::from("--name-only"),
            OsString::from("--full-tree"),
            commit.as_ref().into(),
        ];
        if !dir.is_empty() {
            args.extend([
                OsString::from("--"),
                OsString::from(format!(":(top,literal){dir}")),
            ]);
        }
        let output = self.run(args)?;
        output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| {
                std::str::from_utf8(path)
                    .map(str::to_owned)
                    .map_err(|error| GitCliError::Parse(format!("tree path is not UTF-8: {error}")))
            })
            .collect()
    }

    /// Return whether `ancestor` is equal to or reachable from `descendant`.
    pub fn commit_is_ancestor(&self, ancestor: &CommitId, descendant: &CommitId) -> bool {
        self.run_raw([
            OsString::from("merge-base"),
            OsString::from("--is-ancestor"),
            ancestor.as_ref().into(),
            descendant.as_ref().into(),
        ])
        .is_ok_and(|output| output.status.success())
    }

    /// Ancestor check that separates "definitely not an ancestor" from "the query failed".
    /// Exit 0 is `Ok(true)`, exit 1 is `Ok(false)`; any other exit status (for example 128 for a
    /// missing object or read error), a signal termination, or a timeout is `Err` carrying the
    /// exit status and the first stderr line. `commit_is_ancestor` keeps its lossy behavior.
    pub fn commit_is_ancestor_checked(
        &self,
        ancestor: &CommitId,
        descendant: &CommitId,
        timeout: std::time::Duration,
    ) -> Result<bool, GitCliError> {
        let output = self.run_with_timeout_env(
            [
                std::ffi::OsString::from("merge-base"),
                std::ffi::OsString::from("--is-ancestor"),
                ancestor.as_ref().into(),
                descendant.as_ref().into(),
            ],
            timeout,
            &[],
            false,
        )?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(GitCliError::Command {
                command: "merge-base --is-ancestor".into(),
                stderr: format!(
                    "exit status {}: {}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr)
                        .lines()
                        .next()
                        .unwrap_or("")
                ),
            }),
        }
    }

    /// Ancestor check with object-directory environment and a deadline.
    /// Timeout is `Err`. A completed non-zero status is `Ok(false)`.
    pub fn commit_is_ancestor_with_context(
        &self,
        ancestor: &CommitId,
        descendant: &CommitId,
        extra_env: &[(&str, std::ffi::OsString)],
        timeout: std::time::Duration,
    ) -> Result<bool, GitCliError> {
        let output = self.run_with_timeout_env(
            [
                std::ffi::OsString::from("merge-base"),
                std::ffi::OsString::from("--is-ancestor"),
                ancestor.as_ref().into(),
                descendant.as_ref().into(),
            ],
            timeout,
            extra_env,
            false,
        )?;
        Ok(output.status.success())
    }
}

fn validate_full_ref(reference: &str) -> Result<(), GitCliError> {
    if reference.starts_with("refs/") && !reference.contains('\0') {
        Ok(())
    } else {
        Err(GitCliError::Parse(format!(
            "expected a full ref name below refs/: {reference:?}"
        )))
    }
}

fn split_once_byte(value: &[u8], separator: u8) -> Option<(&[u8], &[u8])> {
    let index = value.iter().position(|byte| *byte == separator)?;
    Some((&value[..index], &value[index + 1..]))
}
