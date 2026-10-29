//! M5 試跑報表與定稿的 CLI（規格 §4.14、§7）。

mod assemble;
mod audit;
mod bypass;
/// WP6-14：定稿鎖的報表外事實（整合測試需從 crate 外呼叫）。
pub mod finalize;
mod follow_up;
mod interventions;
/// WP6-15：定稿輸出目錄、manifest 與輸出秘密掃描（整合測試需從 crate 外呼叫）。
pub mod output;
pub mod signoffs;
mod x3;
pub mod x7;

// WP6-2 provides this parser before the later report assembly connects it.
#[allow(dead_code)]
mod inputs;

mod usage;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use thala_domain::intervention::OperatorAuditVerdict;
use thala_domain::measurement::{CohortReportView, PriceTableRecord, StatSummaryView};
use thala_store::facts::{
    load_active_measurement_freeze, load_cohort_items, load_follow_up_issue_checks,
};

use crate::cli::CliError;
use crate::config::DaemonConfig;

/// `thala report` 的參數；cohort 與定稿必須恰選一個，不提供排除或篩選入口。
#[derive(Debug, clap::Args)]
#[command(group(clap::ArgGroup::new("report_mode").required(true).args(["cohort", "finalize"])))]
pub(crate) struct ReportArgs {
    /// 產生完整 cohort 報表。
    #[arg(long)]
    cohort: bool,
    /// 檢查定稿鎖並輸出 evidence。
    #[arg(long)]
    finalize: bool,
    /// 報表輸出格式。
    #[arg(long, value_parser = ["json", "text"], default_value = "text")]
    format: String,
    /// 對照組資料目錄。
    #[arg(long, value_name = "DIR")]
    control_group: Option<PathBuf>,
    /// owner 簽註檔。
    #[arg(long, value_name = "FILE")]
    signoffs: Option<PathBuf>,
    /// host 外連 evidence 目錄。
    #[arg(long, value_name = "DIR")]
    host_egress: Option<PathBuf>,
    /// 執行 merge bypass 稽核。
    #[arg(long)]
    bypass_audit: bool,
    /// 稽核目標 ref；必須搭配 --bypass-audit。
    #[arg(long, value_name = "REF", requires = "bypass_audit")]
    target_ref: Option<String>,
    /// 等待 forge worker 完成 follow-up 讀回的秒數。
    #[arg(long, value_name = "N", default_value_t = 120)]
    forge_wait_secs: u64,
    /// 定稿 evidence 目錄；只搭配 --finalize 且必填。
    #[arg(
        long,
        value_name = "DIR",
        requires = "finalize",
        conflicts_with = "cohort",
        required_if_eq("finalize", "true")
    )]
    out: Option<PathBuf>,
    /// cohort 價格表；未給時成本面不可判。定稿固定讀取 <out>/price-table.json。
    #[arg(long, value_name = "FILE")]
    price_table: Option<PathBuf>,
    /// 從 stdin 接收 host 提供的 ops.jsonl，供營運稽核使用。
    #[arg(long)]
    ops_stdin: bool,
}

