use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};

use sha2::{Digest as ShaDigest, Sha256};
use thala_domain::agent::HarnessKind;
use thala_domain::budget::UsageSourceKind;
use thala_domain::digest::Digest;
use thala_domain::measurement::ControlSampleRecord;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UsageTotals {
    pub(crate) input: u64,
    pub(crate) output: u64,
    pub(crate) cache_read: u64,
    pub(crate) cache_write: u64,
    pub(crate) requests: u64,
}

impl UsageTotals {
    fn from_result(result: &serde_json::Value) -> Option<Self> {
        let usage = result.get("usage")?;
        Some(Self {
            input: usage.get("input_tokens")?.as_u64()?,
            output: usage.get("output_tokens")?.as_u64()?,
            cache_read: usage.get("cache_read_input_tokens")?.as_u64()?,
            cache_write: usage.get("cache_creation_input_tokens")?.as_u64()?,
            requests: result.get("num_turns")?.as_u64()?,
        })
    }
}

#[derive(Default)]
struct UsageResult {
    passed: bool,
    usage: Option<UsageTotals>,
}

struct RawUsage {
    digest: Digest,
    result: serde_json::Result<UsageResult>,
}

impl RawUsage {
    fn read(input: &mut dyn BufRead, parse: bool) -> io::Result<Self> {
        let mut hash = Sha256::new();
        let mut result = Ok(UsageResult::default());
        let mut line = Vec::new();
        // 無論 JSON 是否有效，都須讀完整個原檔。呼叫端先比對摘要，再採用解析結果。
        while parse && result.is_ok() {
            line.clear();
            if input.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            hash.update(&line);
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            match serde_json::from_slice::<serde_json::Value>(&line) {
                Ok(row) if row["type"] == "result" => {
                    // 同一檔可以有多個 result。只留下最後一筆的判定與用量。
                    result = Ok(UsageResult {
                        passed: row["result"]
                            .as_str()
                            .is_some_and(|value| value.trim() == "PASS")
                            && row["is_error"] != true,
                        usage: UsageTotals::from_result(&row),
                    });
                }
                Ok(_) => {}
                Err(error) => result = Err(error),
            }
        }
        if !parse || result.is_err() {
            io::copy(input, &mut hash)?;
        }
        Ok(Self {
            digest: Digest(hash.finalize().into()),
            result,
        })
    }

    fn usage(&self, harness: HarnessKind) -> Option<UsageTotals> {
        // 目前只有 Claude 的事件與用量欄位已確認。其他工具不推測事件格式。
        if harness != HarnessKind::Claude {
            return None;
        }
        self.result.as_ref().ok()?.usage
    }
}

pub(crate) fn verify_control_raw(
    sample: &ControlSampleRecord,
    raw_dir: &Path,
) -> Result<(), String> {
    if let Some(review) = &sample.review {
        if !sample.evidence_contract_valid("m5-control-2") {
            return Err("control review candidate mismatch".into());
        }
        let builder_path = raw_usage_path(sample, raw_dir)?;
        let filename = builder_path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| "control review filename".to_owned())?
            .replace(".direct-subagent.jsonl", ".review.jsonl");
        let claude = sample.reviewer.harness == "claude";
        let raw = read_raw_usage(
            &raw_dir.join(filename),
            sample.first_review_passed || claude,
        )?;
        if !raw.digest.matches_hex(&review.raw_usage_digest) {
            return Err("control review raw digest mismatch".into());
        }
        if sample.first_review_passed {
            let last = raw
                .result
                .as_ref()
                .map_err(|_| "control review result invalid".to_owned())?;
            if !last.passed {
                return Err("control review result mismatch".into());
            }
        }
        let usage = if claude {
            raw.usage(HarnessKind::Claude)
        } else {
            None
        };
        let expected = UsageTotals {
            input: review.input_tokens,
            output: review.output_tokens,
            cache_read: review.cache_read_tokens,
            cache_write: review.cache_write_tokens,
            requests: review.requests,
        };
        if usage != Some(expected)
            && !(usage.is_none()
                && review.usage_source == UsageSourceKind::Unobservable
                && expected
                    == (UsageTotals {
                        input: 0,
                        output: 0,
                        cache_read: 0,
                        cache_write: 0,
                        requests: 0,
                    }))
        {
            return Err("control review usage mismatch".into());
        }
    }
    let path = raw_usage_path(sample, raw_dir)?;
    let raw = read_raw_usage(&path, sample.agent_model.harness == "claude")?;
    if !raw.digest.matches_hex(&sample.raw_usage_digest) {
        return Err("(u) raw_usage_digest".to_owned());
    }

    let harness = match sample.agent_model.harness.as_str() {
        "claude" => HarnessKind::Claude,
        "pi" => HarnessKind::Pi,
        "copilot" => HarnessKind::Copilot,
        "codex" => HarnessKind::Codex,
        "agy" => HarnessKind::Agy,
        _ => return Err("control usage unobservable".to_owned()),
    };
    match raw.usage(harness) {
        Some(usage)
            if usage.input == sample.input_tokens
                && usage.output == sample.output_tokens
                && usage.cache_read == sample.cache_read_tokens
                && usage.cache_write == sample.cache_write_tokens
                && usage.requests == sample.requests =>
        {
            Ok(())
        }
        Some(_) => Err("control usage mismatch".to_owned()),
        None if sample.usage_source == UsageSourceKind::Unobservable => Ok(()),
        None => Err("control usage unobservable".to_owned()),
    }
}

