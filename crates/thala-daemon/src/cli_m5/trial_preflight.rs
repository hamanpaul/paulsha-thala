//! WP4-6：J13 preflight 骨架（§1.7、§5.2、§4.14）。
//! HostFacts 暫以 stdin JSON 交付；此通道待編排者追認，host 採集由 WP4-13 提供。
//! 不執行 docker／gh、不落檔；WP4-7～9 的十項在此階段仍 fail-closed。

use std::collections::BTreeSet;
use std::io::{self, Read};

use serde::Deserialize;
use thala_domain::ids::{BuildId, TreeId};
use thala_domain::measurement::{CohortItemKey, MeasurementFreezeRecord, RegisteredIssueRecord};
use thala_domain::trial::{
    evaluate_readiness, ReadinessCheckKind, ReadinessOutcomeKind, ReadinessView,
};

use super::trial::open_read;
use crate::cli::CliError;
use crate::config::DaemonConfig;

/// host 蒐集的事實（暫定 stdin 契約）；不接受控制檢查結果的 override。
/// judgment 是 WP14 綜合 §1.7 第 17 項後的結果；CLI 不持有其憑證。
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HostFacts {
    source_tree: Option<String>,
    build_id: Option<BuildId>,
    disk_available_bytes: Option<u64>,
    disk_guard_scheduled: Option<bool>,
    loadavg: Option<String>,
    other_long_running_containers: Option<u32>,
    flaky_prerequisite_merged: Option<bool>,
    open_cohort_issues: Option<Vec<CohortItemKey>>,
    issue_registry: Option<Vec<RegisteredIssueRecord>>,
    clock_skew_secs: Option<f64>,
    judgment: Option<bool>,
}

pub(crate) fn run(config: &DaemonConfig, format: Option<&str>) -> Result<String, CliError> {
    let mut input = String::new();
    io::stdin()
        .read_to_string(&mut input)
        .map_err(|_| CliError::Input("HostFacts stdin 無法讀取"))?;
    let host = if input.trim().is_empty() {
        HostFacts::default()
    } else {
        // 不印 serde 的錯誤文字，以免不合法的鍵或值帶出密鑰。
        serde_json::from_str(&input).map_err(|_| CliError::Input("HostFacts JSON 格式錯誤"))?
    };
    let connection = open_read(config)?;
    let schema_ok: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_compat WHERE version=6 AND min_reader=6 AND min_writer=6)",
            [],
            |row| row.get(0),
        )
        .map_err(|_| CliError::Store)?;
    let freeze = if schema_ok {
        thala_store::facts::load_active_measurement_freeze(&connection)
            .map_err(|_| CliError::Store)?
            .map(|(freeze, _)| freeze)
    } else {
        None
    };
    finish(readiness(&host, schema_ok, freeze.as_ref()), format)
}

