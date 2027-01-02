//! 工作流程使用情形的唯讀統計。
use super::{read_only_store, CliError, DaemonConfig, OutputOptions};
use crate::cli_m6::daily::day_start;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use thala_domain::evidence::EvidenceSubject;
use thala_domain::experience::ExperienceUsageKind;
use thala_domain::ids::{CandidateId, ClaimId};
use thala_domain::job::JobOutcome;
use thala_domain::projection::{PerformanceMetricView, WorkflowStatsView};
use thala_domain::workflow::{KindParams, TaskClass, WorkflowKind};

/// 少於這個數量時只列出數字，不算比例。
const MIN_SAMPLE: u64 = 10;

#[derive(Debug, clap::Subcommand)]
pub(super) enum WorkflowCommand {
    #[command(about = "各工作流程的觸發率、成效與對應的 issue")]
    Stats {
        #[arg(long, value_name = "ID", help = "只統計指定 repo")]
        repo: Option<String>,
        #[arg(long, value_name = "YYYY-MM-DD", help = "送件日期的第一天")]
        since: Option<String>,
        #[arg(long, value_name = "YYYY-MM-DD", help = "送件日期的最後一天")]
        until: Option<String>,
        #[arg(
            long,
            value_name = "±HH:MM",
            default_value = "+08:00",
            allow_hyphen_values = true,
            help = "日期的時區"
        )]
        utc_offset: String,
        #[command(flatten)]
        output: OutputOptions,
    },
}

pub(super) fn run(config: &DaemonConfig, command: &WorkflowCommand) -> Result<String, CliError> {
    let WorkflowCommand::Stats {
        repo,
        since,
        until,
        utc_offset,
        output,
    } = command;
    let day = |date: &Option<String>| {
        date.as_deref()
            .map(|date| day_start(date, utc_offset))
            .transpose()
    };
    let start = day(since)?;
    let end = day(until)?.map(|unix| unix + 86_400);
    if start.zip(end).is_some_and(|(start, end)| start >= end) {
        return Err(CliError::Input("--since 不可晚於 --until"));
    }
    let conn = read_only_store(config)?;
    let stats = thala_store::facts::load_workflow_stats(&conn, repo.as_deref(), start, end)
        .map_err(|_| CliError::Store)?;
    if output.text {
        Ok(text(&stats))
    } else {
        serde_json::to_string_pretty(&stats).map_err(|_| CliError::Io)
    }
}

/// 待選方案的 git ref、產出者說明，以及擇優或比較的結果。
pub(super) fn choices(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    considered: &BTreeSet<CandidateId>,
) -> Result<Value, CliError> {
    let facts =
        thala_store::facts::load_claim_facts(connection, claim).map_err(|_| CliError::Store)?;
    // 比較只問勝出者，擇優則列出全部，推薦記在 selector 的 evidence。
    let recommended = |id: &CandidateId| match &facts.workflow.params {
        KindParams::GenerateSelect { selection, .. } => facts.evidence.iter().any(|item| {
            item.accepted
                && matches!(&item.subject, EvidenceSubject::Candidate(subject) if subject == id)
                && facts
                    .jobs
                    .iter()
                    .any(|job| job.r#ref == item.origin && job.stage.as_ref() == selection.selector)
        }),
        _ => true,
    };
    Ok(facts
        .candidates
        .iter()
        .filter(|candidate| considered.contains(&candidate.id))
        .map(|candidate| {
            let job = candidate.accepted.as_ref().and_then(|a| a.by_job.as_ref());
            let summary = facts
                .pending_results
                .iter()
                .filter(|result| Some(&result.binding.job) == job)
                .find_map(|result| match &result.outcome {
                    JobOutcome::Completed { payload } => payload.get("summary").cloned(),
                    JobOutcome::Failed(_) => None,
                });
            json!({
                "candidate": candidate.id,
                "ref": facts
                    .candidate_refs
                    .iter()
                    .find(|item| item.candidate == candidate.id && item.recycled_by.is_none())
                    .map(|item| &item.ref_name),
                "recommended": recommended(&candidate.id),
                "summary": summary,
            })
        })
        .collect())
}

fn kind_name(kind: WorkflowKind) -> &'static str {
    match kind {
        WorkflowKind::SatisfyUntilDone => "建置加審查",
        WorkflowKind::ClassifyChildren => "拆成子 claim",
        WorkflowKind::MultiProducerIntegrate => "各自產出再整合",
        WorkflowKind::GenerateSelect => "多案擇優",
        WorkflowKind::CompareTournament => "兩兩比較",
        WorkflowKind::CrossValidation => "交叉驗證",
    }
}

fn class_name(class: Option<TaskClass>) -> &'static str {
    match class {
        Some(TaskClass::NormalDevelopment) => "一般開發",
        Some(TaskClass::ComplexIssueDecomposition) => "複雜 issue",
        Some(TaskClass::Research) => "調查研究",
        Some(TaskClass::RefactorAlternatives) => "多種重構做法",
        Some(TaskClass::EvaluationComparison) => "評估比較",
        None => "未填任務類型",
    }
}

fn ratio(numerator: u64, denominator: u64) -> String {
    if denominator < MIN_SAMPLE {
        format!("{numerator}/{denominator}（樣本不足）")
    } else {
        format!(
            "{numerator}/{denominator}（{}%）",
            (numerator * 100 + denominator / 2) / denominator
        )
    }
}

