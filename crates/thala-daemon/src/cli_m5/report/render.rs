//! §7.1 report.md 與 `--format text` 的人話渲染（F-RPT3；m5-owner-46）：章節順序固定、清單沿用報表已排序的
//! 順序、數字固定格式；只讀報表與凍結的值，不含目前時間、主機名或路徑。每個指標在明細表逐筆列值，另附平均與
//! 最差一筆；不輸出 p90 與 median（StatSummaryView 的 JSON 欄位不變，編排者裁決缺口 2）。

use serde::Serialize;
use thala_domain::measurement::{
    CohortIssueEventRecord, CohortItemKey, CohortItemView, CohortOutcomeKind, CohortReportView,
    MeasurementFreezeRecord, StatSummaryView,
};

use super::x7::{X7DirectionKind, X7SummaryView};
use super::{bypass, interventions, signoffs, x3};

/// 渲染完整報表；行與行以 `\n` 相接、結尾不帶換行（CLI 與 report.md 各補一個）。`retracted_lines` 為已沖銷區
/// （`audit::populate` 的回傳），凍結提供 readiness 門檻、X7 配對門檻與成本上限。
pub(super) fn render_markdown(
    report: &CohortReportView,
    x7: &X7SummaryView,
    freeze: &MeasurementFreezeRecord,
    retracted_lines: &[String],
) -> String {
    let mut lines = vec!["# M5 試跑報表".to_owned()];
    freeze_and_builds(&mut lines, report);
    lines.extend(reviewer_disclosures(freeze));
    item_details(&mut lines, report);
    statistics(&mut lines, report);
    x7_section(&mut lines, x7, freeze);
    break_glass(&mut lines, report, freeze.break_glass_readiness_threshold);
    not_counted(&mut lines, report);
    signoff_gaps(&mut lines, report);
    x3_section(&mut lines, report);
    appendix(&mut lines, report, retracted_lines);
    lines.join("\n")
}

fn reviewer_disclosures(freeze: &MeasurementFreezeRecord) -> Vec<String> {
    let Some(input) = &freeze.measurement_input else {
        return Vec::new();
    };
    let mut models = std::collections::BTreeMap::<&str, std::collections::BTreeSet<&str>>::new();
    for reviewer in &input.reviewers {
        models
            .entry(&reviewer.model)
            .or_default()
            .insert(&reviewer.harness);
    }
    models.into_iter().filter(|(_,harnesses)|harnesses.len()>1).map(|(model,harnesses)|format!("reviewer 揭露：{} 使用同一底層模型 {model}；只有 harness／AgentModel 複合鍵不同，不代表跨模型或跨服務故障獨立。",harnesses.into_iter().collect::<Vec<_>>().join("、"))).collect()
}

#[cfg(test)]
mod f10_tests {
    #[test]
    fn f_f10_report_discloses_shared_reviewer_model() {
        let mut freeze: thala_domain::measurement::MeasurementFreezeRecord = serde_json::from_str(
            include_str!("../../../../thala-domain/tests/fixtures/m5/f10-legacy-freeze.json"),
        )
        .unwrap();
        thala_testkit::m5_input::attach(
            &mut freeze,
            thala_testkit::m5_input::anthropic_trial("claude-haiku-5-5"),
        );
        let lines = super::reviewer_disclosures(&freeze);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("claude-sonnet-5-5"));
        assert!(lines[0].contains("不代表跨模型或跨服務故障獨立"));
    }
}

fn heading(lines: &mut Vec<String>, title: &str) {
    lines.push(String::new());
    lines.push(title.to_owned());
    lines.push(String::new());
}

