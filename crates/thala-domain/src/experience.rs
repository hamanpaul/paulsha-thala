//! 同一個 issue 較早的 claim 留下的經驗。只供 agent 參考，不影響推導、授權與審查結果。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{
    digest::Digest,
    ids::{ClaimId, Seq},
    persona::Persona,
    spec::Spec,
};

/// 每個 job 最多附上的筆數，以及每筆的字數。
pub const MAX_RECORDS: usize = 12;
pub const MAX_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExperienceKind {
    /// 主 agent 對審查意見的裁定。
    Ruling,
    /// 審查退回的原因。
    Finding,
    /// builder 回報的阻礙。
    Blocker,
    /// claim 撤回的原因。
    Withdrawn,
    /// 已合併的做法。
    Merged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperienceRecord {
    pub kind: ExperienceKind,
    pub claim: ClaimId,
    /// evidence、decision、job 的識別碼，或合併的 commit。
    pub source: String,
    pub text: String,
    pub seq: Seq,
}

/// agent 對一筆經驗的使用情形，只供統計。值依計畫 §16.2，與 Hippo 共用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExperienceUsageKind {
    Applied,
    ConsultedNoChange,
    NotRelevant,
    StaleOrWrong,
    AlreadyKnown,
    NotRead,
}

/// 挑出要附給這個 persona 的經驗。裁定優先，其次是提到 spec 中同一個檔案的，再來是較新的。
/// reviewer 只看裁定、退回原因與阻礙，不看先前的做法，以免影響獨立審查。
pub fn select(
    mut records: Vec<ExperienceRecord>,
    persona: Persona,
    spec: &Spec,
) -> Vec<ExperienceRecord> {
    use ExperienceKind::{Merged, Ruling, Withdrawn};
    if persona == Persona::Reviewer {
        records.retain(|record| !matches!(record.kind, Withdrawn | Merged));
    }
    let statements = spec.acceptance_criteria.iter().map(|ac| &ac.statement);
    let files: BTreeSet<&str> = [&spec.goal, &spec.scope]
        .into_iter()
        .chain(&spec.constraints)
        .chain(statements)
        .flat_map(|text| file_names(text))
        .collect();
    records.sort_by_cached_key(|record| {
        let related = file_names(&record.text).any(|name| files.contains(name));
        (
            record.kind != Ruling,
            !related,
            std::cmp::Reverse(record.seq),
            record.source.clone(),
        )
    });
    let mut seen = BTreeSet::new();
    records.retain(|record| seen.insert(record.text.clone()));
    records.truncate(MAX_RECORDS);
    for record in &mut records {
        if record.text.chars().nth(MAX_CHARS).is_some() {
            let kept: String = record.text.chars().take(MAX_CHARS - 1).collect();
            record.text = kept + "…";
        }
    }
    records
}

/// job 輸入中 `memory_bundle` 的值。
pub fn bundle_digest(records: &[ExperienceRecord]) -> Digest {
    Digest::of(records)
}

/// 文字中提到的檔名，不含目錄。
fn file_names(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/')))
        .filter_map(|token| token.trim_end_matches(['.', '/']).rsplit('/').next())
        .filter(|name| {
            name.rsplit_once('.').is_some_and(|(stem, extension)| {
                stem.len() > 1 && extension.starts_with(|c: char| c.is_ascii_alphabetic())
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: ExperienceKind, text: &str, seq: u64) -> ExperienceRecord {
        ExperienceRecord {
            kind,
            claim: ClaimId::from("earlier"),
            source: format!("source-{seq}"),
            text: text.into(),
            seq: Seq(seq),
        }
    }

    fn spec(goal: &str) -> Spec {
        Spec {
            goal: goal.into(),
            ..crate::facts::tests::test_claim_facts().spec
        }
    }

    fn texts(records: &[ExperienceRecord]) -> Vec<&str> {
        records.iter().map(|record| record.text.as_str()).collect()
    }

    #[test]
    fn rulings_then_same_file_then_newest() {
        use ExperienceKind::*;
        let records = vec![
            record(Ruling, "舊裁定", 1),
            record(Finding, "src/core/daemon.py:184 沒有核對行程", 2),
            record(Finding, "src/core/daemon.py:184 沒有核對行程", 3),
            record(Merged, "改了 README.md", 4),
            record(Finding, "版本 0.0.11 的意見", 5),
        ];
        let selected = select(records, Persona::Builder, &spec("修正 other/daemon.py。"));
        assert_eq!(
            texts(&selected),
            [
                "舊裁定",
                "src/core/daemon.py:184 沒有核對行程",
                "版本 0.0.11 的意見",
                "改了 README.md"
            ]
        );
        // 相同內容只留較新的一筆。
        assert_eq!(selected[1].seq, Seq(3));
    }

    #[test]
    fn reviewer_does_not_see_earlier_solutions() {
        use ExperienceKind::*;
        let records: Vec<_> = [Ruling, Finding, Blocker, Withdrawn, Merged]
            .into_iter()
            .enumerate()
            .map(|(seq, kind)| record(kind, &format!("第 {seq} 筆"), seq as u64))
            .collect();
        let kinds = |persona| {
            let mut seqs: Vec<_> = select(records.clone(), persona, &spec("目標"))
                .iter()
                .map(|record| record.seq.0)
                .collect();
            seqs.sort_unstable();
            seqs
        };
        assert_eq!(kinds(Persona::Reviewer), [0, 1, 2]);
        assert_eq!(kinds(Persona::Builder), [0, 1, 2, 3, 4]);
        assert_eq!(kinds(Persona::Planner), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn count_and_length_are_bounded() {
        let long = "字".repeat(MAX_CHARS);
        let mut records: Vec<_> = (0..40)
            .map(|seq| record(ExperienceKind::Finding, &format!("{seq}{long}"), seq))
            .collect();
        records.push(record(ExperienceKind::Finding, &long, 99));
        let selected = select(records, Persona::Builder, &spec("目標"));
        assert_eq!(selected.len(), MAX_RECORDS);
        // 剛好在上限內的不截斷。
        assert_eq!(selected[0].text, long);
        assert_eq!(selected[1].text.chars().count(), MAX_CHARS);
        assert!(selected[1].text.starts_with("39") && selected[1].text.ends_with('…'));
        assert!(select(Vec::new(), Persona::Builder, &spec("目標")).is_empty());
    }

    #[test]
    fn file_names_ignore_versions_and_abbreviations() {
        let text = "見 `docs/m7-roadmap.md:46-53`、src/lib.rs。升到 v0.0.11，e.g. 1.5 倍";
        assert_eq!(
            file_names(text).collect::<Vec<_>>(),
            ["m7-roadmap.md", "lib.rs"]
        );
    }
}
