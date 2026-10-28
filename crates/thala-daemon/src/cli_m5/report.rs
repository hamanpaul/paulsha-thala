//! M5 試跑報表與定稿的 CLI（規格 §4.14、§7）。

// WP6-2 provides this parser before the later report assembly connects it.
#[allow(dead_code)]
mod inputs;

// WP6-4 verifies the harness event evidence before report assembly consumes it.
#[allow(dead_code)]
mod usage;

use std::collections::BTreeMap;
use std::path::PathBuf;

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

/// 報表內容與 store 讀取由後續子任務接上；目前所有已解析參數皆回退出碼 2。
pub(crate) fn run(
    _args: &ReportArgs,
    _config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    Err(CliError::Input(super::NOT_IMPLEMENTED))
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
}