fn freeze_and_builds(lines: &mut Vec<String>, report: &CohortReportView) {
    heading(lines, "## 凍結與 build 分組");
    lines.push(format!("- 量測凍結：{}", report.freeze));
    lines.push(format!(
        "- 作廢凍結：{}",
        joined(report.superseded_freezes.iter().map(ToString::to_string))
    ));
    if report.superseded_cohorts.is_empty() {
        lines.push("- 作廢 cohort：無".to_owned());
    }
    for cohort in &report.superseded_cohorts {
        lines.push(format!(
            "- 作廢 cohort：{}（作廢序號 {}，原因：{}，work item {} 個，不計入本次統計）",
            cohort.freeze,
            cohort.superseded_seq,
            cohort.reason,
            cohort.items.len()
        ));
        // M5 出關整合修正包 P8b：作廢凍結的 issue 事件（含 skip）列在它自己的 cohort 之下揭露，
        // 不計入本次凍結的 skip_cap（`finalize_blockers` 的 (h) 只計目前凍結）。
        for event in report
            .issue_events
            .iter()
            .filter(|event| event.freeze == cohort.freeze)
        {
            lines.push(format!(
                "  - issue 事件 {}（作廢凍結，不計入本次 skip_cap）",
                issue_event_text(event)
            ));
        }
    }
    lines.push(String::new());
    lines.push("| build | 起算 unix | F-RC1 子集 | work item |".to_owned());
    lines.push("|---|---|---|---|".to_owned());
    for cohort in &report.build_cohorts {
        lines.push(format!(
            "| {} | {} | {} | {} |",
            cohort.build.0,
            if cohort.promoted_unix == 0 {
                "未知".to_owned()
            } else {
                cohort.promoted_unix.to_string()
            },
            match cohort.rc_subset_passed {
                None => "未跑",
                Some(true) => "通過",
                Some(false) => "失敗",
            },
            cell(&joined(cohort.items.iter().map(item_ref)))
        ));
    }
}

fn item_details(lines: &mut Vec<String>, report: &CohortReportView) {
    heading(lines, "## work item 明細");
    lines.push(format!(
        "- cohort 分母 {}；merged {}；首張 claim merged {}；零介入率 {}",
        report.denominator,
        report.merged,
        report.merged_first_claim,
        milli(u64::from(report.zero_intervention_milli))
    ));
    if report.items.is_empty() {
        lines.push("- 無 work item".to_owned());
        return;
    }
    lines.push(String::new());
    lines.push(
        "| work item | outcome | 首張 claim outcome | 重開 | raw wall（秒） | adjusted wall（秒） | 計入介入 | 首審 | 審查輪數 | 重工 | 回歸 | 成本（micros） |"
            .to_owned(),
    );
    lines.push("|---|---|---|---|---|---|---|---|---|---|---|---|".to_owned());
    for item in &report.items {
        lines.push(format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            cell(&item_ref(&item.item)),
            tag(&item.outcome),
            tag(&item.first_claim_outcome),
            item.reopen_count,
            optional(item.raw_wall_secs),
            optional(item.adjusted_wall_secs),
            item.counted_interventions,
            match item.first_review_pass {
                None => "無資料",
                Some(true) => "通過",
                Some(false) => "未通過",
            },
            item.review_rounds,
            item.rework_attempts,
            match item.regression_found {
                None => "未判",
                Some(true) => "是",
                Some(false) => "否",
            },
            cost(item)
        ));
    }
    heading(lines, "### claim 與介入明細");
    for item in &report.items {
        lines.push(format!(
            "- {}：根 claim {}；子 claim {}",
            item_ref(&item.item),
            joined(item.claims.iter().map(ToString::to_string)),
            joined(item.child_claims.iter().map(ToString::to_string))
        ));
        for record in &item.interventions {
            lines.push(format!(
                "  - {}：claim {}，{}，occurred_unix {}，op_id {}",
                record.id,
                record
                    .claim
                    .as_ref()
                    .map_or_else(|| "無".to_owned(), ToString::to_string),
                tag(&record.kind),
                record.occurred_unix,
                record.op_id.as_deref().unwrap_or("無")
            ));
        }
    }
}