/// 組裝完整 cohort 報表；`--finalize` 每次重新組裝（含 follow-up 讀回等待），再以 §7.2 定稿鎖判定。
pub(crate) fn run(
    args: &ReportArgs,
    config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .map_err(|_| CliError::Store)?;
    // Refuse a missing freeze, a non-trial audit target or a trial/inject checkout before the sole
    // write exception (follow-up refresh requests).
    let Some((active, _)) =
        load_active_measurement_freeze(&connection).map_err(|_| CliError::Store)?
    else {
        return Err(CliError::Input("REFUSED：缺少 active 量測凍結"));
    };
    if args.bypass_audit {
        bypass::check_target_ref(args.target_ref.as_deref(), &active)?;
    }
    // clap requires --out with --finalize.
    let out = args.out.as_deref().filter(|_| args.finalize);
    if let Some(out) = out {
        finalize::refuse_protected_checkout(out, &active)?;
    }
    // owner 身分來源（DaemonConfig.owner_git_identities，編排者已授權）尚未接上：傳 None，每列都
    // author_unverified（fail-closed）。git 讀取在快照交易外完成。
    let (signoff_records, signoff_author_gaps) = match &args.signoffs {
        Some(path) => {
            let records = signoffs::load_signoffs(path)?;
            signoffs::verify_authors(path, &records, None)
        }
        None => (Vec::new(), Vec::new()),
    };
    let started = Instant::now();
    follow_up::refresh(
        &connection,
        Path::new(&config.paths.state_db),
        args.forge_wait_secs,
        || started.elapsed(),
        std::thread::sleep,
    )?;
    // Fetch before the report snapshot: a pushed commit's merge intent is recorded before its CAS.
    let chain = if args.bypass_audit {
        Some(bypass::first_parent_chain(
            Path::new(&config.repo_dir),
            &connection,
            &active,
        )?)
    } else {
        None
    };
    let transaction = connection
        .unchecked_transaction()
        .map_err(|_| CliError::Store)?;
    let (freeze, installed_unix) = load_active_measurement_freeze(&transaction)
        .map_err(|_| CliError::Store)?
        .ok_or(CliError::Input("REFUSED：缺少 active 量測凍結"))?;
    // No prices means jobs remain unpriced in the store's normalized cost records.
    let unpriced = || PriceTableRecord {
        revision: String::new(),
        effective_date: String::new(),
        currency: "USD".into(),
        entries: Vec::new(),
    };
    let price_table = match (out, &args.price_table) {
        // 定稿固定讀 <out>/price-table.json；不符凍結由定稿鎖 (l) 阻擋，報表照常組裝。
        (Some(out), _) => inputs::load_price_table(&out.join("price-table.json"), &freeze)
            .unwrap_or_else(|_| unpriced()),
        (None, Some(path)) => inputs::load_price_table(path, &freeze)
            .map_err(|_| CliError::Input("REFUSED：價格表無法讀取或不符合凍結"))?,
        (None, None) => unpriced(),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CliError::Store)?
        .as_secs();
    let mut items = load_cohort_items(&transaction, &freeze, installed_unix, &price_table, now)
        .map_err(|_| CliError::Store)?;
    let summary = assemble::summarize_items(&mut items, &freeze);
    let groups = assemble::load_report_groups(
        &transaction,
        &freeze,
        installed_unix,
        &price_table,
        now,
        &items,
    )
    .map_err(|_| CliError::Store)?;
    let mut report = CohortReportView {
        freeze: freeze.freeze_digest,
        superseded_freezes: groups.superseded_freezes,
        superseded_cohorts: groups.superseded_cohorts,
        rc_build_ids: groups.rc_build_ids,
        build_cohorts: groups.build_cohorts,
        items,
        lanes: groups.lanes,
        issue_events: groups.issue_events,
        denominator: summary.denominator,
        merged: summary.merged,
        merged_first_claim: summary.merged_first_claim,
        interventions: summary.interventions,
        zero_intervention_milli: summary.zero_intervention_milli,
        unattributed_break_glass: Vec::new(),
        follow_up_issues: Vec::new(),
        unattributed_non_direct: 0,
        break_glass_events: 0,
        not_counted_ops: Vec::new(),
        signoff_gaps: Vec::new(),
        raw_wall_secs: summary.raw_wall_secs,
        adjusted_wall_secs: summary.adjusted_wall_secs,
        cost_micros: summary.cost_micros,
        control: Vec::new(),
        cost_ratio_milli: None,
        judgment_provider_cost_micros: 0,
        cost_ratio_with_judgment_milli: None,
        parallel_windows: Vec::new(),
        reservation_audit: Vec::new(),
        queue: Vec::new(),
        shadow: Vec::new(),
        model_evidence: Vec::new(),
        operator_audit: OperatorAuditVerdict::Missing,
        witness: Vec::new(),
        direct_rescue_violations: Vec::new(),
        break_glass_without_follow_up: Vec::new(),
        bypass: None,
        target_identity_mismatches: 0,
        restart_lost_jobs: 0,
        throttle_events: 0,
        suspended_secs_total: 0,
        finalizable: false,
        blockers: vec!["報表稽核與定稿尚未實作".into()],
    };
    follow_up::populate(
        &transaction,
        &freeze,
        config.forge.as_ref(),
        now,
        &mut report,
    )?;
    interventions::populate(&transaction, &freeze, &mut report)?;
    x3::populate(&transaction, &freeze, &mut report)?;
    signoffs::populate(
        &transaction,
        &freeze,
        &signoff_records,
        &signoff_author_gaps,
        &mut report,
    )?;
    report
        .blockers
        .extend(signoffs::pending_batch_line(&report));
    if let Some(chain) = &chain {
        report.bypass = Some(bypass::verdict(&transaction, chain.as_deref())?);
    }
    // follow-up 定稿快照與判定取自同一份快照。
    let follow_up_checks = match out {
        Some(_) => load_follow_up_issue_checks(&transaction).map_err(|_| CliError::Store)?,
        None => Vec::new(),
    };
    transaction.commit().map_err(|_| CliError::Store)?;
    // witness_check opens its own read transaction, so it runs once the cohort snapshot is closed.
    let retracted_lines = audit::populate(&connection, &mut report)?;
    if let Some(out) = out {
        report.blockers = finalize::lock_blockers(out, &freeze, &mut report, now);
        report.finalizable = report.blockers.is_empty();
        if !report.finalizable {
            return Err(finalize::refused(&report.blockers));
        }
        // report.md 先用純文字摘要（WP6-16 替換）。
        let text = format_text(
            &report,
            freeze.break_glass_readiness_threshold,
            &retracted_lines,
        )?;
        let files = output::write_evidence(out, &report, &follow_up_checks, &text)
            .map_err(|lines| finalize::refused(&lines))?;
        return Ok(format!("定稿完成：manifest.json 列 {files} 個檔"));
    }
    if args.format == "json" {
        // Serialize the struct directly to retain CohortReportView's declared field order.
        serde_json::to_string_pretty(&report).map_err(|_| CliError::Store)
    } else {
        format_text(
            &report,
            freeze.break_glass_readiness_threshold,
            &retracted_lines,
        )
    }
}

