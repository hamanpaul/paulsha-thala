//! `thala scheduling validate|show|history|apply|deactivate|daily`（設計 `docs/m6-design/wp-b0-dynamic-scheduling.md` §3.4）。
//!
//! validate、show、history 不寫入 DB；apply 先做全部驗證，通過後才開寫入連線。
//! 本命令只提供操作入口，不自動啟用策略，也不讀 `DaemonConfig.scheduling_policy`。

use std::fs;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use serde::Serialize;
use serde_json::{json, Value};
use thala_domain::ids::{NonEmptyString, Seq};
use thala_domain::scheduling::{ProfileNameKind, SchedulingEventOutcome, SchedulingPolicyRecord};
use thala_store::connection::StoreError;

use crate::agents::{adapter_supported_models, dispatch_disabled_harnesses};
use crate::cli::CliError;
use crate::config::DaemonConfig;

#[derive(Debug, Args)]
pub(crate) struct SchedulingArgs {
    #[command(subcommand)]
    command: SchedulingCommand,
}

#[derive(Debug, Args, Default)]
struct Output {
    #[arg(long, conflicts_with = "text", help = "輸出 JSON（預設）")]
    json: bool,
    #[arg(long, conflicts_with = "json", help = "輸出固定文字")]
    text: bool,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum ProfileArg {
    Fast,
    Balanced,
    Stable,
}

#[derive(Debug, Subcommand)]
enum SchedulingCommand {
    #[command(about = "查詢每日調度彙整")]
    Daily {
        #[arg(long)]
        date: String,
        #[arg(long, default_value = "+08:00", allow_hyphen_values = true)]
        utc_offset: String,
        #[arg(long)]
        as_of_seq: Option<u64>,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "驗證策略檔並與目前設定交叉驗證（不開資料庫）")]
    Validate {
        #[arg(long, help = "策略 JSON 檔")]
        file: PathBuf,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "顯示目前啟用的策略")]
    Show {
        #[command(flatten)]
        output: Output,
    },
    #[command(
        about = "查詢模型表現統計",
        long_about = "依模型唯讀彙整已啟動 attempt，排除本機 gate。planner_progress、builder_progress、reviewer_progress 的 denominator 是已有結果的 attempt，missing 是未有結果者；numerator 分別是 completed 且 applied 的 planner、有已接受 candidate 的 builder、有已接受 evidence 的 reviewer。first_gate_pass 以已接受的 builder candidate 為單位，denominator 是至少有一筆已接受 gate evidence 的 candidate，numerator 是各 gate_identity 第一筆均為 pass 者，missing 是沒有 gate evidence 者。review_findings 的 denominator 是至少有一筆已接受 reviewer evidence 的 candidate，numerator 是各審查 stage 第一筆 evidence 的 findings 數之和，missing 是沒有 reviewer evidence 者。只計 candidate 或 ship_candidate 的 evidence，後者歸來源 candidate；第一筆依 accepted_seq 判定。denominator 為 0 表示沒有資料，不是 0%。"
    )]
    Performance {
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "由新到舊列出策略版本與調度事件")]
    History {
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..), help = "各列表最多筆數")]
        limit: u32,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "驗證後記錄策略版本並切換啟用")]
    Apply {
        #[arg(long, help = "策略 JSON 檔")]
        file: PathBuf,
        #[arg(long, value_enum, help = "啟用的 profile")]
        profile: ProfileArg,
        #[arg(long, help = "預期的目前啟用序號，或 none")]
        expected_active_seq: String,
        #[arg(long, help = "切換原因")]
        reason: String,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "停用目前啟用的策略，回到沒有策略的行為")]
    Deactivate {
        #[arg(long, help = "預期的目前狀態序號（show 的 state_seq）")]
        expected_active_seq: u64,
        #[arg(long, help = "停用原因")]
        reason: String,
        #[command(flatten)]
        output: Output,
    },
}