fn statistics(lines: &mut Vec<String>, report: &CohortReportView) {
    heading(lines, "## 每指標平均與最差一筆");
    let measurable = |item: &CohortItemView| item.outcome != CohortOutcomeKind::Unmeasurable;
    lines.push(statistic_line(
        "介入",
        &report.interventions,
        &report.items,
        |item| Some(u64::from(item.counted_interventions)),
    ));
    lines.push(statistic_line(
        "raw wall（秒）",
        &report.raw_wall_secs,
        &report.items,
        |item| item.raw_wall_secs.filter(|_| measurable(item)),
    ));
    lines.push(statistic_line(
        "adjusted wall（秒）",
        &report.adjusted_wall_secs,
        &report.items,
        |item| item.adjusted_wall_secs.filter(|_| measurable(item)),
    ));
    lines.push(statistic_line(
        "成本（micros）",
        &report.cost_micros,
        &report.items,
        |item| Some(item.cost.micros),
    ));
    lines.push("- 四維品質（reviewer 1～5，依 builder 模型彙總，分項不合成）：".to_owned());
    if report.model_evidence.is_empty() {
        lines.push("  - 無資料".to_owned());
    }
    for evidence in &report.model_evidence {
        let scores = evidence
            .score_sums
            .iter()
            .map(|(dimension, sum)| {
                let mean = if evidence.reported == 0 {
                    "無資料".to_owned()
                } else {
                    milli(u64::from(*sum) * 1000 / u64::from(evidence.reported))
                };
                format!("{} 平均 {mean}", tag(dimension))
            })
            .collect::<Vec<_>>();
        lines.push(format!(
            "  - {}／{}：首審通過 {}／{}，回報 {}、缺 {}；{}",
            evidence.builder.harness,
            evidence.builder.model,
            evidence.first_review_pass,
            evidence.first_reviews,
            evidence.reported,
            evidence.missing,
            joined(scores.into_iter())
        ));
    }
}

/// n=0 寫無資料；最差一筆＝`worst_decile` 的第一個值（最大者），並標出明細表中第一個取該值的 work item。
fn statistic_line(
    label: &str,
    stats: &StatSummaryView,
    items: &[CohortItemView],
    value: impl Fn(&CohortItemView) -> Option<u64>,
) -> String {
    if stats.n == 0 {
        return format!("- {label}：無資料");
    }
    let worst = stats.worst_decile.first().copied().unwrap_or(stats.max);
    let owner = items
        .iter()
        .find(|item| value(item) == Some(worst))
        .map(|item| format!("（{}）", item_ref(&item.item)))
        .unwrap_or_default();
    format!(
        "- {label}：n={}，平均 {}，最差 {worst}{owner}",
        stats.n,
        milli(stats.mean_milli)
    )
}

fn x7_section(lines: &mut Vec<String>, x7: &X7SummaryView, freeze: &MeasurementFreezeRecord) {
    heading(lines, "## X7 對照（只看差異方向，不求統計顯著）");
    lines.push(format!(
        "- 配對 {} 組（門檻 {}）：{}",
        x7.pair_count,
        freeze.min_cohort_items,
        if x7.missing_evidence {
            "實作完成、缺實證"
        } else {
            "實作完成"
        }
    ));
    lines.push(format!(
        "- 速度：{}；完成度：{}；介入：{}；成本：{}",
        direction(x7.speed),
        direction(x7.completion),
        direction(x7.interventions),
        direction(x7.cost)
    ));
    lines.push(format!(
        "- 品質（分項，不合成）：{}",
        joined(x7.quality_dimensions.iter().map(|dimension| format!(
            "{} {}",
            dimension.name,
            direction(dimension.direction)
        )))
    ));
    match x7.cost_ratio_milli {
        Some(ratio) => lines.push(format!(
            "- 成本比值（不含 judgment）：{}×（上限 {}×）：成本面{}；{} M6 <1.000×",
            milli(u64::from(ratio)),
            milli(u64::from(freeze.cost_ratio_max_milli)),
            if x7.cost_side_passed {
                "通過"
            } else {
                "不通過"
            },
            if x7.m6_target_met { "已達" } else { "未達" }
        )),
        None => lines.push("- 成本比值：成本面不可判（無配對成本或有未計價 job）".to_owned()),
    }
    lines.push(format!(
        "- judgment provider 成本（只報不判，不進 X7 判定比值）：{} micros；含 judgment 的比值 {}",
        x7.judgment_provider_cost_micros,
        x7.cost_ratio_with_judgment_milli.map_or_else(
            || "不可判".to_owned(),
            |ratio| format!("{}×", milli(u64::from(ratio)))
        )
    ));
}

