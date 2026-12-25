use thala_domain::agent::{DiscoveryRecord, FailureMarker, HarnessKind};
use thala_domain::job::LaunchRecord;

use super::{AgentError, CollectedFacts, CommandRunPort, HarnessCommandTable};

pub(super) fn discover(
    table: &HarnessCommandTable,
    runner: &dyn CommandRunPort,
) -> DiscoveryRecord {
    crate::discovery::discover_for_harness(HarnessKind::Agy, table, runner, |_| None)
}

pub(super) fn launch_argv(
    launch: &LaunchRecord,
    prompt_file: &str,
) -> Result<Vec<String>, AgentError> {
    crate::discovery::expand_launch_argv(launch, prompt_file)
}

pub(super) fn collect(
    identity_pointer: Option<&str>,
    markers: &[(String, FailureMarker)],
    model_aliases: &[(String, String)],
    stdout_path: &str,
    stderr_path: &str,
    payload_path: &str,
) -> CollectedFacts {
    let mut facts = crate::discovery::collect_for_harness(
        HarnessKind::Agy,
        identity_pointer,
        markers,
        model_aliases,
        stdout_path,
        stderr_path,
        payload_path,
    );
    if let Ok(stderr) = crate::discovery::read_small(stderr_path) {
        if let Some(seconds) = quota_reset_seconds(&stderr) {
            let now = crate::discovery::now_unix();
            if let Some(reset) = now.checked_add(seconds) {
                facts
                    .quota_windows
                    .push(thala_domain::resource::QuotaWindowRecord {
                        window: thala_domain::resource::QuotaWindowKind::Weekly,
                        used_pct: Some(100),
                        resets_at_unix: Some(reset),
                        source: thala_domain::resource::QuotaSourceKind::RealJobEvent,
                        observed_unix: now,
                    });
            }
        }
    }
    facts
}

/// 免費額度查詢的宣告值；實際執行的 argv 是 [`AGY_USAGE_ARGV`]。
pub const AGY_USAGE_COMMAND: &str = "/usage";

/// 實際執行的用量查詢 argv（宣告值 `["/usage"]` 由盤點程式展開成它）。
pub(crate) const AGY_USAGE_ARGV: [&str; 4] = ["-p", AGY_USAGE_COMMAND, "--output-format", "json"];

type FreeQuotaGroup = (Vec<String>, Vec<thala_domain::resource::QuotaWindowRecord>);

/// 解析 `/usage` 回應。
///
/// 回 `None` 代表這個版本把 `/usage` 當 prompt 執行（已不免費）；其他不合格的回應回空清單。
/// 每項是一組的模型與該組的觀測；兩個視窗都有效才有觀測。
pub fn parse_free_quota(
    response: &[u8],
    observed_unix: u64,
    models: &[String],
) -> Option<Vec<FreeQuotaGroup>> {
    use thala_domain::resource::{QuotaSourceKind, QuotaWindowKind, QuotaWindowRecord};
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(response) else {
        return Some(Vec::new());
    };
    let positive = |pointer: &str| {
        value.pointer(pointer).is_some_and(|v| {
            v.as_f64().is_some_and(|n| n > 0.0) || v.as_u64().is_some_and(|n| n > 0)
        })
    };
    if positive("/num_turns") || positive("/usage/total_tokens") {
        return None;
    }
    if value.get("status").and_then(serde_json::Value::as_str) != Some("SUCCESS") {
        return Some(Vec::new());
    }
    let Some(groups) = value
        .pointer("/command/data/groups")
        .and_then(serde_json::Value::as_array)
    else {
        return Some(Vec::new());
    };
    let bucket = |id: &str| {
        groups
            .iter()
            .filter_map(|group| group.get("buckets")?.as_array())
            .flatten()
            .find(|bucket| bucket.get("id").and_then(serde_json::Value::as_str) == Some(id))
    };
    let window = |id: &str, kind: QuotaWindowKind| {
        let bucket = bucket(id)?;
        let remaining = bucket.get("remaining_fraction")?.as_f64()?;
        if remaining.is_nan() || remaining > 1.0 {
            return None;
        }
        let used_pct = 100 - (remaining.max(0.0) * 100.0).floor() as u8;
        let resets_at_unix = if remaining == 1.0 {
            None
        } else {
            bucket
                .get("reset_time")
                .and_then(serde_json::Value::as_str)
                .and_then(crate::harvest::utc_timestamp)
        };
        Some(QuotaWindowRecord {
            window: kind,
            used_pct: Some(used_pct),
            resets_at_unix,
            source: QuotaSourceKind::FreeCommand,
            observed_unix,
        })
    };
    let mut result = Vec::new();
    for (weekly, five_hour, prefixes) in [
        ("gemini-weekly", "gemini-5h", &["gemini-"][..]),
        ("3p-weekly", "3p-5h", &["claude-", "gpt-"][..]),
    ] {
        let members = models
            .iter()
            .filter(|model| prefixes.iter().any(|prefix| model.starts_with(prefix)))
            .cloned()
            .collect::<Vec<_>>();
        if members.is_empty() {
            continue;
        }
        if let (Some(w), Some(f)) = (
            window(weekly, QuotaWindowKind::Weekly),
            window(five_hour, QuotaWindowKind::FiveHour),
        ) {
            result.push((members, vec![w, f]));
        }
    }
    Some(result)
}