pub(super) fn run(args: &SchedulingArgs, config: &DaemonConfig) -> Result<String, CliError> {
    match &args.command {
        SchedulingCommand::Daily {
            date,
            utc_offset,
            as_of_seq,
            output,
        } => super::daily::run(config, date, utc_offset, *as_of_seq, output.text),
        SchedulingCommand::Validate { file, output } => validate(config, file, output.text),
        SchedulingCommand::Show { output } => show(config, output.text),
        SchedulingCommand::Performance { output } => {
            super::scheduling_performance::run(config, output.text)
        }
        SchedulingCommand::History { limit, output } => history(config, *limit, output.text),
        SchedulingCommand::Apply {
            file,
            profile,
            expected_active_seq,
            reason,
            output,
        } => apply(
            config,
            file,
            *profile,
            expected_active_seq,
            reason,
            output.text,
        ),
        SchedulingCommand::Deactivate {
            expected_active_seq,
            reason,
            output,
        } => deactivate(config, Seq(*expected_active_seq), reason, output.text),
    }
}

/// 一筆驗證結果：欄位路徑與說明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Finding {
    path: String,
    message: String,
}

fn finding(path: impl Into<String>, message: impl Into<String>) -> Finding {
    Finding {
        path: path.into(),
        message: message.into(),
    }
}

/// 交叉驗證結果：`issues` 使策略不可用，`warnings` 只提醒。
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct CrossReport {
    pub(super) issues: Vec<Finding>,
    pub(super) warnings: Vec<Finding>,
}

