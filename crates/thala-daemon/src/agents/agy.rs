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
    use super::quota_reset_seconds;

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
