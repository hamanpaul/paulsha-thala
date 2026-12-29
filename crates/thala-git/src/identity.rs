use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use thala_domain::candidate::{CandidateIdentity, ContentManifest};
use thala_domain::digest::Digest;
use thala_domain::ids::{BuildId, ClaimId, CommitId, TreeId, WorkDiffId};

use crate::cli::{GitCli, GitCliError};
use unicode_normalization::UnicodeNormalization;

impl GitCli {
    pub fn candidate_identity_of(
        &self,
        _claim: &ClaimId,
        commit: &CommitId,
        base: &CommitId,
    ) -> Result<CandidateIdentity, GitCliError> {
        let tree = self.tree_id_of(commit)?;
        let work_diff = self.work_diff_id_of(base, commit)?;
        Ok(CandidateIdentity::Git {
            tree,
            base: base.clone(),
            work_diff,
        })
    }

    pub fn touched_paths(
        &self,
        commit: &CommitId,
        base: &CommitId,
    ) -> Result<std::collections::BTreeSet<String>, GitCliError> {
        let output = self.run([
            OsString::from("-c"),
            OsString::from("core.quotePath=false"),
            OsString::from("diff-tree"),
            OsString::from("-r"),
            OsString::from("-z"),
            OsString::from("--name-only"),
            base.as_ref().into(),
            commit.as_ref().into(),
        ])?;
        let mut paths = std::collections::BTreeSet::new();
        for raw_path in output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
        {
            let path = std::str::from_utf8(raw_path).map_err(|error| {
                GitCliError::Parse(format!("diff-tree path is not UTF-8: {error}"))
            })?;
            // §8.1：UTF-8 解碼後 NFC 正規化（§13.8 wp3-dev-01；adapter 正規化、domain 驗證）。
            let path: String = path.nfc().collect();
            if path.contains('\\') {
                return Err(GitCliError::Parse(format!(
                    "diff-tree path contains a non-canonical separator: {path}"
                )));
            }
            paths.insert(path);
        }
        Ok(paths)
    }

    pub fn blob_manifest_hash(
        &self,
        artifact_type: String,
        files: &[(String, PathBuf)],
    ) -> Result<ContentManifest, GitCliError> {
        let repo_root = self
            .repo_dir
            .canonicalize()
            .map_err(|error| GitCliError::Unavailable(error.to_string()))?;
        let mut entries = std::collections::BTreeMap::new();
        for (manifest_path, file_path) in files {
            // 路徑規則見 §4.7：adapter 把分隔符與 NFC 正規化，domain `ContentManifest::new` 驗證。
            let manifest_path: String = manifest_path.replace('\\', "/").nfc().collect();
            let actual_path = if file_path.is_absolute() {
                file_path.clone()
            } else {
                self.repo_dir.join(file_path)
            };
            let bytes = fs::read(&actual_path).map_err(|error| {
                GitCliError::Unavailable(format!("{}: {error}", actual_path.display()))
            })?;
            let canonical_path = actual_path.canonicalize().map_err(|error| {
                GitCliError::Unavailable(format!("{}: {error}", actual_path.display()))
            })?;
            let entry = if canonical_path.starts_with(&repo_root) {
                let relative = canonical_path
                    .strip_prefix(&repo_root)
                    .map_err(|error| GitCliError::Parse(format!("repo-relative path: {error}")))?;
                let git_path = path_to_git_string(relative)?;
                let output = self.run_input(
                    [
                        OsString::from("hash-object"),
                        OsString::from(format!("--path={git_path}")),
                        OsString::from("--stdin"),
                    ],
                    &bytes,
                )?;
                let oid = output_text(output.stdout, "git hash-object")?;
                Digest::of(&("git-blob", oid.trim()))
            } else {
                Digest::of(&("raw", encode_hex(&sha256(&bytes))))
            };
            if entries.insert(manifest_path.clone(), entry).is_some() {
                return Err(GitCliError::Parse(format!(
                    "blob manifest contains duplicate canonical path: {manifest_path}"
                )));
            }
        }
        ContentManifest::new(artifact_type, entries)
            .map_err(|error| GitCliError::Parse(error.to_string()))
    }

    pub fn build_id_of(&self, identity: &CandidateIdentity) -> BuildId {
        BuildId::of_candidate(identity)
    }

    pub(crate) fn tree_id_of(&self, commit: &CommitId) -> Result<TreeId, GitCliError> {
        let revision = OsString::from(format!("{}^{{tree}}", commit.as_ref()));
        let output = self.run([
            OsString::from("rev-parse"),
            OsString::from("--verify"),
            OsString::from("--end-of-options"),
            revision,
        ])?;
        Ok(TreeId::from(
            output_text(output.stdout, "rev-parse tree")?.trim(),
        ))
    }

    pub(crate) fn work_diff_id_of(
        &self,
        base: &CommitId,
        commit: &CommitId,
    ) -> Result<WorkDiffId, GitCliError> {
        let mut diff_args = fixed_diff_config();
        diff_args.extend([
            OsString::from("diff-tree"),
            OsString::from("-p"),
            OsString::from("-U0"),
            OsString::from("--no-color"),
            OsString::from("--no-renames"),
            OsString::from("--full-index"),
            OsString::from("--no-ext-diff"),
            OsString::from("--no-textconv"),
            base.as_ref().into(),
            commit.as_ref().into(),
        ]);
        let diff = self.run(diff_args)?;
        let mut patch_id_args = fixed_diff_config();
        patch_id_args.extend([OsString::from("patch-id"), OsString::from("--stable")]);
        let output = self.run_input(patch_id_args.clone(), &diff.stdout)?;
        if !output.status.success() {
            return Err(self.command_error(patch_id_args, &output.stderr));
        }
        let patch_id = String::from_utf8(output.stdout)
            .map_err(|error| GitCliError::Parse(format!("git patch-id output: {error}")))?
            .split_whitespace()
            .next()
            .map(str::to_owned);
        Ok(WorkDiffId::from(
            patch_id.unwrap_or_else(|| Digest::of(&"empty").to_string()),
        ))
    }
}

fn fixed_diff_config() -> Vec<OsString> {
    [
        "core.quotePath=true",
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

fn path_to_git_string(path: &Path) -> Result<String, GitCliError> {
    let path = path
        .to_str()
        .ok_or_else(|| GitCliError::Parse("repo path is not valid UTF-8".into()))?;
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    #[cfg(not(windows))]
    let path = path.to_owned();
    Ok(path)
}

pub(crate) fn output_text(output: Vec<u8>, source: &str) -> Result<String, GitCliError> {
    String::from_utf8(output).map_err(|error| GitCliError::Parse(format!("{source}: {error}")))
}

pub(crate) fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

pub(crate) fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest as _, Sha256};
    Sha256::digest(bytes).into()
}

#[cfg(test)]
mod tests {
    use super::{encode_hex, sha256};

    #[test]
    fn raw_sha256_matches_standard_vectors() {
        assert_eq!(
            encode_hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            encode_hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn raw_sha256_matches_padding_and_multiblock_vectors() {
        for (length, expected) in [
            (
                55,
                "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318",
            ),
            (
                56,
                "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a",
            ),
            (
                64,
                "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb",
            ),
            (
                1000,
                "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3",
            ),
        ] {
            let bytes = vec![b'a'; length];
            assert_eq!(encode_hex(&sha256(&bytes)), expected, "length={length}");
        }
    }
}
