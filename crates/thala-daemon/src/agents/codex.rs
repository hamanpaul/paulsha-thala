use thala_domain::agent::{DiscoveryRecord, FailureMarker, HarnessKind, LoginState};
use thala_domain::job::LaunchRecord;
use thala_domain::resource::{QuotaSourceKind, QuotaWindowKind, QuotaWindowRecord};

use super::{AgentError, CollectedFacts, CommandOutcome, CommandRunPort, HarnessCommandTable};

pub(super) fn discover(
    table: &HarnessCommandTable,
    runner: &dyn CommandRunPort,
) -> DiscoveryRecord {
    crate::discovery::discover_for_harness(HarnessKind::Codex, table, runner, parse_login_status)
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
    crate::discovery::collect_for_harness(
        HarnessKind::Codex,
        identity_pointer,
        markers,
        model_aliases,
        stdout_path,
        stderr_path,
        payload_path,
    )
}

fn parse_login_status(outcome: &CommandOutcome) -> Option<LoginState> {
    let output = format!(
        "{}\n{}",
        String::from_utf8_lossy(&outcome.stdout),
        String::from_utf8_lossy(&outcome.stderr)
    )
    .to_ascii_lowercase();
    match outcome.exit_code {
        Some(0) if output.contains("logged in") && !output.contains("not logged in") => {
            Some(LoginState::LoggedIn)
        }
        Some(1) if output.contains("not logged in") => Some(LoginState::LoggedOut),
        _ => None,
    }
}

const FIVE_HOUR_SECS: i64 = 5 * 3600 + 60;
const SEVEN_DAY_SECS: i64 = 7 * 86400 + 60;

/// 判讀 codex 的「You've hit your usage limit」訊息。
///
/// `offset_secs` 是 codex 程序的當地時間減 UTC（秒）；未知時不換算重置時間。
pub(crate) fn parse_usage_limit(
    message: &str,
    offset_secs: Option<i64>,
    now: u64,
) -> Option<(FailureMarker, Option<QuotaWindowRecord>)> {
    let message = message.replace('\u{2019}', "'");
    let rest = message.strip_prefix("You've hit your usage limit")?;
    if rest.starts_with(" for ") {
        return Some((FailureMarker::ModelUnavailable, None));
    }
    let five_hour = (FailureMarker::FiveHourExhausted, None);
    let Some((_, time)) = rest.split_once("ry again at ") else {
        return Some(five_hour);
    };
    let time = time.trim();
    let time = time.strip_suffix('.').unwrap_or(time);
    let Some((date, clock)) = parse_reset_time(time) else {
        return Some(five_hour);
    };
    let now = now as i64;
    let Some(offset) = offset_secs else {
        // 時差未知：以最早的可能（UTC+14）判斷是否必為週額度。
        let weekly = date.is_some_and(|day| day + clock - 14 * 3600 > now + FIVE_HOUR_SECS);
        return Some((
            if weekly {
                FailureMarker::WeeklyQuotaExhausted
            } else {
                FailureMarker::FiveHourExhausted
            },
            None,
        ));
    };
    let mut reset = match date {
        Some(day) => day + clock - offset,
        None => {
            // 只有時間時一律是當地的今天；已過去時與有日期而已過去相同。
            (now + offset).div_euclid(86400) * 86400 + clock - offset
        }
    };
    if reset < 0 {
        reset = 0;
    }
    let weekly = reset > now + FIVE_HOUR_SECS;
    let (marker, kind) = if weekly {
        (FailureMarker::WeeklyQuotaExhausted, QuotaWindowKind::Weekly)
    } else {
        (FailureMarker::FiveHourExhausted, QuotaWindowKind::FiveHour)
    };
    let observation = (reset > now && reset <= now + SEVEN_DAY_SECS).then_some(QuotaWindowRecord {
        window: kind,
        used_pct: Some(100),
        resets_at_unix: Some(reset as u64),
        source: QuotaSourceKind::RealJobEvent,
        observed_unix: now as u64,
    });
    Some((marker, observation))
}

