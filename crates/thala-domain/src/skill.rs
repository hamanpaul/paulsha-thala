use crate::digest::Digest;
use crate::ids::Seq;
use crate::job::JobRef;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

macro_rules! public_enum {
    ($name:ident { $($body:tt)* }) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($body)* }
    };
}

public_enum!(SkillValidation {
    Valid,
    Invalid { reason: String },
});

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
}

impl SkillListSnapshot {
    pub fn list_digest(&self) -> Digest {
        let mut entries = self.entries.clone();
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        Digest::of(&entries)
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
    fn skill_list_digest_sorts_by_name() {
        let mut snapshot = SkillListSnapshot {
            entries: Vec::new(),
            scanned_seq: Seq(1),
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
}
