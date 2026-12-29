use crate::digest::Digest;
use crate::ids::Seq;
use crate::job::JobRef;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum SkillValidation {
    Valid,
    Invalid { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillListEntry {
    pub name: String,
    pub description: String,
    pub digest: Digest,
    pub validation: SkillValidation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillListSnapshot {
    pub entries: Vec<SkillListEntry>,
    pub scanned_seq: Seq,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SkillSourceRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillSourceRecord {
    pub generation: String,
    pub complete_marker: Option<Digest>,
}

impl SkillListSnapshot {
    pub(crate) fn by_name<'a>(&'a self) -> impl FnMut(&String) -> Option<&'a SkillListEntry> {
        crate::lookup::first_by_key(&self.entries, |entry| &entry.name)
    }
    pub(crate) fn by_digest<'a>(&'a self) -> impl FnMut(&Digest) -> Option<&'a SkillListEntry> {
        crate::lookup::first_by_key(&self.entries, |entry| &entry.digest)
    }

    pub fn list_digest(&self) -> Digest {
        digest_by_key(&self.entries, |entry| &entry.name)
    }

    pub fn valid_digests(&self) -> BTreeSet<Digest> {
        self.entries
            .iter()
            .filter_map(|entry| {
                matches!(entry.validation, SkillValidation::Valid).then_some(entry.digest)
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobSkillUsage {
    pub job: JobRef,
    pub skill_list_digest: Digest,
    pub used: Vec<(String, Digest)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillDirectoryFacts {
    pub dir_name: String,
    pub symlink_dangling: bool,
    /// An entry inside the resolved skill directory tree escapes that directory after symlink resolution.
    pub symlink_outside_root: bool,
    pub has_skill_md: bool,
    pub frontmatter_name: Option<String>,
    pub frontmatter_description: Option<String>,
    pub files: Vec<SkillFileFacts>,
    pub unreadable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillFileFacts {
    pub path: String,
    pub digest: Digest,
    pub executable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillInvalidReason {
    MissingSkillMd,
    MissingName,
    MissingDescription,
    NameMismatch,
    DanglingSymlink,
    TargetOutsideRoot,
    Unreadable,
}

pub fn skill_invalid_text(reason: SkillInvalidReason) -> &'static str {
    match reason {
        SkillInvalidReason::MissingSkillMd => "缺 SKILL.md",
        SkillInvalidReason::MissingName => "缺名稱",
        SkillInvalidReason::MissingDescription => "缺說明",
        SkillInvalidReason::NameMismatch => "名稱與目錄不一致",
        SkillInvalidReason::DanglingSymlink => "symlink 目標不存在",
        SkillInvalidReason::TargetOutsideRoot => "symlink 指向 skill 目錄外",
        SkillInvalidReason::Unreadable => "無法讀取",
    }
}

fn excluded_skill_path(path: &str) -> bool {
    path.split('/')
        .any(|part| part == ".git" || part == "__pycache__")
        || path
            .rsplit('/')
            .next()
            .is_some_and(|name| name.ends_with(".pyc") || name == ".DS_Store")
}

fn digest_by_key<T: Serialize>(items: &[T], key: impl Fn(&T) -> &str) -> Digest {
    if items.windows(2).all(|pair| key(&pair[0]) <= key(&pair[1])) {
        return Digest::of_slice(items);
    }
    let mut sorted = items.iter().collect::<Vec<_>>();
    sorted.sort_by(|left, right| key(left).cmp(key(right)));
    Digest::of_slice(&sorted)
}

pub fn skill_content_digest(files: &[SkillFileFacts]) -> Digest {
    assert!(
        files.iter().all(|file| !excluded_skill_path(&file.path)),
        "excluded skill files must not be part of a content digest"
    );
    digest_by_key(files, |file| &file.path)
}

pub fn validate_skill_directory(facts: &SkillDirectoryFacts) -> SkillListEntry {
    let invalid = if facts.unreadable {
        Some(SkillInvalidReason::Unreadable)
    } else if facts.symlink_dangling {
        Some(SkillInvalidReason::DanglingSymlink)
    } else if facts.symlink_outside_root {
        Some(SkillInvalidReason::TargetOutsideRoot)
    } else if !facts.has_skill_md {
        Some(SkillInvalidReason::MissingSkillMd)
    } else if facts
        .frontmatter_name
        .as_deref()
        .map_or(true, str::is_empty)
    {
        Some(SkillInvalidReason::MissingName)
    } else if facts
        .frontmatter_description
        .as_deref()
        .map_or(true, str::is_empty)
    {
        Some(SkillInvalidReason::MissingDescription)
    } else if facts.frontmatter_name.as_deref() != Some(facts.dir_name.as_str()) {
        Some(SkillInvalidReason::NameMismatch)
    } else {
        None
    };
    let description = facts.frontmatter_description.clone().unwrap_or_default();
    let digest = skill_content_digest(&facts.files);
    let validation = invalid.map_or(SkillValidation::Valid, |reason| SkillValidation::Invalid {
        reason: skill_invalid_text(reason).to_owned(),
    });
    SkillListEntry {
        name: facts.dir_name.clone(),
        description,
        digest,
        validation,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterializationReceipt {
    pub job: JobRef,
    pub skills: Vec<(String, Digest)>,
    pub all_match: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_list_digest_is_reproducible_and_includes_invalid_entries() {
        let snapshot = SkillListSnapshot {
            entries: vec![
                SkillListEntry {
                    name: "z".into(),
                    description: "valid".into(),
                    digest: Digest([1; 32]),
                    validation: SkillValidation::Valid,
                },
                SkillListEntry {
                    name: "a".into(),
                    description: "bad".into(),
                    digest: Digest([2; 32]),
                    validation: SkillValidation::Invalid {
                        reason: "parse".into(),
                    },
                },
            ],
            scanned_seq: Seq(5),
            source: None,
        };
        assert_eq!(snapshot.list_digest(), snapshot.list_digest());
        let mut rescanned = snapshot.clone();
        rescanned.scanned_seq = Seq(6);
        assert_eq!(snapshot.list_digest(), rescanned.list_digest());
        let mut changed = snapshot.clone();
        changed.entries[1].validation = SkillValidation::Invalid {
            reason: "schema".into(),
        };
        assert_ne!(snapshot.list_digest(), changed.list_digest());
        assert_eq!(snapshot.valid_digests(), BTreeSet::from([Digest([1; 32])]));
    }

    #[test]
    fn equal_skill_keys_keep_their_input_order_in_digests() {
        let snapshot = SkillListSnapshot {
            entries: [("b", 1), ("b", 2), ("a", 3)]
                .map(|(name, byte)| SkillListEntry {
                    name: name.into(),
                    description: String::new(),
                    digest: Digest([byte; 32]),
                    validation: SkillValidation::Valid,
                })
                .into(),
            scanned_seq: Seq(1),
            source: None,
        };
        let mut ordered = snapshot.clone();
        ordered.entries.rotate_right(1);
        assert_eq!(ordered.list_digest(), Digest::of(&ordered.entries));
        assert_eq!(snapshot.list_digest(), ordered.list_digest());
        let mut files = snapshot
            .entries
            .iter()
            .map(|entry| SkillFileFacts {
                path: entry.name.clone(),
                digest: entry.digest,
                executable: false,
            })
            .collect::<Vec<_>>();
        let digest = skill_content_digest(&files);
        files.rotate_right(1);
        assert_eq!(digest, Digest::of(&files));
        assert_eq!(skill_content_digest(&files), digest);
    }

    #[test]
    fn skill_list_digest_sorts_by_name() {
        let mut snapshot = SkillListSnapshot {
            entries: Vec::new(),
            scanned_seq: Seq(1),
            source: None,
        };
        snapshot.entries.push(SkillListEntry {
            name: "b".into(),
            description: "b".into(),
            digest: Digest([1; 32]),
            validation: SkillValidation::Valid,
        });
        snapshot.entries.push(SkillListEntry {
            name: "a".into(),
            description: "a".into(),
            digest: Digest([2; 32]),
            validation: SkillValidation::Valid,
        });
        let mut sorted = snapshot.clone();
        sorted.entries.reverse();
        assert_eq!(snapshot.list_digest(), sorted.list_digest());
    }

    #[test]
    fn validate_skill_directory_covers_each_invalid_reason() {
        let valid = SkillDirectoryFacts {
            dir_name: "skill-a".into(),
            symlink_dangling: false,
            symlink_outside_root: false,
            has_skill_md: true,
            frontmatter_name: Some("skill-a".into()),
            frontmatter_description: Some("example".into()),
            files: Vec::new(),
            unreadable: false,
        };
        type InvalidCase = (SkillInvalidReason, fn(&mut SkillDirectoryFacts));
        let cases: [InvalidCase; 7] = [
            (
                SkillInvalidReason::Unreadable,
                |facts: &mut SkillDirectoryFacts| {
                    facts.unreadable = true;
                },
            ),
            (
                SkillInvalidReason::DanglingSymlink,
                |facts: &mut SkillDirectoryFacts| {
                    facts.symlink_dangling = true;
                },
            ),
            (
                SkillInvalidReason::TargetOutsideRoot,
                |facts: &mut SkillDirectoryFacts| {
                    facts.symlink_outside_root = true;
                },
            ),
            (
                SkillInvalidReason::MissingSkillMd,
                |facts: &mut SkillDirectoryFacts| {
                    facts.has_skill_md = false;
                },
            ),
            (
                SkillInvalidReason::MissingName,
                |facts: &mut SkillDirectoryFacts| {
                    facts.frontmatter_name = None;
                },
            ),
            (
                SkillInvalidReason::MissingDescription,
                |facts: &mut SkillDirectoryFacts| {
                    facts.frontmatter_description = None;
                },
            ),
            (
                SkillInvalidReason::NameMismatch,
                |facts: &mut SkillDirectoryFacts| {
                    facts.frontmatter_name = Some("Skill-A".into());
                },
            ),
        ];
        for (reason, invalidate) in cases {
            let mut facts = valid.clone();
            invalidate(&mut facts);
            assert_eq!(
                validate_skill_directory(&facts).validation,
                SkillValidation::Invalid {
                    reason: skill_invalid_text(reason).into(),
                },
                "reason {reason:?}"
            );
        }
    }

    #[test]
    fn s9_4_tree_digest_order_independent() {
        let files = vec![
            SkillFileFacts {
                path: "skills/z/tool.py".into(),
                digest: Digest([9; 32]),
                executable: true,
            },
            SkillFileFacts {
                path: "SKILL.md".into(),
                digest: Digest([1; 32]),
                executable: false,
            },
        ];
        let mut reversed = files.clone();
        reversed.reverse();
        assert_eq!(
            skill_content_digest(&files),
            skill_content_digest(&reversed)
        );
    }
}