fn break_glass(lines: &mut Vec<String>, report: &CohortReportView, threshold: u32) {
    heading(lines, "## break-glass、follow-up 與未歸屬");
    lines.push(format!(
        "- break-glass 事件數 {}（readiness 門檻 {threshold}）",
        report.break_glass_events
    ));
    if let Some(line) = interventions::readiness_line(report, threshold) {
        lines.push(format!("- {line}"));
    }
    lines.push("- follow-up 判定：".to_owned());
    if report.follow_up_issues.is_empty() {
        lines.push("  - 無".to_owned());
    }
    for (intervention, issue, verdict, note) in &report.follow_up_issues {
        lines.push(format!(
            "  - {intervention}：follow-up {}，{}{}",
            issue.as_ref().map_or_else(|| "無".to_owned(), item_ref),
            tag(verdict),
            note.as_ref()
                .map(|note| format!("（{note}）"))
                .unwrap_or_default()
        ));
    }
    lines.push(format!(
        "- 缺 verified follow-up：{}",
        joined(report.break_glass_without_follow_up.iter().cloned())
    ));
    lines.push(format!(
        "- 未歸屬 break-glass（只列不計；非 direct {} 筆）：",
        report.unattributed_non_direct
    ));
    if report.unattributed_break_glass.is_empty() {
        lines.push("  - 無".to_owned());
    }
    for view in &report.unattributed_break_glass {
        lines.push(format!(
            "  - {}：{}，actions {}，occurred_unix {}，direct {}，owner 沖銷 {}，follow-up {}／{}",
            view.intervention,
            tag(&view.source),
            joined(view.actions.iter().map(tag)),
            view.occurred_unix,
            yes_no(view.direct),
            yes_no(view.retracted),
            view.follow_up
                .as_ref()
                .map_or_else(|| "無".to_owned(), item_ref),
            tag(&view.follow_up_verdict)
        ));
    }
}

fn not_counted(lines: &mut Vec<String>, report: &CohortReportView) {
    heading(lines, "## 不計入的 op");
    if report.not_counted_ops.is_empty() {
        lines.push("- 無".to_owned());
    }
    for (op, kind) in &report.not_counted_ops {
        lines.push(format!("- {op}：{}", tag(kind)));
    }
}

fn signoff_gaps(lines: &mut Vec<String>, report: &CohortReportView) {
    heading(lines, "## 簽註缺口");
    match signoffs::text_line(report) {
        None => lines.push("- 無".to_owned()),
        Some(line) => {
            lines.push(format!(
                "- 待下一批 owner 批次簽核（--cohort 不阻擋，--finalize 依 (o) 阻擋）：{} 筆",
                report.signoff_gaps.len()
            ));
            lines.push(format!("- {line}"));
            for gap in &report.signoff_gaps {
                lines.push(format!("  - {gap}"));
            }
        }
    }
}

fn x3_section(lines: &mut Vec<String>, report: &CohortReportView) {
    heading(lines, "## X3");
    lines.push(format!(
        "- 直接 DB／state／workspace 救援：違規 {}（{}）；witness 非 Consistent {} 筆；ops 稽核 {}",
        report.direct_rescue_violations.len(),
        joined(report.direct_rescue_violations.iter().cloned()),
        report.witness.len(),
        tag(&report.operator_audit)
    ));
    lines.push(format!(
        "- {}",
        report.bypass.as_ref().map_or_else(
            || "X3 bypass audit：未執行（需 --bypass-audit）".to_owned(),
            bypass::text_line
        )
    ));
    lines.push(format!(
        "- {}",
        x3::text_line(report.target_identity_mismatches, report.restart_lost_jobs)
    ));
}