/// `raw_dir` is the dedicated `control-group/raw` directory.
fn raw_usage_path(sample: &ControlSampleRecord, raw_dir: &Path) -> Result<PathBuf, String> {
    if sample.pair.repo.matches('/').count() != 1 || sample.pair.repo.contains('#') {
        return Err("control pair filename invalid".to_owned());
    }
    let pair = format!(
        "{}#{}",
        sample.pair.repo.replace('/', "#"),
        sample.pair.issue
    );
    if pair.is_empty()
        || !pair
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'#' | b'-'))
    {
        return Err("control pair filename invalid".to_owned());
    }
    let arm = match sample.arm {
        thala_domain::measurement::ArmKind::Thala => "thala",
        thala_domain::measurement::ArmKind::DirectSubagent => "direct-subagent",
    };
    Ok(raw_dir.join(format!("{pair}.{arm}.jsonl")))
}

fn read_raw_usage(path: &Path, parse: bool) -> Result<RawUsage, String> {
    let metadata = fs::symlink_metadata(path).map_err(|_| "raw usage file missing".to_owned())?;
    if !metadata.file_type().is_file() {
        return Err("raw usage file invalid".to_owned());
    }

    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file: File = options
        .open(path)
        .map_err(|_| "raw usage file unreadable".to_owned())?;
    if !file
        .metadata()
        .map_err(|_| "raw usage file unreadable".to_owned())?
        .is_file()
    {
        return Err("raw usage file invalid".to_owned());
    }
    RawUsage::read(&mut BufReader::new(file), parse)
        .map_err(|_| "raw usage file unreadable".to_owned())
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::path::Path;

    use thala_domain::agent::HarnessKind;
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{Units, UsageRecord, UsageSourceKind};
    use thala_domain::ids::JobId;
    use thala_domain::job::JobRef;
    use thala_domain::measurement::{
        normalized_cost, ControlSampleRecord, PriceRecord, PriceTableRecord,
    };

    use super::{verify_control_raw, Digest, RawUsage, Sha256, ShaDigest, UsageTotals};

    fn parse_harness_usage(harness: HarnessKind, mut bytes: &[u8]) -> Option<UsageTotals> {
        RawUsage::read(&mut bytes, harness == HarnessKind::Claude)
            .unwrap()
            .usage(harness)
    }

    fn raw_usage_digest(bytes: &[u8]) -> String {
        Digest(Sha256::digest(bytes).into()).to_string()
    }

    fn control_sample(usage_source: UsageSourceKind, bytes: &[u8]) -> ControlSampleRecord {
        serde_json::from_value(serde_json::json!({
            "pair": {"repo": "owner/repo", "issue": "9"},
            "control_issue": 10,
            "arm": "direct_subagent",
            "agent_model": {"harness": "claude", "model": "haiku"},
            "reviewer": {"harness": "claude", "model": "haiku"},
            "usage_source": usage_source,
            "raw_usage_digest": raw_usage_digest(bytes),
            "size_bucket": "small",
            "harness_version": "synthetic",
            "image_id": "synthetic",
            "base_commit": "a".repeat(40),
            "started_unix": 100,
            "finished_unix": 200,
            "input_tokens": 19,
            "output_tokens": 7,
            "cache_read_tokens": 11,
            "cache_write_tokens": 5,
            "requests": 2,
            "first_review_passed": true,
            "mergeable": true,
            "integration_gate_passed": true,
            "scratch_merged": true,
            "regression_found": null,
            "rework_rounds": 0,
            "interventions": 0,
            "load_avg_start_milli": 0,
            "notes": "fixture"
        }))
        .expect("valid control sample fixture")
    }

    #[test]
    fn review_raw_mismatch_is_refused() {
        let raw = br#"{"type":"result","result":"PASS","num_turns":2,"usage":{"input_tokens":19,"output_tokens":7,"cache_read_input_tokens":11,"cache_creation_input_tokens":5}}"#;
        let mut sample = control_sample(UsageSourceKind::HarnessEvents, raw);
        sample.review = Some(thala_domain::measurement::ControlReviewRecord {
            candidate_commit: "a".repeat(40),
            reviewed_commit: "a".repeat(40),
            raw_usage_digest: raw_usage_digest(raw),
            usage_source: UsageSourceKind::HarnessEvents,
            started_unix: 150,
            finished_unix: 180,
            input_tokens: 19,
            output_tokens: 7,
            cache_read_tokens: 11,
            cache_write_tokens: 5,
            requests: 2,
        });
        let temp = tempfile::tempdir().unwrap();
        fs::write(raw_path(temp.path()), raw).unwrap();
        let review_path = temp.path().join("owner#repo#9.review.jsonl");
        fs::write(&review_path, raw).unwrap();
        assert_eq!(verify_control_raw(&sample, temp.path()), Ok(()));
        fs::write(review_path, b"different").unwrap();
        assert!(verify_control_raw(&sample, temp.path())
            .unwrap_err()
            .contains("review raw digest"));
    }

    #[test]
    fn review_keeps_last_result_but_checks_every_byte_before_returning_errors() {
        let pass = r#"{"type":"result","result":" PASS ","num_turns":2,"usage":{"input_tokens":19,"output_tokens":7,"cache_read_input_tokens":11,"cache_creation_input_tokens":5}}"#;
        let fail = r#"{"type":"result","result":"FAIL"}"#;
        let mut sample = control_sample(UsageSourceKind::HarnessEvents, pass.as_bytes());
        sample.review = Some(thala_domain::measurement::ControlReviewRecord {
            candidate_commit: "a".repeat(40),
            reviewed_commit: "a".repeat(40),
            raw_usage_digest: sample.raw_usage_digest.clone(),
            usage_source: sample.usage_source,
            started_unix: 150,
            finished_unix: 180,
            input_tokens: sample.input_tokens,
            output_tokens: sample.output_tokens,
            cache_read_tokens: sample.cache_read_tokens,
            cache_write_tokens: sample.cache_write_tokens,
            requests: sample.requests,
        });
        let dir = tempfile::tempdir().unwrap();
        fs::write(raw_path(dir.path()), pass).unwrap();
        let review_path = dir.path().join("owner#repo#9.review.jsonl");
        let event = format!(r#"{{"type":"text","text":"{}"}}"#, "字".repeat(10_000));
        for (raw, expected) in [
            (format!("{fail}\r\n{event}\n \t\r\n{pass}\nnull"), Ok(())),
            (
                format!("{pass}\n{fail}"),
                Err("control review result mismatch"),
            ),
            (
                format!("{pass}\n!\n{event}\n{pass}"),
                Err("control review result invalid"),
            ),
            (format!("!\n{pass}"), Err("control review result invalid")),
            (" \n\t".into(), Err("control review result mismatch")),
        ] {
            fs::write(&review_path, &raw).unwrap();
            sample.review.as_mut().unwrap().raw_usage_digest = raw_usage_digest(raw.as_bytes());
            assert_eq!(
                verify_control_raw(&sample, dir.path()),
                expected.map_err(str::to_owned)
            );
        }
        fs::write(&review_path, b"!\nwrong digest\n").unwrap();
        assert_eq!(
            verify_control_raw(&sample, dir.path()),
            Err("control review raw digest mismatch".into())
        );
    }

    #[test]
    fn unobservable_usage_still_checks_digest_and_unknown_harness() {
        let raw = b"bad\n\xff\ntail";
        let mut sample = control_sample(UsageSourceKind::Unobservable, raw);
        let dir = tempfile::tempdir().unwrap();
        fs::write(raw_path(dir.path()), raw).unwrap();
        for harness in ["claude", "pi", "codex", "copilot", "agy"] {
            sample.agent_model.harness = harness.into();
            assert_eq!(verify_control_raw(&sample, dir.path()), Ok(()));
        }
        sample.agent_model.harness = "unknown".into();
        assert_eq!(
            verify_control_raw(&sample, dir.path()),
            Err("control usage unobservable".into())
        );
        fs::write(raw_path(dir.path()), b"bad\n\xff\nother").unwrap();
        assert_eq!(
            verify_control_raw(&sample, dir.path()),
            Err("(u) raw_usage_digest".into())
        );
    }

    #[test]
    fn review_result_is_bound_to_candidate() {
        let mut sample = control_sample(UsageSourceKind::HarnessEvents, b"");
        sample.review = Some(thala_domain::measurement::ControlReviewRecord {
            candidate_commit: "a".repeat(40),
            reviewed_commit: "b".repeat(40),
            raw_usage_digest: "c".repeat(64),
            usage_source: UsageSourceKind::HarnessEvents,
            started_unix: 150,
            finished_unix: 180,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            requests: 0,
        });
        assert_eq!(
            verify_control_raw(&sample, Path::new("unread")),
            Err("control review candidate mismatch".into())
        );
    }

    fn raw_path(raw_dir: &Path) -> std::path::PathBuf {
        raw_dir.join("owner#repo#9.direct-subagent.jsonl")
    }

    /// 以 host 腳本的 `thala_ctl_m5_pair_run_record` 把 raw 事件檔轉成樣本，回傳樣本與 evidence 目錄。
    fn record_with_script(
        harness: &str,
        raw: &[u8],
        lines: u64,
        files: u64,
    ) -> (ControlSampleRecord, tempfile::TempDir) {
        let temp = tempfile::tempdir().expect("temporary fixture directory");
        let out = temp.path().join("out");
        let evidence = temp.path().join("evidence");
        fs::create_dir_all(&out).expect("out dir");
        fs::create_dir_all(&evidence).expect("evidence dir");
        fs::write(out.join("events.jsonl"), raw).expect("events");
        fs::write(
            out.join("result.json"),
            serde_json::json!({
                "harness_version": "1.0.0", "harness_exit": 0, "changed": true,
                "mergeable": true, "integration_gate_passed": true, "scratch_merged": true,
                "lines_changed": lines, "files_changed": files,
            })
            .to_string(),
        )
        .expect("result");
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/container/thala-ctl.d/m5-pair-run.sh");
        let status = std::process::Command::new("bash")
            .args([
                "-c",
                r#"source "$1"; shift; thala_ctl_m5_pair_run_record "$@""#,
                "record",
            ])
            .arg(script)
            .arg(&out)
            .arg(&evidence)
            .args([
                "control-group/owner#repo#9.json",
                "control-group/raw/owner#repo#9.direct-subagent.jsonl",
                "owner/repo",
                "9",
                "10",
                harness,
                "model-x",
                "sha256:image",
                &"a".repeat(40),
                "100",
                "200",
                "0",
                "claude/claude-sonnet-5-5",
                "true",
            ])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .expect("run record");
        assert!(status.status.success(), "{status:?}");
        let sample = serde_json::from_slice(
            &fs::read(evidence.join("control-group/owner#repo#9.json")).expect("sample"),
        )
        .expect("sample json");
        (sample, temp)
    }

    /// C-04：同一份 raw 經 host 腳本寫成樣本後，必須通過定稿的 `verify_control_raw`；
    /// 腳本在 python 內重現 `parse_claude_stream_json` 的規則，此測試守住兩者不分歧。
    #[test]
    fn m5_pair_run_record_matches_finalize_usage_parsing() {
        let result = |usage: &str, turns: &str| {
            format!(r#"{{"type":"result","num_turns":{turns},"usage":{usage}}}"#)
        };
        let full = r#"{"input_tokens":19,"output_tokens":7,"cache_read_input_tokens":11,"cache_creation_input_tokens":5}"#;
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("claude", format!("{}\n", result(full, "2")).into_bytes()),
            // 多個 result：取最後一個；空白行與 CRLF 不影響。
            (
                "claude",
                format!(
                    "{}\r\n\n  \n{{\"type\":\"assistant\"}}\n{}\n",
                    result(r#"{"input_tokens":1,"output_tokens":1,"cache_read_input_tokens":1,"cache_creation_input_tokens":1}"#, "9"),
                    result(full, "2")
                )
                .into_bytes(),
            ),
            // 缺欄位、非整數、負數、布林、浮點：解析器回 None，樣本須為 Unobservable 並全 0。
            ("claude", result(r#"{"input_tokens":1}"#, "1").into_bytes()),
            ("claude", result(&full.replace("19", "1.5"), "1").into_bytes()),
            ("claude", result(&full.replace("19", "-1"), "1").into_bytes()),
            ("claude", result(&full.replace("19", "true"), "1").into_bytes()),
            ("claude", result(full, "\"2\"").into_bytes()),
            ("claude", result(&full.replace("19", "18446744073709551616"), "1").into_bytes()),
            ("claude", result(&full.replace("19", "18446744073709551615"), "1").into_bytes()),
            // 沒有 result 事件、含壞行：整份無法解析。
            ("claude", b"{\"type\":\"system\"}\n".to_vec()),
            ("claude", format!("not json\n{}\n", result(full, "2")).into_bytes()),
            // 非 claude harness：沒有 parser，只能 Unobservable。
            ("pi", format!("{}\n", result(full, "2")).into_bytes()),
            ("copilot", Vec::new()),
        ];
        for (index, (harness, raw)) in cases.iter().enumerate() {
            let (sample, temp) = record_with_script(harness, raw, 1, 1);
            let raw_dir = temp.path().join("evidence/control-group/raw");
            assert_eq!(
                verify_control_raw(&sample, &raw_dir),
                Ok(()),
                "case {index} ({harness}) 樣本與定稿解析不一致"
            );
            let parsed = match *harness {
                "claude" => parse_harness_usage(HarnessKind::Claude, raw),
                _ => None,
            };
            match parsed {
                Some(usage) => {
                    assert_eq!(
                        sample.usage_source,
                        UsageSourceKind::HarnessEvents,
                        "case {index}"
                    );
                    assert_eq!(
                        (
                            sample.input_tokens,
                            sample.output_tokens,
                            sample.cache_read_tokens,
                            sample.cache_write_tokens,
                            sample.requests
                        ),
                        (
                            usage.input,
                            usage.output,
                            usage.cache_read,
                            usage.cache_write,
                            usage.requests
                        ),
                        "case {index}"
                    );
                }
                None => {
                    assert_eq!(
                        sample.usage_source,
                        UsageSourceKind::Unobservable,
                        "case {index}"
                    );
                    assert_eq!(
                        (
                            sample.input_tokens,
                            sample.output_tokens,
                            sample.cache_read_tokens,
                            sample.cache_write_tokens,
                            sample.requests
                        ),
                        (0, 0, 0, 0, 0),
                        "case {index}"
                    );
                }
            }
        }
    }

    /// C-04：size_bucket 依 m5-size-1（行數 ≤50／≤300／>300 × 檔數 ≤3／>3）；reviewer 與 first_review 照參數。
    #[test]
    fn m5_pair_run_record_size_bucket_follows_m5_size_1() {
        for (lines, files, expected) in [
            (0, 0, "lines_le50_files_le3"),
            (50, 3, "lines_le50_files_le3"),
            (51, 3, "lines_le300_files_le3"),
            (300, 3, "lines_le300_files_le3"),
            (301, 3, "lines_gt300_files_le3"),
            (50, 4, "lines_le50_files_gt3"),
            (300, 4, "lines_le300_files_gt3"),
            (301, 4, "lines_gt300_files_gt3"),
        ] {
            let (sample, _temp) = record_with_script("pi", b"", lines, files);
            assert_eq!(sample.size_bucket, expected, "{lines} 行 {files} 檔");
            assert_eq!(sample.reviewer.harness, "claude");
            assert_eq!(sample.reviewer.model, "claude-sonnet-5-5");
            assert!(sample.first_review_passed);
        }
    }

    /// F-BM8: parse raw harness events, bind the digest, and keep unobservable usage conservative.
    #[test]
    fn x7_control_usage_from_harness_event_file_with_digest_and_upper_bound() {
        let result = br#"{"type":"result","num_turns":1,"usage":{"input_tokens":1,"output_tokens":2,"cache_read_input_tokens":3,"cache_creation_input_tokens":4}}"#;
        let expected_event = br#"{"type":"result","num_turns":2,"usage":{"input_tokens":19,"output_tokens":7,"cache_read_input_tokens":11,"cache_creation_input_tokens":5}}"#;
        let bytes = [result.as_slice(), b"\n", expected_event.as_slice(), b"\n"].concat();
        let temp = tempfile::tempdir().expect("temporary fixture directory");
        let raw_dir = temp.path().join("raw");
        fs::create_dir(&raw_dir).expect("raw fixture directory");
        let sample = control_sample(UsageSourceKind::HarnessEvents, &bytes);
        assert_eq!(
            verify_control_raw(&sample, &raw_dir),
            Err("raw usage file missing".to_owned())
        );
        fs::write(raw_path(&raw_dir), &bytes).expect("write synthetic stream-json");

        let parsed = parse_harness_usage(HarnessKind::Claude, &bytes);
        assert_eq!(
            parsed,
            Some(UsageTotals {
                input: 19,
                output: 7,
                cache_read: 11,
                cache_write: 5,
                requests: 2,
            })
        );
        assert_eq!(parse_harness_usage(HarnessKind::Pi, &bytes), None);
        assert_eq!(parse_harness_usage(HarnessKind::Copilot, &bytes), None);
        assert_eq!(
            parse_harness_usage(
                HarnessKind::Claude,
                br#"{"type":"result","num_turns":1,"usage":{"input_tokens":1}}"#
            ),
            None
        );

        assert_eq!(verify_control_raw(&sample, &raw_dir), Ok(()));

        let mut mismatched = sample.clone();
        mismatched.input_tokens += 1;
        assert_eq!(
            verify_control_raw(&mismatched, &raw_dir),
            Err("control usage mismatch".to_owned())
        );

        let changed = [b" ".as_slice(), &bytes[1..]].concat();
        fs::write(raw_path(&raw_dir), &changed).expect("alter one byte");
        assert_eq!(
            verify_control_raw(&sample, &raw_dir),
            Err("(u) raw_usage_digest".to_owned())
        );

        let unparseable = b"not a harness event\n";
        fs::write(raw_path(&raw_dir), unparseable).expect("write unparseable event file");
        let unobservable = control_sample(UsageSourceKind::Unobservable, unparseable);
        assert_eq!(verify_control_raw(&unobservable, &raw_dir), Ok(()));
        let job = JobRef {
            job: JobId::from("synthetic-control"),
            attempt: 1,
        };
        let usage = UsageRecord {
            job: job.clone(),
            agent_model: AgentModel {
                harness: "pi".into(),
                model: "gemini-4-argon".into(),
            },
            source: UsageSourceKind::Unobservable,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cost_micros: None,
        };
        let table = PriceTableRecord {
            revision: "fixture".into(),
            effective_date: "2026-10-01".into(),
            currency: "USD".into(),
            entries: vec![PriceRecord {
                agent_model: usage.agent_model.clone(),
                input_micros_per_mtok: 2,
                output_micros_per_mtok: 10,
                cache_read_micros_per_mtok: 1,
                cache_write_micros_per_mtok: 5,
                per_request_micros: None,
            }],
        };
        let cost = normalized_cost(&[usage], &[(job, Units(32))], &table);
        assert_eq!(cost.estimated_jobs, 1);

        let self_reported = control_sample(UsageSourceKind::HarnessEvents, unparseable);
        assert_eq!(
            verify_control_raw(&self_reported, &raw_dir),
            Err("control usage unobservable".to_owned())
        );
    }
}
