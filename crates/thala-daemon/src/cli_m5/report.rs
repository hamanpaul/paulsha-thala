//! M5 試跑報表與定稿的 CLI（規格 §4.14、§7）。

mod appendix;
mod assemble;
mod audit;
mod bypass;
mod evidence_draft;
/// WP6-14：定稿鎖的報表外事實（整合測試需從 crate 外呼叫）。
pub mod finalize;
mod follow_up;
mod interventions;
/// WP6-15：定稿輸出目錄、manifest 與輸出秘密掃描（整合測試需從 crate 外呼叫）。
pub mod output;
mod render;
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

use thala_domain::measurement::{CohortReportView, PriceTableRecord};
use thala_store::facts::{
    load_active_measurement_freeze, load_cohort_items, load_follow_up_issue_checks,
    load_model_evidence, load_parallel_windows, load_queue_telemetry, load_reservation_audit,
    load_shadow_audit,
};

use crate::cli::CliError;
use crate::config::DaemonConfig;

/// `thala report` 的參數；cohort 與定稿必須恰選一個，不提供排除或篩選入口。
#[derive(Debug, clap::Args)]
#[command(group(clap::ArgGroup::new("report_mode").required(true).args(["cohort", "finalize", "evidence_draft"])))]
pub(crate) struct ReportArgs {
    /// 產生完整 cohort 報表。
    #[arg(long)]
    cohort: bool,
    /// 檢查定稿鎖並輸出 evidence。
    #[arg(long)]
    finalize: bool,
    /// 由試跑事實彙整 uid-recheck.json 與 egress/summary.json 草稿（不覆寫既有檔）。
    #[arg(long)]
    evidence_draft: bool,
    /// 報表輸出格式。
    #[arg(long, value_parser = ["json", "text"], default_value = "text")]
    format: String,
    /// 對照組資料目錄。
    #[arg(long, value_name = "DIR", conflicts_with = "finalize")]
    control_group: Option<PathBuf>,
    /// owner 簽註檔。
    #[arg(long, value_name = "FILE")]
    signoffs: Option<PathBuf>,
    /// host 外連 evidence 目錄；--evidence-draft 必填。
    #[arg(long, value_name = "DIR", required_if_eq("evidence_draft", "true"))]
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
    /// evidence 目錄；只搭配 --finalize 或 --evidence-draft 且必填。
    #[arg(
        long,
        value_name = "DIR",
        conflicts_with = "cohort",
        required_if_eq_any([("finalize", "true"), ("evidence_draft", "true")])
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
    // M5 試跑使用單一凍結目標和 forge。任何讀回請求或 Git 稽核之前先拒絕清單設定。
    if !config.repos.is_empty() {
        return Err(CliError::Rejected("M5 試跑報表需要單一 repo"));
    }
    let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .map_err(|_| CliError::Store)?;
    // Refuse a missing freeze, a non-trial audit target or a trial/inject checkout before the sole
    // write exception (follow-up refresh requests).
    let Some((active, installed_at)) =
        load_active_measurement_freeze(&connection).map_err(|_| CliError::Store)?
    else {
        if args.evidence_draft {
            return Err(finalize::refused(&["缺少 active 量測凍結".to_owned()]));
        }
        return Err(CliError::Input("REFUSED：缺少 active 量測凍結"));
    };
    if args.evidence_draft {
        return evidence_draft::run(
            &connection,
            &active,
            installed_at,
            args.out.as_deref(),
            args.host_egress.as_deref(),
            config,
        );
    }
    if args.bypass_audit {
        bypass::check_target_ref(args.target_ref.as_deref(), &active)?;
    }
    // clap requires --out with --finalize.
    let out = args.out.as_deref().filter(|_| args.finalize);
    if let Some(out) = out {
        finalize::refuse_protected_checkout(out, &active)?;
    }
    // 空清單仍 fail-closed：每列 author_unverified。git 讀取在快照交易外完成。
    let (signoff_records, signoff_author_gaps) = match &args.signoffs {
        Some(path) => {
            let records = signoffs::load_signoffs(path)?;
            let owner_identities = (!config.owner_git_identities.is_empty())
                .then_some(config.owner_git_identities.as_slice());
            signoffs::verify_authors(path, &records, owner_identities)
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
    // Read the host-supplied local ref before the report snapshot.
    let chain = if args.bypass_audit {
        Some(bypass::first_parent_chain(
            Path::new(&config.repo_dir),
            &active,
            args.target_ref
                .as_deref()
                .ok_or(CliError::Input("--bypass-audit 必須搭配 --target-ref"))?,
        )?)
    } else {
        None
    };
    // Read host input once before opening the report snapshot; without --ops-stdin it remains Missing.
    let ops_input = if args.ops_stdin {
        let stdin = std::io::stdin();
        Some(audit::parse_ops_input(true, stdin.lock()))
    } else {
        None
    };
    let transaction = connection
        .unchecked_transaction()
        .map_err(|_| CliError::Store)?;
    let (freeze, installed_unix) = load_active_measurement_freeze(&transaction)
        .map_err(|_| CliError::Store)?
        .ok_or(CliError::Input("REFUSED：缺少 active 量測凍結"))?;
    let judgment_provider_cost_micros =
        thala_store::facts::judgment_provider_cost_for_freeze(&transaction, &freeze.freeze_digest)
            .map_err(|_| CliError::Store)?;
    let missing_ops_input = Err(crate::cli_m5::ops::OpsLoadError::Missing);
    let operator_audit = audit::audit_operator_actions(
        ops_input.as_ref().unwrap_or(&missing_ops_input),
        &transaction,
    )?;
    let (mut receipt_witness, receipts_outside_window) = match ops_input.as_ref() {
        Some(Ok(actions)) => audit::receipt_findings_scoped(actions, &transaction)?,
        _ => (Vec::new(), 0),
    };
    let idle_ops = operator_audit.idle_ops.clone();
    // No prices means jobs remain unpriced in the store's normalized cost records.
    let unpriced = || PriceTableRecord {
        revision: String::new(),
        effective_date: String::new(),
        currency: "USD".into(),
        entries: Vec::new(),
    };
    let mut price_table_available = false;
    let price_table = match (out, &args.price_table) {
        // 定稿固定讀 <out>/price-table.json；不符凍結由定稿鎖 (l) 阻擋，報表照常組裝。
        (Some(out), _) => match inputs::load_price_table(&out.join("price-table.json"), &freeze) {
            Ok(table) => {
                price_table_available = true;
                table
            }
            Err(_) => unpriced(),
        },
        (None, Some(path)) => {
            let table = inputs::load_price_table(path, &freeze)
                .map_err(|_| CliError::Input("REFUSED：價格表無法讀取或不符合凍結"))?;
            price_table_available = true;
            table
        }
        (None, None) => unpriced(),
    };
    let control_price_table = price_table_available.then_some(&price_table);
    let control_samples = if let Some(out) = out {
        let control_dir = out.join("control-group");
        if control_dir.is_dir() {
            inputs::load_finalize_control_samples(
                &control_dir,
                &freeze,
                control_price_table,
                &config.api_profiles,
            )
        } else {
            Vec::new()
        }
    } else if let Some(control_dir) = args.control_group.as_deref() {
        inputs::load_control_samples(
            control_dir,
            &freeze,
            control_price_table,
            &config.api_profiles,
        )
        .map_err(|_| CliError::Input("REFUSED：對照組無法讀取或不符合凍結"))?
    } else {
        Vec::new()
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
    let mut parallel_windows =
        load_parallel_windows(&transaction, &freeze, now).map_err(|_| CliError::Store)?;
    parallel_windows.sort_by(|left, right| {
        (&left.repo, left.start_unix, left.end_unix).cmp(&(
            &right.repo,
            right.start_unix,
            right.end_unix,
        ))
    });
    let mut reservation_audit =
        load_reservation_audit(&transaction, now).map_err(|_| CliError::Store)?;
    reservation_audit.sort_by(|left, right| left.scope.cmp(&right.scope));
    let global_queue = load_queue_telemetry(&transaction).map_err(|_| CliError::Store)?;
    let queue =
        thala_store::facts::load_queue_telemetry_for_freeze(&transaction, &freeze.freeze_digest)
            .map_err(|_| CliError::Store)?;
    let current_shadow =
        thala_store::facts::load_shadow_audit_for_freeze(&transaction, &freeze.freeze_digest)
            .map_err(|_| CliError::Store)?;
    let global_cost = thala_store::facts::judgment_provider_cost_total(&transaction)
        .map_err(|_| CliError::Store)?;
    let scope_text = format!("\n### 本凍結 X8 與全庫診斷\n本凍結 shadow：{}\n全庫 queue={global_queue:?}\n全庫 JEV cost_micros={global_cost}；report.shadow 的全庫 pending 安全鎖維持。\n", serde_json::to_string(&current_shadow).map_err(|_| CliError::Store)?);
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
        not_counted_auto_ops: Vec::new(),
        signoff_gaps: Vec::new(),
        raw_wall_secs: summary.raw_wall_secs,
        adjusted_wall_secs: summary.adjusted_wall_secs,
        cost_micros: summary.cost_micros,
        control: control_samples
            .iter()
            .map(|(sample, _)| sample.clone())
            .collect(),
        cost_ratio_milli: None,
        judgment_provider_cost_micros,
        cost_ratio_with_judgment_milli: None,
        historical_parallel_windows: thala_store::facts::load_historical_parallel_windows(
            &transaction,
            &freeze,
            now,
        )
        .map_err(|_| CliError::Store)?,
        parallel_windows,
        reservation_audit,
        queue,
        shadow: load_shadow_audit(&transaction).map_err(|_| CliError::Store)?,
        model_evidence: load_model_evidence(&transaction).map_err(|_| CliError::Store)?,
        operator_audit: operator_audit.verdict,
        witness: Vec::new(),
        direct_rescue_violations: Vec::new(),
        break_glass_without_follow_up: Vec::new(),
        bypass: None,
        target_identity_mismatches: 0,
        restart_lost_jobs: 0,
        throttle_events: 0,
        suspended_secs_total: 0,
        finalizable: false,
        blockers: Vec::new(),
    };
    report.not_counted_auto_ops = operator_audit.not_counted_auto_ops;
    report.not_counted_ops = operator_audit.not_counted_ops;
    follow_up::populate(
        &transaction,
        &freeze,
        config.forge.as_ref(),
        now,
        &mut report,
    )?;
    interventions::populate(&transaction, &freeze, &mut report)?;
    x3::populate(&transaction, &freeze, &mut report)?;
    let side_metrics =
        appendix::populate(&transaction, &freeze, installed_unix, now, out, &mut report);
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
    // `populate` owns WP6's existing witness projection; append host receipt findings afterward so it cannot erase them.
    report.witness.append(&mut receipt_witness);
    report
        .witness
        .sort_by_cached_key(|verdict| format!("{verdict:?}"));
    report.witness.dedup();
    let x7 = x7::x7_summary(
        &report.items,
        &control_samples,
        &freeze,
        report.judgment_provider_cost_micros,
    );
    report.cost_ratio_milli = x7.cost_ratio_milli;
    report.cost_ratio_with_judgment_milli = x7.cost_ratio_with_judgment_milli;
    if let Some(out) = out {
        let (blockers, egress_disclosures) = finalize::lock_blockers_and_disclosures(
            out,
            &freeze,
            &mut report,
            now,
            &connection,
            args.host_egress.as_deref(),
            &finalize::EgressServiceRecord {
                service_uids: &config.service_uid_set(),
                judgment_uid: config.egress_judgment_uid(),
            },
        );
        report.blockers = blockers;
        report.finalizable = report.blockers.is_empty();
        if !report.finalizable {
            return Err(finalize::refused(&report.blockers));
        }
        let mut text = append_operator_audit_text(
            render::render_markdown(&report, &x7, &freeze, &retracted_lines),
            &report,
            &idle_ops,
            receipts_outside_window,
        );
        // R84（M5 出關整合修正包 P8a）：模型外連不擋定稿，但必須在定稿報表揭露。
        text.push('\n');
        text.push_str(&finalize::render_egress_disclosure_text(
            &egress_disclosures,
        ));
        text.push('\n');
        let text = appendix::append(text + &scope_text, &side_metrics);
        let files = output::write_evidence(out, &report, &follow_up_checks, &text)
            .map_err(|lines| finalize::refused(&lines))?;
        return Ok(format!("定稿完成：manifest.json 列 {files} 個檔"));
    }
    if args.format == "json" {
        // Preserve the strict CohortReportView contract; scopes remain in inspect and text.
        serde_json::to_string_pretty(&report).map_err(|_| CliError::Store)
    } else {
        let text = append_operator_audit_text(
            render::render_markdown(&report, &x7, &freeze, &retracted_lines),
            &report,
            &idle_ops,
            receipts_outside_window,
        );
        Ok(appendix::append(text + &scope_text, &side_metrics))
    }
}

fn append_operator_audit_text(
    mut markdown: String,
    report: &CohortReportView,
    idle_ops: &[crate::cli_m5::ops::IdleOp],
    receipts_outside_window: usize,
) -> String {
    markdown.push_str("\n\n");
    markdown.push_str(&audit::render_ops_text(
        &report.not_counted_auto_ops,
        idle_ops,
    ));
    markdown.push_str("\n\n");
    markdown.push_str(&audit::render_receipt_scope_text(receipts_outside_window));
    markdown.push('\n');
    markdown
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
    fn report_finalize_cannot_override_snapshot_control_group() {
        assert!(ReportCli::try_parse_from([
            "thala",
            "report",
            "--finalize",
            "--out",
            "evidence",
            "--control-group",
            "external-control"
        ])
        .is_err());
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