fn appendix(lines: &mut Vec<String>, report: &CohortReportView, retracted_lines: &[String]) {
    heading(lines, "## 附錄");
    lines.push("### 定稿 blockers".to_owned());
    lines.push(String::new());
    if report.blockers.is_empty() {
        lines.push("- 無".to_owned());
    }
    lines.extend(report.blockers.iter().map(|blocker| format!("- {blocker}")));
    heading(lines, "### witness");
    if report.witness.is_empty() {
        lines.push("- 全部 Consistent".to_owned());
    }
    lines.extend(
        report
            .witness
            .iter()
            .map(|verdict| format!("- {}", tag(verdict))),
    );
    heading(lines, "### 沖銷紀錄");
    if retracted_lines.is_empty() {
        lines.push("- 無".to_owned());
    }
    lines.extend(retracted_lines.iter().map(|line| format!("- {line}")));
    heading(lines, "### lane");
    if report.lanes.is_empty() {
        lines.push("- 無".to_owned());
    } else {
        lines.push(
            "| lane | 種類 | scenario | claim 數 | 開啟 unix | 關閉 unix | 簽註 |".to_owned(),
        );
        lines.push("|---|---|---|---|---|---|---|".to_owned());
    }
    for (lane, claims) in &report.lanes {
        lines.push(format!(
            "| {} | {} | {} | {claims} | {} | {} | {} |",
            cell(&lane.lane_id),
            tag(&lane.kind),
            lane.scenario.as_ref().map_or_else(|| "無".to_owned(), tag),
            lane.opened_unix,
            optional(lane.closed_unix),
            cell(&lane.signoff)
        ));
    }
    // M5 出關整合修正包 P8b：本段只列目前凍結的事件；作廢凍結的事件已列在對應的作廢 cohort 之下，
    // 兩者都對不到的（理論上不會發生）也照列並標出凍結，不靜默丟棄。
    heading(lines, "### issue 事件");
    let mut listed = false;
    for event in &report.issue_events {
        if event.freeze == report.freeze {
            lines.push(format!("- {}", issue_event_text(event)));
        } else if report
            .superseded_cohorts
            .iter()
            .any(|cohort| cohort.freeze == event.freeze)
        {
            continue;
        } else {
            lines.push(format!(
                "- {}（凍結 {}，不計入本次 skip_cap）",
                issue_event_text(event),
                event.freeze
            ));
        }
        listed = true;
    }
    if !listed {
        lines.push("- 無".to_owned());
    }
    heading(lines, "### 量測附帶（只量測、不判定）");
    lines.push(format!(
        "- provider 限流 {} 次；暫停總秒數 {}",
        report.throttle_events, report.suspended_secs_total
    ));
    lines.push(format!(
        "- 並行視窗 {} 個（certified {}）；預留對帳 {} 列；queue {} 列；shadow {} 點；對照臂樣本 {} 筆",
        report.parallel_windows.len(),
        report
            .parallel_windows
            .iter()
            .filter(|window| window.certified)
            .count(),
        report.reservation_audit.len(),
        report.queue.len(),
        report.shadow.len(),
        report.control.len()
    ));
    lines.push("- 完整欄位見 report.json（`--format json`）".to_owned());
}

fn item_ref(key: &CohortItemKey) -> String {
    format!("{}#{}", key.repo, key.issue)
}

fn issue_event_text(event: &CohortIssueEventRecord) -> String {
    format!(
        "seq {} {} {}：{}（skip 原因 {}，evidence {}，簽註 {}）",
        event.recorded_seq.0,
        tag(&event.kind),
        item_ref(&event.issue),
        event.reason.as_str(),
        event
            .skip_reason
            .as_ref()
            .map_or_else(|| "無".to_owned(), tag),
        event.evidence.as_deref().unwrap_or("無"),
        event.signoff.as_deref().unwrap_or("無")
    )
}

fn cost(item: &CohortItemView) -> String {
    let mut text = item.cost.micros.to_string();
    if item.cost.estimated_jobs > 0 || item.cost.unpriced_jobs > 0 {
        text.push_str(&format!(
            "（預留上限計價 {}、未計價 {}）",
            item.cost.estimated_jobs, item.cost.unpriced_jobs
        ));
    }
    text
}

/// 千分值固定 3 位小數。
fn milli(value: u64) -> String {
    format!("{}.{:03}", value / 1000, value % 1000)
}

fn optional(value: Option<u64>) -> String {
    value.map_or_else(|| "無".to_owned(), |value| value.to_string())
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "是"
    } else {
        "否"
    }
}

fn direction(direction: X7DirectionKind) -> &'static str {
    match direction {
        X7DirectionKind::Better => "較佳",
        X7DirectionKind::Same => "持平",
        X7DirectionKind::Worse => "較差",
    }
}

/// 空清單寫「無」，其餘以「、」相接（保留輸入順序）。
fn joined(values: impl Iterator<Item = String>) -> String {
    let values: Vec<_> = values.collect();
    if values.is_empty() {
        "無".to_owned()
    } else {
        values.join("、")
    }
}

/// 表格儲存格內的 `|` 與換行會拆壞列。
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\r', '\n'], " ")
}

/// 與 JSON 同一拼法（serde snake_case）；非字串的變體以單行 JSON 呈現。
fn tag<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(text)) => text,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}