/// 回傳（日期的當地午夜秒數，None 代表當天；當天的秒數含該分鐘的第 59 秒）。
fn parse_reset_time(text: &str) -> Option<(Option<i64>, i64)> {
    let (rest, meridiem) = text.rsplit_once(' ')?;
    if !matches!(meridiem, "AM" | "PM") {
        return None;
    }
    let (date, hm) = rest.rsplit_once(' ').unwrap_or(("", rest));
    let (hour, minute) = hm.split_once(':')?;
    let (hour, minute): (i64, i64) = (hour.parse().ok()?, minute.parse().ok()?);
    if !(1..=12).contains(&hour) || !(0..=59).contains(&minute) || hm.len() > 5 {
        return None;
    }
    let hour = hour % 12 + if meridiem == "PM" { 12 } else { 0 };
    let secs = hour * 3600 + minute * 60 + 59;
    if date.is_empty() {
        return Some((None, secs));
    }
    // 「Dec 27th, 2026」
    let (month_day, year) = date.split_once(", ")?;
    let (month, day) = month_day.split_once(' ')?;
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = MONTHS.iter().position(|name| *name == month)? + 1;
    let digits = day.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let suffix = &day[digits.len()..];
    if !matches!(suffix, "" | "st" | "nd" | "rd" | "th") {
        return None;
    }
    let day: u32 = digits.parse().ok()?;
    if year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let midnight = crate::harvest::utc_timestamp(&format!("{year}-{month:02}-{day:02}T00:00:00Z"))?;
    Some((Some(midnight as i64), secs))
}

/// 當地時間減 UTC 的秒數：rollout 檔名的當地時間減第一筆 session_meta 的 UTC 時間。
pub(crate) fn rollout_offset_secs(path: &std::path::Path) -> Option<i64> {
    use std::io::{BufRead, Read};
    let name = path.file_name()?.to_str()?;
    let stamp = name.strip_prefix("rollout-")?.get(..19)?;
    let (day, time) = stamp.split_once('T')?;
    let local = crate::harvest::utc_timestamp(&format!("{day}T{}Z", time.replace('-', ":")))?;
    let file = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::new(file.take(16 * 1024 * 1024));
    let mut utc = None;
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let Ok(event) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if event.get("type").and_then(serde_json::Value::as_str) == Some("session_meta") {
            utc = crate::harvest::utc_timestamp(event.pointer("/payload/timestamp")?.as_str()?);
            break;
        }
    }
    let diff = local as i64 - utc? as i64;
    let rounded = (diff as f64 / 900.0).round() as i64 * 900;
    ((diff - rounded).abs() <= 5 && (-12 * 3600..=14 * 3600).contains(&rounded)).then_some(rounded)
}