fn readiness(
    host: &HostFacts,
    schema_ok: bool,
    freeze: Option<&MeasurementFreezeRecord>,
) -> ReadinessView {
    use ReadinessCheckKind::*;
    use ReadinessOutcomeKind::{Fail, Note, Pass};
    let rc = match (&host.source_tree, host.build_id) {
        (Some(tree), Some(build)) if !tree.trim().is_empty() => match freeze {
            Some(freeze)
                if BuildId::of_integration_tree(&TreeId::from(tree.as_str()))
                    == freeze.rc_build_id
                    && build == freeze.rc_build_id =>
            {
                (Pass, "source_tree、build_id 與凍結 rc_build_id 相符".into())
            }
            Some(_) => (Fail, "source_tree／build_id 與凍結 rc_build_id 不符".into()),
            None => {
                // 合法 hash 只列短識別，避免將長 token 形狀的資料送進輸出。
                let source = if tree.len() >= 32 && tree.bytes().all(|b| b.is_ascii_hexdigit()) {
                    &tree[..12]
                } else {
                    tree.as_str()
                };
                (
                    Note,
                    format!(
                        "尚未凍結 source_tree={source} build_id={}",
                        &build.0.to_string()[..12]
                    ),
                )
            }
        },
        _ => (Fail, "缺少 source_tree／build_id".into()),
    };
    let disk = match (host.disk_available_bytes, host.disk_guard_scheduled) {
        (Some(bytes), Some(scheduled)) => (
            if bytes >= 120 * 1024 * 1024 * 1024 && scheduled {
                Pass
            } else {
                Fail
            },
            format!("D 槽可用 {bytes} bytes（需 ≥120 GiB），disk_guard scheduled={scheduled}"),
        ),
        _ => (
            Fail,
            "缺少 disk_available_bytes／disk_guard_scheduled".into(),
        ),
    };
    let load = match (&host.loadavg, host.other_long_running_containers) {
        (Some(load), Some(containers)) if !load.trim().is_empty() => (
            Note,
            format!("loadavg={load} 他專案長跑容器數={containers}"),
        ),
        _ => (Fail, "缺少 loadavg／other_long_running_containers".into()),
    };
    let issues = match (&host.open_cohort_issues, &host.issue_registry) {
        (Some(open), Some(registry)) => {
            let open_set: BTreeSet<_> = open.iter().collect();
            let registered: BTreeSet<_> = registry.iter().map(|row| &row.issue).collect();
            let valid = open.iter().all(|key| {
                key.repo == "hamanpaul/paulsha-thala"
                    && thala_domain::measurement::cohort_item_key(&key.repo, &key.issue).as_ref()
                        == Some(key)
            });
            (
                if valid
                    && open_set.len() >= 12
                    && open.len() == open_set.len()
                    && registered.len() == registry.len()
                    && open_set == registered
                {
                    Pass
                } else {
                    Fail
                },
                format!(
                    "open m5-cohort={}、issues.json={}（需 ≥12 且登記一致）",
                    open_set.len(),
                    registered.len()
                ),
            )
        }
        _ => (Fail, "缺少 open_cohort_issues／issue_registry".into()),
    };
    let clock = match host.clock_skew_secs {
        Some(skew) if skew.is_finite() => (
            if skew.abs() <= 2.0 { Pass } else { Fail },
            format!("host／容器時間差 {skew} 秒（需 ≤2 秒）"),
        ),
        _ => (Fail, "缺少有效 clock_skew_secs".into()),
    };
    let flag = |value, name| match value {
        Some(true) => (Pass, format!("{name} 通過")),
        Some(false) => (Fail, format!("{name} 未通過")),
        None => (Fail, format!("缺少 {name}")),
    };
    let schema = (
        if schema_ok { Pass } else { Fail },
        "schema_compat 需含 (6,6,6)".into(),
    );
    let mut checks = vec![
        (RcBuildId, rc),
        (SchemaVersion, schema),
        (Disk, disk),
        (Load, load),
        (
            FlakyPrerequisite,
            flag(host.flaky_prerequisite_merged, "flaky_prerequisite_merged"),
        ),
        (IssueSupply, issues),
        (ClockSkew, clock),
        (JudgmentProvider, flag(host.judgment, "judgment")),
    ];
    for kind in [
        Credentials,
        CopilotState,
        HarnessDiscovery,
        QuotaSnapshot,
        EgressSampler,
        TrialBranch,
        HostEgressCapture,
        TierCoverage,
        CredentialScope,
        FollowUpPolicy,
    ] {
        checks.push((kind, (Fail, "尚未實作".into())));
    }
    checks.sort_by_key(|(kind, _)| *kind);
    evaluate_readiness(
        checks
            .into_iter()
            .map(|(kind, (outcome, detail))| (kind, outcome, detail))
            .collect(),
    )
}

/// 所有可見 detail 都在序列化／分行前掃描；整筆 detail 遮罩並改 Fail，避免換行夾帶。
fn sanitized(view: ReadinessView) -> ReadinessView {
    let checks = view
        .checks
        .into_iter()
        .map(|(kind, outcome, detail)| {
            // JSON／文字的跳脫也可能接成長 token（例如 \\n 後接 31 字元）。
            if credential_material(&detail)
                || serde_json::to_string(&detail)
                    .map_or(true, |encoded| credential_material(&encoded))
            {
                (kind, ReadinessOutcomeKind::Fail, "[REDACTED]".into())
            } else {
                (kind, outcome, detail)
            }
        })
        .collect();
    evaluate_readiness(checks)
}

fn credential_material(text: &str) -> bool {
    ["sk-", "ghp_", "github_pat_", "-----BEGIN"]
        .iter()
        .any(|pattern| text.contains(pattern))
        || text
            .split(|c: char| !(c.is_ascii_alphanumeric() || "+/=".contains(c)))
            .any(|part| part.len() >= 32)
}