fn quota_reset_seconds(stderr: &[u8]) -> Option<u64> {
    String::from_utf8_lossy(stderr)
        .lines()
        .filter_map(|line| {
            let line = line.to_ascii_lowercase();
            if !line.starts_with("error:") || !line.contains("individual quota reached") {
                return None;
            }
            let duration = line
                .split_once("resets in ")?
                .1
                .split(char::is_whitespace)
                .next()?;
            let duration = duration.strip_suffix('.').unwrap_or(duration);
            let mut rest = duration;
            let mut seconds = 0u64;
            let mut any = false;
            for (unit, multiplier) in [('h', 3600u64), ('m', 60), ('s', 1)] {
                let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
                if digits > 0 && rest.as_bytes().get(digits) == Some(&(unit as u8)) {
                    seconds = seconds.checked_add(
                        rest[..digits]
                            .parse::<u64>()
                            .ok()?
                            .checked_mul(multiplier)?,
                    )?;
                    rest = &rest[digits + 1..];
                    any = true;
                }
            }
            (any && rest.is_empty() && (1..=604800).contains(&seconds)).then_some(seconds)
        })
        .max()
}

#[cfg(test)]
mod tests {
    use super::{parse_free_quota, quota_reset_seconds};
    use thala_domain::agent::HarnessCommandKind;
    use thala_domain::resource::{QuotaSourceKind, QuotaWindowKind};

    const FIXTURE: &str = include_str!("../../tests/fixtures/agy-usage.json");

    fn models() -> Vec<String> {
        [
            "gemini-4-neon-high",
            "gemini-4-hydrogen-high",
            "claude-opus-5-5",
            "gpt-6-luna",
            "other-model",
            "llama-1",
        ]
        .map(String::from)
        .to_vec()
    }

    fn fixture_with(edit: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
        let mut value: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
        edit(&mut value);
        serde_json::to_vec(&value).unwrap()
    }

    fn set_bucket(
        value: &mut serde_json::Value,
        group: usize,
        bucket: usize,
        key: &str,
        v: serde_json::Value,
    ) {
        value["command"]["data"]["groups"][group]["buckets"][bucket][key] = v;
    }

    fn gemini_used(fraction: serde_json::Value) -> Option<u8> {
        let body = fixture_with(|v| set_bucket(v, 0, 0, "remaining_fraction", fraction));
        let groups = parse_free_quota(&body, 7, &models()).unwrap();
        groups
            .iter()
            .find(|(m, _)| m[0].starts_with("gemini-"))
            .map(|(_, w)| w[0].used_pct.unwrap())
    }