/// 讀 turn.failed 的錯誤訊息，判為額度用盡時寫入標記與觀測。呼叫端只在結束碼不是 0 時呼叫。
pub(crate) fn record_usage_limit(
    facts: &mut CollectedFacts,
    stdout_path: &str,
    payload_path: &str,
    stderr: &mut impl std::io::Write,
    now: u64,
) -> std::io::Result<()> {
    let mut message = None;
    let mut threads = std::collections::BTreeSet::new();
    let _ =
        crate::harvest::stream_job_events(std::path::Path::new(stdout_path), |event| {
            match event.get("type").and_then(serde_json::Value::as_str) {
                Some("thread.started") => {
                    if let Some(id) = event.get("thread_id").and_then(serde_json::Value::as_str) {
                        threads.insert(id.to_owned());
                    }
                }
                Some("turn.failed") => {
                    if let Some(text) = event
                        .pointer("/error/message")
                        .and_then(serde_json::Value::as_str)
                    {
                        message = Some(text.to_owned());
                    }
                }
                _ => {}
            }
        });
    let Some(message) = message else {
        return Ok(());
    };
    if parse_usage_limit(&message, None, now).is_none() {
        return Ok(());
    }
    let offset = (threads.len() == 1)
        .then(|| threads.iter().next())
        .flatten()
        .and_then(|id| crate::discovery::codex_rollout_path(id, stdout_path, payload_path))
        .and_then(|path| rollout_offset_secs(&path));
    let Some((marker, observation)) = parse_usage_limit(&message, offset, now) else {
        return Ok(());
    };
    facts.failure_markers.insert(marker);
    match observation {
        Some(window) => facts.quota_windows.push(window),
        None => writeln!(stderr, "[thala usage-limit] 無法推得額度重置時間")?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const NOW: u64 = 1_798_094_040; // 2026-12-24T06:34:00Z
    const H8: Option<i64> = Some(8 * 3600);

    fn utc(text: &str) -> u64 {
        crate::harvest::utc_timestamp(text).unwrap()
    }

    fn decide(
        message: &str,
        offset: Option<i64>,
        now: u64,
    ) -> (FailureMarker, Option<(QuotaWindowKind, u64)>) {
        let (marker, observation) = parse_usage_limit(message, offset, now).unwrap();
        let observation = observation.map(|window| {
            assert_eq!(window.used_pct, Some(100));
            assert_eq!(window.source, QuotaSourceKind::RealJobEvent);
            assert_eq!(window.observed_unix, now);
            (window.window, window.resets_at_unix.unwrap())
        });
        (marker, observation)
    }

    fn limit(tail: &str) -> String {
        format!("You\u{2019}ve hit your usage limit. Visit the page or try again at {tail}.")
    }

    #[test]
    fn usage_limit_message_decides_window_and_reset() {
        use FailureMarker::{FiveHourExhausted as Five, WeeklyQuotaExhausted as Week};
        use QuotaWindowKind::{FiveHour, Weekly};
        assert_eq!(utc("2026-12-24T06:34:00Z"), NOW);
        let real = limit("Dec 27th, 2026 7:01 AM");
        assert_eq!(
            decide(&real, H8, NOW),
            (Week, Some((Weekly, utc("2026-12-26T23:01:59Z"))))
        );
        assert_eq!(
            decide(&real, Some(0), NOW),
            (Week, Some((Weekly, utc("2026-12-27T07:01:59Z"))))
        );
        assert_eq!(decide(&real, None, NOW), (Week, None));

        let ascii = |tail: &str| format!("You've hit your usage limit. Try again at {tail}.");
        assert_eq!(
            decide(&ascii("7:01 PM"), H8, NOW),
            (Five, Some((FiveHour, utc("2026-12-24T11:01:59Z"))))
        );
        assert_eq!(
            decide(&ascii("11:30 PM"), H8, NOW),
            (Week, Some((Weekly, utc("2026-12-24T15:30:59Z"))))
        );
        assert_eq!(decide(&ascii("7:01 PM"), None, NOW), (Five, None));
        // 只有時間且已過去：仍是當地的今天，五小時用盡、沒有觀測。
        assert_eq!(decide(&ascii("2:33 PM"), H8, NOW), (Five, None));
        assert_eq!(decide(&ascii("7:01 AM"), H8, NOW), (Five, None));
        assert_eq!(
            decide(&ascii("2:34 PM"), H8, NOW),
            (Five, Some((FiveHour, utc("2026-12-24T06:34:59Z"))))
        );

        let late = utc("2026-12-24T14:30:00Z");
        assert_eq!(
            decide(&ascii("Dec 25th, 2026 12:05 AM"), H8, late),
            (Five, Some((FiveHour, utc("2026-12-24T16:05:59Z"))))
        );
        assert_eq!(
            decide(&ascii("Dec 25th, 2026 12:05 AM"), None, late),
            (Five, None)
        );
        assert_eq!(
            decide(&ascii("Dec 25th, 2026 12:05 PM"), H8, late),
            (Week, Some((Weekly, utc("2026-12-25T04:05:59Z"))))
        );
        assert_eq!(decide(&ascii("12:05 PM"), H8, late), (Five, None));

        assert_eq!(
            decide(&ascii("Jan 2nd, 2027 7:01 AM"), H8, NOW),
            (Week, None)
        );
        for tail in [
            "Dec 23rd, 2026 7:01 AM",
            "Dec 32nd, 2026 7:01 AM",
            "Foo 2nd, 2026 7:01 AM",
            "19:01 PM",
            "later",
        ] {
            assert_eq!(decide(&ascii(tail), H8, NOW), (Five, None), "{tail}");
        }
        assert_eq!(
            decide("You've hit your usage limit. Try again later.", H8, NOW),
            (Five, None)
        );
        assert_eq!(
            decide("You've hit your usage limit.", H8, NOW),
            (Five, None)
        );
        assert_eq!(
            decide("You've hit your usage limit for GPT-X. Switch to another model now, or try again at 7:01 PM.", H8, NOW),
            (FailureMarker::ModelUnavailable, None)
        );
        assert!(parse_usage_limit("Note: You've hit your usage limit.", H8, NOW).is_none());
        assert!(parse_usage_limit("rate limited", H8, NOW).is_none());
    }

    const FIXTURE: &str = include_str!("../../tests/fixtures/codex-usage-limit.jsonl");

    struct Case {
        root: tempfile::TempDir,
    }

    impl Case {
        fn new(stdout: &str, rollout: Option<(&str, &str)>) -> Self {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().join("job");
            let runtime = root.path().join("rt");
            fs::create_dir_all(&runtime).unwrap();
            fs::create_dir_all(home.join(".codex/sessions/2026/12/24")).unwrap();
            fs::write(runtime.join("launch.json"), r#"{"env":{}}"#).unwrap();
            fs::write(runtime.join("stdout.log"), stdout).unwrap();
            if let Some((name, first)) = rollout {
                fs::write(
                    home.join(".codex/sessions/2026/12/24").join(name),
                    format!("{first}\n"),
                )
                .unwrap();
            }
            Self { root }
        }

        fn run(&self) -> (CollectedFacts, String) {
            let mut facts = empty_facts();
            let mut stderr = Vec::new();
            record_usage_limit(
                &mut facts,
                self.root.path().join("rt/stdout.log").to_str().unwrap(),
                self.root.path().join("job/payload.json").to_str().unwrap(),
                &mut stderr,
                NOW,
            )
            .unwrap();
            (facts, String::from_utf8(stderr).unwrap())
        }
    }

    fn empty_facts() -> CollectedFacts {
        CollectedFacts {
            observed_agent_model: None,
            payload: None,
            failure_markers: Default::default(),
            used_skills: Vec::new(),
            skill_usage_reported: false,
            rate_limit_retry_after_secs: None,
            quota_windows: Vec::new(),
        }
    }

    fn meta(utc: &str) -> String {
        serde_json::json!({"type":"session_meta","payload":{"timestamp":utc}}).to_string()
    }

    fn name(local: &str) -> String {
        format!("rollout-{local}-thread-usage-limit.jsonl")
    }

    #[test]
    fn usage_limit_uses_failed_turn_and_codex_local_time() {
        let reset =
            |facts: &CollectedFacts| facts.quota_windows.first().and_then(|w| w.resets_at_unix);
        let week = FailureMarker::WeeklyQuotaExhausted;
        // 時差正確換算：+5.5 與 +8。
        let case = Case::new(
            FIXTURE,
            Some((
                &name("2026-12-24T12-04-00"),
                &meta("2026-12-24T06:34:00.5Z"),
            )),
        );
        let (facts, stderr) = case.run();
        assert!(facts.failure_markers.contains(&week));
        assert_eq!(
            reset(&facts),
            Some(utc("2026-12-27T07:01:59Z") - 5 * 3600 - 1800)
        );
        assert!(stderr.is_empty());
        let case = Case::new(
            FIXTURE,
            Some((&name("2026-12-24T14-34-00"), &meta("2026-12-24T06:34:00Z"))),
        );
        assert_eq!(reset(&case.run().0), Some(utc("2026-12-26T23:01:59Z")));
        // 推不出時差：週用盡、沒有觀測，stderr 為固定文字。
        let bad = [
            Some((name("2026-12-24T14-41-00"), meta("2026-12-24T06:34:00Z"))),
            Some((name("2026-12-25T06-34-00"), meta("2026-12-24T06:34:00Z"))),
            Some((name("rollout-x"), meta("2026-12-24T06:34:00Z"))),
            Some((name("2026-12-24T14-34-00"), meta(""))),
            None,
        ];
        for rollout in bad {
            let case = Case::new(
                FIXTURE,
                rollout.as_ref().map(|(n, m)| (n.as_str(), m.as_str())),
            );
            let (facts, stderr) = case.run();
            assert!(facts.failure_markers.contains(&week));
            assert!(facts.quota_windows.is_empty());
            assert!(!stderr.contains("hit your usage limit"));
            assert!(!stderr.is_empty());
        }
        // 只採用 turn.failed 的 /error/message。
        let lines: Vec<&str> = FIXTURE.lines().collect();
        let message = serde_json::from_str::<serde_json::Value>(lines[3]).unwrap()["error"]
            ["message"]
            .as_str()
            .unwrap()
            .to_owned();
        let agent = serde_json::json!({"type":"item.completed","item":{"type":"agent_message","text":message}}).to_string();
        let embedded = serde_json::json!({"type":"item.completed","item":{"type":"agent_message","text":lines[3]}}).to_string();
        let command = serde_json::json!({"type":"item.completed","item":{"type":"command_execution","aggregated_output":lines[3]}}).to_string();
        let item_error =
            serde_json::json!({"type":"item.completed","item":{"type":"error","message":message}})
                .to_string();
        let other = lines[3].replace("You\u{2019}ve hit your usage limit", "boom");
        let stdouts = [
            [lines[0], lines[1], lines[2]].join("\n"),
            [lines[0], lines[2], &agent, &embedded, &command, &item_error].join("\n"),
            [lines[0], lines[2], other.as_str()].join("\n"),
        ];
        for stdout in stdouts {
            let case = Case::new(
                &stdout,
                Some((&name("2026-12-24T14-34-00"), &meta("2026-12-24T06:34:00Z"))),
            );
            let (facts, stderr) = case.run();
            assert!(facts.failure_markers.is_empty());
            assert!(facts.quota_windows.is_empty());
            assert!(stderr.is_empty());
        }
    }
}