fn format_text(
    report: &CohortReportView,
    readiness_threshold: u32,
    retracted_lines: &[String],
) -> Result<String, CliError> {
    let mut text = format!(
        "cohort 分母：{}，merged：{}，首張 claim merged：{}，零介入率（千分比）：{}\n",
        report.denominator,
        report.merged,
        report.merged_first_claim,
        report.zero_intervention_milli
    );
    for item in &report.items {
        text.push_str(&serde_json::to_string(item).map_err(|_| CliError::Store)?);
        text.push('\n');
    }
    if let Some(line) = signoffs::text_line(report) {
        text.push_str(&line);
        text.push('\n');
    }
    for row in &report.follow_up_issues {
        text.push_str("follow-up issue：");
        text.push_str(&serde_json::to_string(row).map_err(|_| CliError::Store)?);
        text.push('\n');
    }
    for (label, stats) in [
        ("介入", &report.interventions),
        ("raw wall（秒）", &report.raw_wall_secs),
        ("adjusted wall（秒）", &report.adjusted_wall_secs),
        ("成本（micros）", &report.cost_micros),
    ] {
        text.push_str(&format_statistic(label, stats));
        text.push('\n');
    }
    for verdict in &report.witness {
        text.push_str("witness：");
        text.push_str(&serde_json::to_string(verdict).map_err(|_| CliError::Store)?);
        text.push('\n');
    }
    for line in retracted_lines {
        text.push_str(line);
        text.push('\n');
    }
    if let Some(line) = interventions::readiness_line(report, readiness_threshold) {
        text.push_str(&line);
        text.push('\n');
    }
    text.push_str(&x3::text_line(
        report.target_identity_mismatches,
        report.restart_lost_jobs,
    ));
    text.push('\n');
    if let Some(verdict) = &report.bypass {
        text.push_str(&bypass::text_line(verdict));
        text.push('\n');
    }
    text.push_str(&report.blockers.join("；"));
    Ok(text)
}