    #[test]
    fn free_quota_declaration_accepts_only_single_usage_token() {
        let mut table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/agy.json"
        ))
        .unwrap();
        let cases: [(Vec<&str>, bool); 6] = [
            (vec!["/usage"], true),
            (vec!["-p", "/usage", "--output-format", "json"], false),
            (vec!["usage"], false),
            (vec!["/usage", "x"], false),
            (vec![], false),
            (vec!["-p"], false),
        ];
        for (argv, ok) in cases {
            table.commands.insert(
                HarnessCommandKind::FreeQuota,
                argv.iter().map(|s| s.to_string()).collect(),
            );
            assert_eq!(
                crate::agents::harness_table_free_commands_valid(&table),
                ok,
                "{argv:?}"
            );
        }
    }

    #[test]
    fn free_quota_parses_fixture_groups() {
        let groups = parse_free_quota(FIXTURE.as_bytes(), 7, &models()).unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(
            groups[0].0,
            vec!["gemini-4-neon-high", "gemini-4-hydrogen-high"]
        );
        assert_eq!(groups[1].0, vec!["claude-opus-5-5", "gpt-6-luna"]);
        let w = &groups[0].1;
        assert_eq!(w[0].window, QuotaWindowKind::Weekly);
        assert_eq!(
            (w[0].used_pct, w[0].resets_at_unix),
            (Some(14), Some(1798193277))
        );
        assert_eq!(w[1].window, QuotaWindowKind::FiveHour);
        assert_eq!((w[1].used_pct, w[1].resets_at_unix), (Some(0), None));
        assert!(w
            .iter()
            .all(|r| r.source == QuotaSourceKind::FreeCommand && r.observed_unix == 7));
        for r in &groups[1].1 {
            assert_eq!((r.used_pct, r.resets_at_unix), (Some(0), None));
        }
        let none = ["other-model".to_string()];
        assert!(parse_free_quota(FIXTURE.as_bytes(), 7, &none)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn free_quota_converts_fraction_by_truncation() {
        for (fraction, used) in [
            (0.5, 50),
            (0.0999, 91),
            (0.1, 90),
            (0.005, 100),
            (0.0, 100),
            (-0.2, 100),
        ] {
            assert_eq!(
                gemini_used(serde_json::json!(fraction)),
                Some(used),
                "{fraction}"
            );
        }
        for bad in [
            serde_json::json!(1.01),
            serde_json::json!("0.5"),
            serde_json::Value::Null,
        ] {
            assert_eq!(gemini_used(bad.clone()), None, "{bad}");
            let body = fixture_with(|v| set_bucket(v, 0, 0, "remaining_fraction", bad));
            assert_eq!(parse_free_quota(&body, 7, &models()).unwrap().len(), 1);
        }
        let body = fixture_with(|v| {
            v["command"]["data"]["groups"][0]["buckets"]
                .as_array_mut()
                .unwrap()
                .pop();
        });
        let groups = parse_free_quota(&body, 7, &models()).unwrap();
        assert_eq!(groups.len(), 1);
        assert!(groups[0].0[0].starts_with("claude-"));
    }

    #[test]
    fn free_quota_reset_time_is_strict() {
        for reset in [
            serde_json::Value::Null,
            serde_json::json!("2026-12-25"),
            serde_json::json!(5),
        ] {
            let body = fixture_with(|v| set_bucket(v, 0, 0, "reset_time", reset));
            let groups = parse_free_quota(&body, 7, &models()).unwrap();
            assert_eq!(groups[0].1[0].used_pct, Some(14));
            assert_eq!(groups[0].1[0].resets_at_unix, None);
        }
    }

    #[test]
    fn free_quota_rejects_bad_responses() {
        let status_error = fixture_with(|v| v["status"] = serde_json::json!("ERROR"));
        for body in [status_error.as_slice(), b"{}", b"", b"<html></html>"] {
            assert_eq!(parse_free_quota(body, 7, &models()), Some(Vec::new()));
        }
        let turns = fixture_with(|v| v["num_turns"] = serde_json::json!(1));
        let tokens = fixture_with(|v| v["usage"]["total_tokens"] = serde_json::json!(1));
        assert_eq!(parse_free_quota(&turns, 7, &models()), None);
        assert_eq!(parse_free_quota(&tokens, 7, &models()), None);
    }

    #[test]
    fn agy_quota_reset_duration() {
        // 合成資料：驗證嚴格的時間格式與邊界。
        for (duration, expected) in [
            ("95h35m49s", Some(344149)),
            ("35m49s", Some(2149)),
            ("168h0m0s", Some(604800)),
            ("168h0m1s", None),
            ("0s", None),
            ("4 days", None),
            ("3d2h", None),
            ("5m2h", None),
            ("1.5h", None),
            ("-5m", None),
            ("+5m", None),
            ("18446744073709551616h", None),
            ("18446744073709551615h", None),
            ("", None),
        ] {
            let line = format!("error: Individual quota reached. Resets in {duration}.");
            assert_eq!(quota_reset_seconds(line.as_bytes()), expected, "{duration}");
        }
        for line in [
            "error: Individual quota reached",
            "error: other. Resets in 1h",
            "AGY_ERROR: Individual quota reached. Resets in 1h",
        ] {
            assert_eq!(quota_reset_seconds(line.as_bytes()), None);
        }
        let lines = b"error: Individual quota reached. Resets in 1h.\nERROR: INDIVIDUAL QUOTA REACHED. RESETS IN 2H.";
        assert_eq!(quota_reset_seconds(lines), Some(7200));
    }
}