fn text(stats: &WorkflowStatsView) -> String {
    let total = stats.claims.len() as u64;
    let mut out = format!("送件 {total} 張 claim\n");
    if let Some(kind) = stats.same_workflow {
        let _ = writeln!(
            out,
            "提醒：最近 20 張 claim 都用「{}」，請確認任務類型有照實填寫",
            kind_name(kind)
        );
    }
    for usage in &stats.workflows {
        let _ = write!(
            out,
            "\n{}：{}",
            kind_name(usage.workflow),
            ratio(usage.claims, total)
        );
        if usage.missed > 0 {
            let _ = write!(out, "，應用未用 {}", usage.missed);
        }
        out.push('\n');
        let sources: Vec<_> = [
            ("符合任務類型", usage.by_task_class),
            ("附理由指定", usage.by_reason),
            ("拆分產生", usage.from_split),
            ("未記錄", usage.unrecorded),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(label, count)| format!("{label} {count}"))
        .collect();
        if !sources.is_empty() {
            let _ = writeln!(out, "  選用原因：{}", sources.join("、"));
        }
        if usage.closed > 0 {
            let PerformanceMetricView {
                numerator,
                denominator,
                ..
            } = usage.first_review_pass;
            let _ = writeln!(
                out,
                "  已結案 {}：首次審查通過 {}、重工 {} 次、主 agent 介入 {} 次、token 中位數 {}、耗時中位數 {}",
                usage.closed,
                ratio(numerator, denominator),
                usage.rework,
                usage.interventions,
                usage.median_tokens.map_or("未知".into(), tokens),
                usage.median_elapsed_secs.map_or("未知".into(), elapsed),
            );
        }
    }
    let groups = [
        ("有附經驗", &stats.same_issue.with_experience),
        ("沒有附", &stats.same_issue.without_experience),
    ];
    if groups.iter().any(|(_, group)| group.closed > 0) {
        out.push_str("\n同一個 issue 第二張以後的 claim\n");
    }
    for (label, group) in groups.iter().filter(|(_, group)| group.closed > 0) {
        let _ = writeln!(
            out,
            "  {label}：已結案 {}、首次審查通過 {}、重工 {} 次",
            group.closed,
            ratio(
                group.first_review_pass.numerator,
                group.first_review_pass.denominator
            ),
            group.rework
        );
    }
    if !stats.same_issue.usage.is_empty() {
        let usage: Vec<_> = stats
            .same_issue
            .usage
            .iter()
            .map(|(kind, count)| format!("{} {count}", usage_name(*kind)))
            .collect();
        let _ = writeln!(out, "  經驗的使用情形：{}", usage.join("、"));
    }
    if !stats.issues.is_empty() {
        out.push_str("\n對應的 issue\n");
    }
    for issue in &stats.issues {
        let kinds: Vec<_> = issue
            .workflows
            .iter()
            .map(|(kind, count)| format!("{} {count}", kind_name(*kind)))
            .collect();
        let _ = writeln!(
            out,
            "{} issue {}：{} 張（{}）{}",
            issue.repo,
            issue.issue,
            issue.claims,
            kinds.join("、"),
            if issue.consider_split {
                "，請評估改用拆分流程"
            } else {
                ""
            }
        );
        for claim in &stats.claims {
            if claim.repo == issue.repo && claim.issue.as_ref() == Some(&issue.issue) {
                out.push_str(&claim_line(claim));
            }
        }
    }
    let mut rest = stats.claims.iter().filter(|claim| claim.issue.is_none());
    if let Some(first) = rest.next() {
        out.push_str("\n沒有填 issue\n");
        out.push_str(&claim_line(first));
        rest.for_each(|claim| out.push_str(&claim_line(claim)));
    }
    out.truncate(out.trim_end().len());
    out
}

fn claim_line(claim: &thala_domain::projection::WorkflowClaimView) -> String {
    format!(
        "  {}  {}、{}、{}{}\n",
        claim.claim,
        kind_name(claim.workflow),
        class_name(claim.task_class),
        match claim.closure.as_deref() {
            Some("done") => "完成",
            Some(_) => "撤回",
            None => "進行中",
        },
        claim
            .reason
            .as_ref()
            .map_or_else(String::new, |reason| format!("（指定理由：{reason}）"))
    )
}

pub(super) fn usage_name(kind: ExperienceUsageKind) -> &'static str {
    match kind {
        ExperienceUsageKind::Applied => "採用",
        ExperienceUsageKind::ConsultedNoChange => "沒有改變做法",
        ExperienceUsageKind::NotRelevant => "不相關",
        ExperienceUsageKind::StaleOrWrong => "過時或錯誤",
        ExperienceUsageKind::AlreadyKnown => "已經知道",
        ExperienceUsageKind::NotRead => "沒有讀",
    }
}

fn tokens(value: u64) -> String {
    format!("{} 萬", (value + 5_000) / 10_000)
}

fn elapsed(secs: u64) -> String {
    if secs < 3600 {
        format!("{} 分鐘", (secs + 30) / 60)
    } else {
        format!("{}.{} 小時", secs / 3600, secs % 3600 / 360)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratio_needs_enough_samples() {
        assert_eq!(ratio(9, 9), "9/9（樣本不足）");
        assert_eq!(ratio(2, 3 * 5), "2/15（13%）");
        assert_eq!(ratio(10, 10), "10/10（100%）");
    }

    #[test]
    fn units_match_the_scale() {
        assert_eq!(tokens(4_504_834), "450 萬");
        assert_eq!(elapsed(329), "5 分鐘");
        assert_eq!(elapsed(3600 + 1800), "1.5 小時");
    }
}