fn format_statistic(label: &str, stats: &StatSummaryView) -> String {
    if stats.n == 0 {
        format!("{label}：無資料")
    } else {
        format!(
            "{label}：n={}，平均 {}.{:03}，最差 {}",
            stats.n,
            stats.mean_milli / 1000,
            stats.mean_milli % 1000,
            stats.max
        )
    }
}

#[cfg(test)]
mod tests {
    use clap::{error::ErrorKind, CommandFactory, Parser};

    use super::super::M5Command;

    #[derive(Debug, Parser)]
    #[command(name = "thala")]
    struct ReportCli {
        #[command(subcommand)]
        command: M5Command,
    }

    /// F-RPT4：接受任何排除或篩選旗標都會破壞 cohort 的完整分母。
    #[test]
    fn x2_report_has_no_exclusion_parameter() {
        for flag in ["--exclude", "--only", "--claim", "--since"] {
            let error = ReportCli::try_parse_from(["thala", "report", "--cohort", flag, "x"])
                .expect_err("report 不得接受排除或篩選參數");
            assert_eq!(error.kind(), ErrorKind::UnknownArgument, "{flag}: {error}");
        }

        assert!(ReportCli::try_parse_from(["thala", "report", "--cohort", "--finalize"]).is_err());
        assert!(ReportCli::try_parse_from(["thala", "report", "--finalize"]).is_err());
        assert!(
            ReportCli::try_parse_from(["thala", "report", "--cohort", "--format", "json"]).is_ok()
        );
    }

    #[test]
    fn report_requires_exactly_one_mode_and_finalize_output() {
        for arguments in [
            vec!["thala", "report"],
            vec![
                "thala",
                "report",
                "--cohort",
                "--finalize",
                "--out",
                "evidence",
            ],
            vec!["thala", "report", "--finalize"],
            vec!["thala", "report", "--cohort", "--out", "evidence"],
        ] {
            assert!(
                ReportCli::try_parse_from(arguments.clone()).is_err(),
                "{arguments:?}"
            );
        }
        assert!(
            ReportCli::try_parse_from(["thala", "report", "--finalize", "--out", "evidence"])
                .is_ok()
        );
    }

    #[test]
    fn report_validates_format_target_ref_and_wait_seconds() {
        for arguments in [
            vec!["thala", "report", "--cohort", "--format", "yaml"],
            vec!["thala", "report", "--cohort", "--target-ref", "m5-trial"],
            vec![
                "thala",
                "report",
                "--cohort",
                "--forge-wait-secs",
                "invalid",
            ],
            vec!["thala", "report", "--cohort", "--forge-wait-secs", "-1"],
        ] {
            assert!(
                ReportCli::try_parse_from(arguments.clone()).is_err(),
                "{arguments:?}"
            );
        }
        assert!(ReportCli::try_parse_from([
            "thala",
            "report",
            "--cohort",
            "--format",
            "text",
            "--control-group",
            "control",
            "--signoffs",
            "signoffs.json",
            "--host-egress",
            "egress",
            "--bypass-audit",
            "--target-ref",
            "m5-trial",
            "--forge-wait-secs",
            "0",
            "--price-table",
            "price-table.json",
            "--ops-stdin"
        ])
        .is_ok());
    }

    #[test]
    fn report_defaults_to_text_and_120_seconds() {
        let matches = ReportCli::command()
            .try_get_matches_from(["thala", "report", "--cohort"])
            .unwrap();
        let report = matches.subcommand_matches("report").unwrap();
        assert_eq!(report.get_one::<String>("format").unwrap(), "text");
        assert_eq!(report.get_one::<u64>("forge_wait_secs"), Some(&120));
    }

    #[test]
    fn report_is_visible_in_help() {
        let help = ReportCli::command().render_help().to_string();
        assert!(help
            .lines()
            .any(|line| line.trim_start().starts_with("report ")));
        assert!(!help.contains("試跑報表與定稿（尚未實作）"));
    }

    #[test]
    fn m5_report_follow_up_has_no_credential_or_process_access() {
        let source = include_str!("report/follow_up.rs");
        for forbidden in ["read_token", "GhCli", "Command::new"] {
            assert!(
                !source.contains(forbidden),
                "follow-up module contains {forbidden}"
            );
        }
    }
}