fn harness_name(harness: thala_domain::agent::HarnessKind) -> String {
    serde_json::to_value(harness)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// 策略與目前設定的交叉驗證（純函式，validate 與 apply 共用）。
pub(super) fn cross_validate(
    policy: &SchedulingPolicyRecord,
    config: &DaemonConfig,
) -> CrossReport {
    let mut report = CrossReport::default();
    let supported = adapter_supported_models(&config.harness_tables);
    let disabled = dispatch_disabled_harnesses(&config.harness_tables);
    for (index, record) in policy.models.iter().enumerate() {
        let model = &record.agent_model;
        let path = format!("models[{index}].agent_model");
        let by_profile = model.harness == "pi"
            && config
                .api_profiles
                .iter()
                .any(|profile| profile.models.contains(&model.model));
        if !supported.contains(model) && !by_profile {
            report.issues.push(finding(
                path.clone(),
                format!(
                    "模型 {}/{} 未列在 harness_tables 對應 harness 的 models",
                    model.harness, model.model
                ),
            ));
        } else if disabled.contains(&model.harness) {
            report.warnings.push(finding(
                path,
                format!("harness {} 目前 dispatch_enabled=false", model.harness),
            ));
        }
        if let Some(tiers) = &config.capability_tiers {
            match tiers.entries.iter().find(|e| &e.agent_model == model) {
                None => report.issues.push(finding(
                    format!("models[{index}].tier"),
                    format!(
                        "capability_tiers 沒有模型 {}/{}",
                        model.harness, model.model
                    ),
                )),
                Some(entry) if entry.tier != record.tier => report.issues.push(finding(
                    format!("models[{index}].tier"),
                    format!(
                        "策略 tier 與 capability_tiers 不同（策略 {:?}，設定 {:?}）",
                        record.tier, entry.tier
                    ),
                )),
                Some(_) => {}
            }
        }
    }
    let harnesses: Vec<String> = config
        .harness_tables
        .iter()
        .map(|table| harness_name(table.harness))
        .collect();
    for name in policy.subscriptions.keys() {
        if !harnesses.contains(name) {
            report.issues.push(finding(
                format!("subscriptions.{name}"),
                format!("{name} 不是 harness_tables 中的 harness"),
            ));
        }
    }
    report
}

pub(super) fn open_read(
    config: &DaemonConfig,
) -> Result<thala_store::connection::StoreConnectionReceipt, CliError> {
    thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .map_err(|_| CliError::Store)
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// 讀檔並解析；JSON 格式錯誤只有一筆（路徑 `$`），否則回傳策略與全部內容問題。
fn read_policy(path: &Path) -> Result<(Option<SchedulingPolicyRecord>, Vec<Finding>), CliError> {
    let text = fs::read_to_string(path).map_err(|_| CliError::Input("輸入檔案無法讀取"))?;
    match serde_json::from_str::<SchedulingPolicyRecord>(&text) {
        Err(e) => Ok((None, vec![finding("$", format!("調度策略解析失敗：{e}"))])),
        Ok(policy) => {
            let issues = content_issues(&policy);
            Ok((Some(policy), issues))
        }
    }
}

/// 內容驗證：逐欄位列出問題；其餘規則交給 `validate`，只在上列沒有發現時補一筆（路徑 `$`）。
fn content_issues(policy: &SchedulingPolicyRecord) -> Vec<Finding> {
    use std::collections::BTreeSet;
    let mut issues = Vec::new();
    if policy.schema_version != thala_domain::scheduling::SCHEDULING_SCHEMA_VERSION {
        issues.push(finding("schema_version", "schema_version 不支援"));
    }
    if policy.revision.trim().is_empty() {
        issues.push(finding("revision", "revision 不得為空"));
    }
    if policy.models.is_empty() {
        issues.push(finding("models", "models 不得為空"));
    }
    let mut seen = BTreeSet::new();
    for (i, m) in policy.models.iter().enumerate() {
        let model = &m.agent_model;
        if model.harness.trim().is_empty() || model.model.trim().is_empty() {
            issues.push(finding(
                format!("models[{i}].agent_model"),
                "harness 與 model 不得為空",
            ));
        } else if !seen.insert(model) {
            issues.push(finding(
                format!("models[{i}].agent_model"),
                format!("模型重複：{}/{}", model.harness, model.model),
            ));
        }
        if m.evidence_revision.trim().is_empty() {
            issues.push(finding(
                format!("models[{i}].evidence_revision"),
                "缺少能力證據版本",
            ));
        }
        if m.personas.is_empty() {
            issues.push(finding(format!("models[{i}].personas"), "未指定角色"));
        } else if m.personas.iter().collect::<BTreeSet<_>>().len() != m.personas.len() {
            issues.push(finding(format!("models[{i}].personas"), "角色重複"));
        }
    }
    let r = &policy.role_min_tier;
    if r.planner < thala_domain::scheduling::PLANNER_FLOOR {
        issues.push(finding(
            "role_min_tier.planner",
            "planner 最低 tier 不得低於 tier3（owner 裁決）",
        ));
    }
    if r.builder < thala_domain::scheduling::BUILDER_FLOOR {
        issues.push(finding(
            "role_min_tier.builder",
            "builder 最低 tier 不得低於 tier1（owner 裁決）",
        ));
    }
    if r.reviewer <= r.builder {
        issues.push(finding(
            "role_min_tier.reviewer",
            "reviewer 最低 tier 必須嚴格高於 builder",
        ));
    }
    for (name, p) in [
        ("fast", &policy.profiles.fast),
        ("balanced", &policy.profiles.balanced),
        ("stable", &policy.profiles.stable),
    ] {
        for (role, order) in [
            ("planner", &p.tier_order_per_role.planner),
            ("builder", &p.tier_order_per_role.builder),
            ("reviewer", &p.tier_order_per_role.reviewer),
        ] {
            let at = format!("profiles.{name}.tier_order_per_role.{role}");
            if order.is_empty() {
                issues.push(finding(at, "tier 順序不得為空"));
            } else if order.iter().collect::<BTreeSet<_>>().len() != order.len() {
                issues.push(finding(at, "tier 順序有重複"));
            }
        }
    }
    for (name, s) in &policy.subscriptions {
        if name.trim().is_empty() {
            issues.push(finding("subscriptions", "訂閱名稱不得為空"));
        }
        if s.max_used_pct.is_some_and(|p| p == 0 || p > 100) {
            issues.push(finding(
                format!("subscriptions.{name}.max_used_pct"),
                "須在 1..=100",
            ));
        }
        for (j, rule) in s.concurrency_rules.iter().enumerate() {
            let at = format!("subscriptions.{name}.concurrency_rules[{j}]");
            if rule.slots == 0 {
                issues.push(finding(format!("{at}.slots"), "並行格數須大於 0"));
            }
            if rule.remaining_gte_pct.is_some_and(|p| p > 100) {
                issues.push(finding(format!("{at}.remaining_gte_pct"), "不得大於 100"));
            }
            if rule.remaining_gte_pct.is_none() && rule.expires_within_secs.is_none() {
                issues.push(finding(at, "至少要有一個條件"));
            }
        }
    }
    if issues.is_empty() {
        if let Err(e) = policy.validate() {
            issues.push(finding("$", e.to_string()));
        }
    }
    issues
}

pub(super) fn render(value: &Value, text: bool) -> Result<String, CliError> {
    if !text {
        return serde_json::to_string_pretty(value).map_err(|_| CliError::Io);
    }
    let mut lines = Vec::new();
    flatten("", value, &mut lines);
    Ok(lines.join("\n"))
}

fn flatten(prefix: &str, value: &Value, lines: &mut Vec<String>) {
    match value {
        Value::Object(map) => map.iter().for_each(|(k, v)| {
            let key = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            flatten(&key, v, lines);
        }),
        Value::Array(items) => items.iter().enumerate().for_each(|(i, v)| {
            flatten(&format!("{prefix}[{i}]"), v, lines);
        }),
        Value::String(s) => lines.push(format!("{prefix}={s}")),
        other => lines.push(format!("{prefix}={other}")),
    }
}

/// 驗證檔案：回傳策略，或帶全部問題的拒絕（退出碼 3；JSON 內容印在 stderr）。
fn validated(
    config: &DaemonConfig,
    file: &Path,
    text: bool,
) -> Result<(SchedulingPolicyRecord, Vec<Finding>), CliError> {
    let (policy, mut issues) = read_policy(file)?;
    let mut warnings = vec![];
    if let Some(policy) = &policy {
        let report = cross_validate(policy, config);
        issues.extend(report.issues);
        warnings = report.warnings;
    }
    match policy {
        Some(policy) if issues.is_empty() => Ok((policy, warnings)),
        _ => {
            let body = json!({"valid": false, "issues": issues, "warnings": warnings});
            Err(CliError::ConfigRejected(render(&body, text)?))
        }
    }
}

fn validate(config: &DaemonConfig, file: &Path, text: bool) -> Result<String, CliError> {
    let (policy, warnings) = validated(config, file, text)?;
    render(
        &json!({
            "valid": true,
            "revision": policy.revision,
            "policy_digest": policy.digest().to_string(),
            "issues": [],
            "warnings": warnings,
        }),
        text,
    )
}

fn seq_value(seq: Option<Seq>) -> Value {
    seq.map_or(Value::Null, |s| json!(s.0))
}

fn show(config: &DaemonConfig, text: bool) -> Result<String, CliError> {
    let connection = open_read(config)?;
    let (active, state_seq) =
        thala_store::facts::load_scheduling_snapshot(&connection).map_err(|_| CliError::Store)?;
    let active = active.map_or(Value::Null, |a| {
        json!({
            "revision": a.version.revision,
            "policy_digest": a.version.policy_digest.to_string(),
            "profile": a.profile,
            "activated_seq": a.activated_seq.0,
            "previous_activated_seq": seq_value(a.previous_activated_seq),
            "reason": a.reason.as_str(),
        })
    });
    render(
        &json!({ "active": active, "state_seq": seq_value(state_seq) }),
        text,
    )
}

fn history(config: &DaemonConfig, limit: u32, text: bool) -> Result<String, CliError> {
    let connection = open_read(config)?;
    let limit = limit as usize;
    let mut versions = thala_store::facts::load_scheduling_policy_versions(&connection)
        .map_err(|_| CliError::Store)?;
    versions.reverse();
    let versions: Vec<Value> = versions
        .into_iter()
        .take(limit)
        .map(|v| {
            json!({
                "revision": v.revision,
                "policy_digest": v.policy_digest.to_string(),
                "recorded_unix": v.recorded_unix,
            })
        })
        .collect();
    let mut events = thala_store::facts::load_scheduling_events(&connection, None, None)
        .map_err(|_| CliError::Store)?;
    events.reverse();
    let events: Vec<Value> = events
        .into_iter()
        .take(limit)
        .map(|e| {
            let i = e.intent;
            json!({
                "kind": i.kind,
                "recorded_seq": e.recorded_seq.0,
                "recorded_unix": e.recorded_unix,
                "reason": i.reason.as_str(),
                "claim": i.claim,
                "job": i.job,
                "successor": i.successor,
                "policy_digest": i.policy_digest.map(|d| d.to_string()),
                "profile": i.profile,
                "authorization_version": i.authorization_version,
                "detail": i.detail,
            })
        })
        .collect();
    render(
        &json!({"policy_versions": versions, "events": events}),
        text,
    )
}

fn parse_expected(value: &str) -> Result<Option<Seq>, CliError> {
    if value == "none" {
        return Ok(None);
    }
    value
        .parse::<u64>()
        .map(|n| Some(Seq(n)))
        .map_err(|_| CliError::Input("--expected-active-seq 必須是序號或 none"))
}

fn store_error(error: StoreError, config: &DaemonConfig, text: bool) -> CliError {
    let rejected = |message: String, current: Option<String>| {
        let mut body = json!({"applied": false, "error": message});
        if let Some(current) = current {
            body["current_active_seq"] = json!(current);
        }
        match render(&body, text) {
            Ok(out) => CliError::ConfigRejected(out),
            Err(e) => e,
        }
    };
    match error {
        StoreError::ReleaseSwitchInProgress => rejected("維護中".into(), None),
        StoreError::InvalidData(message) if message.starts_with("REFUSED") => {
            let current = open_read(config)
                .ok()
                .and_then(|c| thala_store::facts::load_scheduling_state_seq(&c).ok())
                .flatten()
                .map(|seq| seq.0.to_string())
                .unwrap_or_else(|| "none".into());
            rejected(
                format!("{message}（目前啟用序號（state_seq）：{current}）"),
                Some(current),
            )
        }
        _ => CliError::Store,
    }
}

fn apply(
    config: &DaemonConfig,
    file: &Path,
    profile: ProfileArg,
    expected: &str,
    reason: &str,
    text: bool,
) -> Result<String, CliError> {
    let expected = parse_expected(expected)?;
    let reason = NonEmptyString::new(reason).map_err(|_| CliError::Input("--reason 不得為空"))?;
    let profile = match profile {
        ProfileArg::Fast => ProfileNameKind::Fast,
        ProfileArg::Balanced => ProfileNameKind::Balanced,
        ProfileArg::Stable => ProfileNameKind::Stable,
    };
    // 驗證失敗在此回傳，尚未開任何寫入連線。
    let (policy, warnings) = validated(config, file, text)?;
    let connection = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        true,
    )
    .map_err(|_| CliError::Store)?;
    let now = now_unix();
    let recorded = thala_store::write::record_scheduling_policy_version(&connection, &policy, now)
        .map_err(|e| store_error(e, config, text))?;
    let outcome = thala_store::write::activate_scheduling_policy(
        &connection,
        &policy.revision,
        profile,
        expected,
        &reason,
        now,
    )
    .map_err(|e| store_error(e, config, text))?;
    let (seq, resent) = match outcome {
        SchedulingEventOutcome::Inserted(seq) => (seq, false),
        SchedulingEventOutcome::Duplicate(seq) => (seq, true),
    };
    render(
        &json!({
            "applied": true,
            "resent": resent,
            "version_recorded": recorded,
            "activated_seq": seq.0,
            "revision": policy.revision,
            "policy_digest": policy.digest().to_string(),
            "profile": profile,
            "warnings": warnings,
        }),
        text,
    )
}

fn deactivate(
    config: &DaemonConfig,
    expected: Seq,
    reason: &str,
    text: bool,
) -> Result<String, CliError> {
    let reason = NonEmptyString::new(reason).map_err(|_| CliError::Input("--reason 不得為空"))?;
    let connection = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        true,
    )
    .map_err(|_| CliError::Store)?;
    let outcome = thala_store::write::deactivate_scheduling_policy(
        &connection,
        expected,
        &reason,
        now_unix(),
    )
    .map_err(|e| store_error(e, config, text))?;
    let (seq, resent) = match outcome {
        SchedulingEventOutcome::Inserted(seq) => (seq, false),
        SchedulingEventOutcome::Duplicate(seq) => (seq, true),
    };
    render(
        &json!({"deactivated": true, "resent": resent, "state_seq": seq.0}),
        text,
    )
}