fn render(view: &ReadinessView, format: Option<&str>) -> Result<String, CliError> {
    if format == Some("json") {
        return serde_json::to_string_pretty(view).map_err(|_| CliError::Store);
    }
    let mut output = if view.ready { "OK" } else { "FAILED" }.to_owned();
    for (kind, outcome, detail) in &view.checks {
        let status = match outcome {
            ReadinessOutcomeKind::Pass => "PASS",
            ReadinessOutcomeKind::Fail => "FAIL",
            ReadinessOutcomeKind::Note => "NOTE",
        };
        let kind = serde_json::to_value(kind).map_err(|_| CliError::Store)?;
        // 換行以可見跳脫表示，每項保留一行。
        let detail = detail.replace('\r', "\\r").replace('\n', "\\n");
        output.push_str(&format!(
            "\n{status} {} {detail}",
            kind.as_str().ok_or(CliError::Store)?
        ));
    }
    Ok(output)
}

fn finish(view: ReadinessView, format: Option<&str>) -> Result<String, CliError> {
    let view = sanitized(view);
    let output = render(&view, format)?;
    if view.ready {
        Ok(output)
    } else {
        // handle_command 的 Err 不帶 stdout；先交付完整 ReadinessView 再回退出 3。
        println!("{output}");
        Err(CliError::Rejected("REFUSED"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m5_pre1_readiness_all_pass_ready_true() {
        let mut facts = serde_json::json!({
            "source_tree": "sample-tree", "build_id": BuildId::of_integration_tree(&TreeId::from("sample-tree")),
            "disk_available_bytes": 120_u64 * 1024 * 1024 * 1024, "disk_guard_scheduled": true,
            "loadavg": "0.1 0.2 0.3", "other_long_running_containers": 0,
            "flaky_prerequisite_merged": true, "clock_skew_secs": 2, "judgment": true
        });
        let issues: Vec<_> = (1..=12)
            .map(|n| {
                serde_json::json!({
                    "repo": "hamanpaul/paulsha-thala", "issue": n.to_string()
                })
            })
            .collect();
        facts["open_cohort_issues"] = serde_json::json!(issues);
        facts["issue_registry"] = serde_json::json!(issues
            .iter()
            .map(|issue| serde_json::json!({
                "issue": issue, "title": "hardening", "created_date": "2026-10-23",
                "base_commit": "base", "reproduction": "reproduced"
            }))
            .collect::<Vec<_>>());
        let host: HostFacts = serde_json::from_value(facts).unwrap();
        let mut checks = readiness(&host, true, None).checks;
        // 只有 WP4-7～9 的十項在測試端注入 Pass；現有八項保留真實判定。
        assert_eq!(
            checks
                .iter()
                .filter(|(_, _, detail)| detail == "尚未實作")
                .count(),
            10
        );
        for (_, outcome, detail) in &mut checks {
            if detail == "尚未實作" {
                *outcome = ReadinessOutcomeKind::Pass;
            }
        }
        assert!(evaluate_readiness(checks.clone()).ready, "Note 不擋");
        // 另驗十八項全 Pass 的輸出成功路徑。
        for (_, outcome, _) in &mut checks {
            *outcome = ReadinessOutcomeKind::Pass;
        }
        let view = evaluate_readiness(checks.clone());
        assert!(view.ready);
        assert!(finish(view, None).unwrap().starts_with("OK\n"));
        for index in 0..18 {
            let mut failed = checks.clone();
            failed[index].1 = ReadinessOutcomeKind::Fail;
            assert!(matches!(
                finish(evaluate_readiness(failed), Some("json")),
                Err(CliError::Rejected(_))
            ));
            let mut missing = checks.clone();
            missing.remove(index);
            assert!(matches!(
                finish(evaluate_readiness(missing), None),
                Err(CliError::Rejected(_))
            ));
        }
        assert_eq!(
            readiness(&host, false, None).checks[1].1,
            ReadinessOutcomeKind::Fail
        );
    }

    #[test]
    fn m5_pre4_redaction_changes_otherwise_ready_to_failed() {
        let mut view = readiness(&HostFacts::default(), true, None);
        for (_, outcome, detail) in &mut view.checks {
            *outcome = ReadinessOutcomeKind::Pass;
            *detail = "ok".into();
        }
        view.checks[0].2 = format!("diagnostic\n{}", "f0".repeat(16));
        let view = sanitized(view);
        assert!(!view.ready);
        assert_eq!(view.checks[0].2, "[REDACTED]");
        assert_eq!(view.checks[0].1, ReadinessOutcomeKind::Fail);
        assert!(!credential_material(&render(&view, Some("json")).unwrap()));
        assert!(matches!(
            finish(view, Some("json")),
            Err(CliError::Rejected(_))
        ));
    }
}
