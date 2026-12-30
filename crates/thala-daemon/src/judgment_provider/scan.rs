//! 外送與 shadow export 共用的機密／路徑掃描（規格 §4.11a、I-JP9、F-JPV14、F-SHD7）。
//!
//! 編排者 WP14-0 裁決 10：`outbound_secret_scan` 增加 `pub(crate)` 的 `SecretScanContext`。
//! 生產呼叫點（worker、export）在後續 WP14 子任務。

#![cfg_attr(not(test), allow(dead_code))]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use thala_domain::judgment_provider::JudgmentPayloadRefusalReason;

use crate::config::DaemonConfig;

/// 短於此長度的 env 值與無目錄的檔名不列入比對：`C`、`1`、`key` 這類值會命中任何 JSON，匯出將永遠被拒。
const MIN_LISTED_LEN: usize = 8;

/// 容器路徑前綴。job HOME、`THALA_HOST_ROOT` 與 `HOME` 由呼叫端經 `extra_prefixes` 帶入。
const CONTAINER_PATH_PREFIXES: &[&str] = &["/claim", "/run/thala", "/state"];

/// 前綴長度下限（去尾端分隔符後）：`/`、`/a` 這類過短前綴會命中幾乎所有路徑文字。
const MIN_ROOT_PREFIX_LEN: usize = 4;

/// 由設定的各根目錄推導的路徑前綴（預設值與容器預設相同，但非預設部署也會被涵蓋）。
///
/// 納入：state_dir、runtime_root、worktree_root、isolation_root、job_home_root、skill_mount_root、
/// skills_root、skill_cache_root、credential_source_home、release_root、credential_source_dir、
/// credential_cache_dir、candidate_test_root、job_tmp_root、attempt_objects_root、
/// release_probe_root、import_quarantine_root——全是會出現在外送文字的目錄根。
/// 不納入：state_db（是 state_dir 下的檔案，已被涵蓋）、monitor_endpoint（位址而非目錄）。
/// 必須是絕對路徑且去尾端分隔符後至少 `MIN_ROOT_PREFIX_LEN` 位元組，否則略過。
fn config_root_prefixes(config: &DaemonConfig) -> Vec<String> {
    let paths = &config.paths;
    [
        &paths.state_dir,
        &paths.runtime_root,
        &paths.worktree_root,
        &paths.isolation_root,
        &paths.job_home_root,
        &paths.skill_mount_root,
        &paths.skills_root,
        &paths.skill_cache_root,
        &paths.credential_source_home,
        &paths.release_root,
        &paths.credential_source_dir,
        &paths.credential_cache_dir,
        &paths.candidate_test_root,
        &paths.job_tmp_root,
        &paths.attempt_objects_root,
        &paths.release_probe_root,
        &paths.import_quarantine_root,
    ]
    .into_iter()
    .filter_map(|root| {
        let trimmed = root.trim_end_matches(['/', '\\']);
        (Path::new(trimmed).is_absolute() && trimmed.len() >= MIN_ROOT_PREFIX_LEN)
            .then(|| trimmed.to_owned())
    })
    .collect()
}

/// 已知 token 前綴（規格 §4.11a）。比對為子字串，空值不在此列。
const TOKEN_PREFIXES: &[&str] = &["ghp_", "github_pat_", "sk-", "AIza", "ya29."];

/// 物化憑證內容與路徑前綴。空秘密值與空前綴不參與比對。
pub(crate) struct SecretScanContext {
    secrets: Vec<Vec<u8>>,
    path_prefixes: Vec<String>,
    skipped_files: usize,
}

impl SecretScanContext {
    /// 讀取物化目錄下的一般檔內容，並附上容器路徑前綴與呼叫端給的前綴。
    ///
    /// 不跟隨目錄內的符號連結。讀取失敗的項目略過並計入 `skipped_files`，不 panic。
    pub(crate) fn from_dirs<P, S>(cred_dirs: &[P], extra_prefixes: &[S]) -> Self
    where
        P: AsRef<Path>,
        S: AsRef<str>,
    {
        let mut secrets = Vec::new();
        let mut skipped_files = 0;
        for dir in cred_dirs {
            load_tree(dir.as_ref(), &mut secrets, &mut skipped_files);
        }
        let mut path_prefixes =
            Vec::with_capacity(CONTAINER_PATH_PREFIXES.len() + extra_prefixes.len());
        path_prefixes.extend(CONTAINER_PATH_PREFIXES.iter().copied().map(str::to_owned));
        path_prefixes.extend(
            extra_prefixes
                .iter()
                .map(|prefix| prefix.as_ref().to_owned()),
        );
        Self {
            secrets,
            path_prefixes,
            skipped_files,
        }
    }

    /// 物化憑證的值，加上 job HOME、host 路徑、env 值與憑證檔名。掃描器以子字串比對 `extra_prefixes`，
    /// 所以 F-SHD7 列管的檔名與 env 值都走同一個入口，不另寫比對。
    pub(crate) fn for_config(
        config: &DaemonConfig,
        environment: &BTreeMap<String, String>,
    ) -> Self {
        let mut listed = config_root_prefixes(config);
        listed.extend(
            ["HOME", "THALA_HOST_ROOT"]
                .iter()
                .filter_map(|name| environment.get(*name))
                .filter(|value| value.len() > 1)
                .cloned(),
        );
        listed.extend(
            environment
                .values()
                .chain(config.inherited_env.values())
                .chain(
                    config
                        .api_profiles
                        .iter()
                        .flat_map(|profile| profile.provider_env.values()),
                )
                .filter(|value| value.len() >= MIN_LISTED_LEN)
                .cloned(),
        );
        let credential_files = config
            .harness_tables
            .iter()
            .flat_map(|table| table.credential_files.iter().map(String::as_str))
            .chain(
                config
                    .api_profiles
                    .iter()
                    .map(|profile| profile.key_file.as_str()),
            )
            .chain(
                config
                    .forge
                    .iter()
                    .chain(config.repos.iter().filter_map(|repo| repo.forge.as_ref()))
                    .map(|forge| forge.token_file.as_str()),
            )
            .chain(
                config
                    .judgment_providers
                    .iter()
                    .filter_map(|row| row.get("credential_file")?.as_str()),
            );
        for file in credential_files {
            if file.contains('/') {
                listed.push(file.to_owned());
            }
            let name = file.rsplit('/').next().unwrap_or(file);
            if name.len() >= MIN_LISTED_LEN {
                listed.push(name.to_owned());
            }
        }
        Self::from_dirs(&[&config.paths.credential_cache_dir], &listed)
    }

    /// 讀取失敗而略過的檔案數。
    pub(crate) fn skipped_files(&self) -> usize {
        self.skipped_files
    }
}

/// 命中秘密值、路徑前綴、絕對路徑片段或 token 前綴 → `SecretScanHit`。
pub(crate) fn outbound_secret_scan(
    body: &[u8],
    ctx: &SecretScanContext,
) -> Result<(), JudgmentPayloadRefusalReason> {
    if listed_hit(body, ctx) {
        return Err(JudgmentPayloadRefusalReason::SecretScanHit);
    }
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) {
        if value_hit(&value, ctx) {
            return Err(JudgmentPayloadRefusalReason::SecretScanHit);
        }
    } else if byte_has_absolute_path_fragment(body) {
        return Err(JudgmentPayloadRefusalReason::SecretScanHit);
    }
    Ok(())
}

fn load_tree(path: &Path, secrets: &mut Vec<Vec<u8>>, skipped: &mut usize) {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(_) => {
            *skipped += 1;
            return;
        }
    };
    if meta.is_dir() {
        read_directory(path, secrets, skipped);
        return;
    }
    if meta.is_file() {
        push_file(path, secrets, skipped);
    }
}

fn read_directory(path: &Path, secrets: &mut Vec<Vec<u8>>, skipped: &mut usize) {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(_) => {
            *skipped += 1;
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                *skipped += 1;
                continue;
            }
        };
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => {
                *skipped += 1;
                continue;
            }
        };
        if file_type.is_symlink() {
            continue;
        }
        let child = entry.path();
        if file_type.is_dir() {
            read_directory(&child, secrets, skipped);
        } else if file_type.is_file() {
            push_file(&child, secrets, skipped);
        }
    }
}

fn push_file(path: &Path, secrets: &mut Vec<Vec<u8>>, skipped: &mut usize) {
    match fs::read(path) {
        Ok(bytes) => {
            let secret = bytes.trim_ascii_end();
            if secret.len() >= 16 {
                secrets.push(secret.to_vec());
            }
        }
        Err(_) => *skipped += 1,
    }
}

// 逐個檢查解碼後的值，保留物件鍵由匯出端另行掃描的規則。
fn value_hit(value: &serde_json::Value, ctx: &SecretScanContext) -> bool {
    match value {
        serde_json::Value::String(text) => string_hit(text, ctx),
        serde_json::Value::Array(items) => items.iter().any(|item| value_hit(item, ctx)),
        serde_json::Value::Object(map) => map.values().any(|item| value_hit(item, ctx)),
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            false
        }
    }
}

fn listed_hit(haystack: &[u8], ctx: &SecretScanContext) -> bool {
    ctx.secrets
        .iter()
        .any(|secret| bytes_contain(haystack, secret))
        || ctx
            .path_prefixes
            .iter()
            .any(|prefix| bytes_contain(haystack, prefix.as_bytes()))
        || TOKEN_PREFIXES
            .iter()
            .any(|prefix| token_prefix_hit(haystack, prefix.as_bytes()))
}

fn token_prefix_hit(haystack: &[u8], prefix: &[u8]) -> bool {
    if prefix.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(offset) = memchr::memmem::find(&haystack[start..], prefix) {
        let index = start + offset;
        if index == 0 || !is_ascii_word_byte(haystack[index - 1]) {
            return true;
        }
        // 從下一個位元組繼續，才不會遺漏重疊的起點。
        start = index + 1;
    }
    false
}

fn is_ascii_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn string_hit(text: &str, ctx: &SecretScanContext) -> bool {
    listed_hit(text.as_bytes(), ctx) || byte_has_absolute_path_fragment(text.as_bytes())
}

/// 以 `/` 起首且其後還有另一個 `/` 的片段。位元組層等同出現至少兩個 `/`。
fn byte_has_absolute_path_fragment(bytes: &[u8]) -> bool {
    memchr::memchr_iter(b'/', bytes).nth(1).is_some()
}

fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && memchr::memmem::find(haystack, needle).is_some()
}

#[cfg(test)]
mod tests {
    /// 以容器預設 golden 設定為底，供各模組的路徑推導測試改寫 `paths`。
    fn golden_config(overrides: &[(&str, &str)]) -> crate::config::DaemonConfig {
        let mut raw: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/default-config.golden.json"
        ))
        .expect("golden");
        for (key, value) in overrides {
            raw["paths"][*key] = serde_json::json!(value);
        }
        serde_json::from_value(raw).expect("config")
    }

    #[cfg(unix)]
    #[test]
    fn m6_a2_scan_prefixes_cover_configured_roots() {
        let keys = [
            "state_dir",
            "worktree_root",
            "job_home_root",
            "credential_cache_dir",
            "credential_source_dir",
            "runtime_root",
            "candidate_test_root",
        ];
        let overrides: Vec<(String, String)> = keys
            .iter()
            .map(|key| (key.to_string(), format!("/synthetic-root/{key}/")))
            .collect();
        let refs: Vec<(&str, &str)> = overrides
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let config = golden_config(&refs);
        let ctx = SecretScanContext::for_config(&config, &std::collections::BTreeMap::new());
        for key in keys {
            let prefix = format!("/synthetic-root/{key}");
            assert!(ctx.path_prefixes.contains(&prefix), "{prefix}");
            // 單一片段（只有一個斜線）不會被兜底規則抓到，只能由前綴命中。
            let body = format!("\"{prefix}\"");
            assert!(super::listed_hit(body.as_bytes(), &ctx), "{prefix}");
        }
        assert!(ctx.path_prefixes.iter().any(|p| p == "/claim"));
    }

    #[test]
    fn m6_a2_scan_rejects_too_short_root_prefixes() {
        let config = golden_config(&[
            ("state_dir", "/"),
            ("worktree_root", "/a/"),
            ("runtime_root", "rel"),
        ]);
        let ctx = SecretScanContext::for_config(&config, &std::collections::BTreeMap::new());
        for bad in ["", "/", "/a", "rel"] {
            assert!(!ctx.path_prefixes.iter().any(|p| p == bad), "{bad:?}");
        }
    }

    use std::collections::BTreeSet;
    use std::fs;
    use std::path::PathBuf;

    use thala_domain::authorization::AgentModel;
    use thala_domain::capability::ShadowInputRecord;
    use thala_domain::digest::Digest;
    use thala_domain::ids::{ClaimId, Seq};
    use thala_domain::judgment::{JudgmentInput, JudgmentPoint, JudgmentRequest};
    use thala_domain::judgment_provider::{outbound_payload_for, JudgmentPayloadRefusalReason};
    use thala_domain::persona::Persona;
    use thala_domain::spec::{JevTypedFields, SizingInputs};
    use thala_domain::workflow::TaskClass;

    use super::{outbound_secret_scan, SecretScanContext};

    const SENTINEL: &str = "wp14-sentinel-value-9f3a";

    fn context(secrets: Vec<Vec<u8>>) -> SecretScanContext {
        SecretScanContext {
            secrets,
            path_prefixes: vec![
                "/claim".to_owned(),
                "/run/thala".to_owned(),
                "/state".to_owned(),
                "/tmp/wp14-job-home".to_owned(),
                "/tmp/wp14-host-root".to_owned(),
                "/tmp/wp14-home".to_owned(),
            ],
            skipped_files: 0,
        }
    }

    fn json_string(text: &str) -> Vec<u8> {
        serde_json::to_vec(&text).expect("json string")
    }

    fn agent(harness: &str, model: &str) -> AgentModel {
        AgentModel {
            harness: harness.to_owned(),
            model: model.to_owned(),
        }
    }

    fn shadow(point: JudgmentPoint, input: JudgmentInput) -> ShadowInputRecord {
        let request = JudgmentRequest {
            point,
            claim: Some(ClaimId::from("claim-secret-name")),
            input,
        };
        ShadowInputRecord {
            id: "shadow-1".to_owned(),
            claim: ClaimId::from("claim-secret-name"),
            job: None,
            request_digest: Digest::of(&request),
            request,
            actual: serde_json::json!({"selected": "pi:gemini-4-argon"}),
            feature_schema_revision: "f1".to_owned(),
            recorded_unix: 1,
            recorded_seq: Seq(1),
        }
    }

    /// 四個決策點的合法外送 body。sizing 的路徑與自由文字只留在輸入，不得出現在序列化結果。
    fn legitimate_bodies() -> Vec<Vec<u8>> {
        let priced: BTreeSet<String> = ["gemini-4-argon", "claude-haiku-5-5", "mai-code-1.1-flash"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let inputs = [
            shadow(
                JudgmentPoint::AgentModelSelection,
                JudgmentInput::AgentSelection {
                    persona: Persona::Builder,
                    eligible: vec![
                        agent("pi", "gemini-4-argon"),
                        agent("claude", "claude-haiku-5-5"),
                    ],
                },
            ),
            shadow(
                JudgmentPoint::SizingAndUsageForecast,
                JudgmentInput::Sizing(JevTypedFields {
                    task_class: Some(TaskClass::Research),
                    sizing_inputs: Some(SizingInputs {
                        criteria_count: 3,
                        touched_areas: vec![
                            "/claim/private/path".to_owned(),
                            "src/lib.rs".to_owned(),
                        ],
                    }),
                    uncertainty: Some("free text uncertainty".to_owned()),
                    candidate_context: Some("free text context".to_owned()),
                    agent_model_context: vec![agent("pi", "gemini-4-argon")],
                }),
            ),
            shadow(
                JudgmentPoint::CostControlOptionEvaluation,
                JudgmentInput::Opaque(
                    serde_json::json!([[{"harness": "pi", "model": "gemini-4-argon"}, 1_200]]),
                ),
            ),
            shadow(
                JudgmentPoint::ModelCapabilityEvidence,
                JudgmentInput::Opaque(serde_json::json!({
                    "builder": {"harness": "claude", "model": "claude-haiku-5-5"},
                    "reviewer": {"harness": "copilot", "model": "mai-code-1.1-flash"},
                    "quality": [4, 5, 3, 4],
                    "first_review_pass": true
                })),
            ),
        ];
        inputs
            .iter()
            .map(|input| {
                let body = outbound_payload_for(input, &priced).expect("legitimate outbound");
                serde_json::to_vec(&body).expect("serialize outbound")
            })
            .collect()
    }

    #[test]
    fn m5_wp14_scan_hits_secret_path_and_token_prefix() {
        let ctx = context(vec![SENTINEL.as_bytes().to_vec()]);
        let probes = [
            SENTINEL,
            "/claim/c1/x",
            "/run/thala/cred/jev/key",
            "ghp_abc",
            "sk-xyz",
            // 下列探針各自只會命中一類規則，少做一類就會紅。
            "/state",
            "/tmp/wp14-job-home",
            "/opt/not-listed/file",
            "github_pat_abc",
            "AIzaFakeKey",
            "ya29.fake",
        ];
        for probe in probes {
            assert_eq!(
                outbound_secret_scan(&json_string(probe), &ctx),
                Err(JudgmentPayloadRefusalReason::SecretScanHit),
                "{probe}"
            );
        }

        let bodies = legitimate_bodies();
        assert_eq!(bodies.len(), 4);
        let points: Vec<_> = bodies
            .iter()
            .map(|body| {
                let value: serde_json::Value = serde_json::from_slice(body).expect("json");
                value["point"].as_str().expect("point").to_owned()
            })
            .collect();
        assert_eq!(
            points,
            vec![
                "agent_model_selection",
                "sizing_and_usage_forecast",
                "cost_control_option_evaluation",
                "model_capability_evidence",
            ]
        );
        for body in &bodies {
            let text = std::str::from_utf8(body).expect("utf-8");
            assert!(!text.contains("/claim"), "{text}");
            assert!(!text.contains(SENTINEL), "{text}");
            assert_eq!(outbound_secret_scan(body, &ctx), Ok(()), "{text}");
        }

        let patched = std::str::from_utf8(&bodies[0])
            .expect("utf-8")
            .replace("gemini-4-argon", SENTINEL);
        assert_eq!(
            outbound_secret_scan(patched.as_bytes(), &ctx),
            Err(JudgmentPayloadRefusalReason::SecretScanHit)
        );
    }

    #[test]
    fn scan_preserves_byte_matches_and_checks_every_boundary() {
        assert!(!super::token_prefix_hit(b"input", b""));
        assert!(!super::bytes_contain(b"input", b""));
        assert!(!super::bytes_contain(b"abc", b"abcd"));
        assert!(super::bytes_contain(b"a\x00\xff", b"\x00\xff"));
        assert!(super::token_prefix_hit(b"xa-a-a", b"a-a"));
        assert!(!super::token_prefix_hit(b"xa-a", b"a-a"));
        for prefix in super::TOKEN_PREFIXES {
            for byte in u8::MIN..=u8::MAX {
                let bytes = [&[byte][..], prefix.as_bytes()].concat();
                assert_eq!(
                    super::token_prefix_hit(&bytes, prefix.as_bytes()),
                    !(byte.is_ascii_alphanumeric() || byte == b'_')
                );
            }
        }
    }

    #[test]
    fn scan_handles_nested_escaped_strings_without_combining_siblings() {
        let ctx = context(vec![SENTINEL.as_bytes().to_vec()]);
        assert_eq!(
            outbound_secret_scan(
                br#"{"key":[true,null,1,{"v":"\u002frun\u002fthala"}]}"#,
                &ctx
            ),
            Err(JudgmentPayloadRefusalReason::SecretScanHit)
        );
        assert_eq!(
            outbound_secret_scan(br#"{"a":[{"b":"one/two"},"three/four"]}"#, &ctx),
            Ok(())
        );
        assert_eq!(
            outbound_secret_scan(b"\xff/one/two", &ctx),
            Err(JudgmentPayloadRefusalReason::SecretScanHit)
        );
    }

    #[test]
    fn m5_wp14_scan_token_prefix_requires_boundary() {
        let ctx = context(Vec::new());
        for probe in [
            "task-1", "risk-2", "disk-3", "xsk-abc", "_sk-abc", "9sk-abc", "xghp_abc",
        ] {
            assert_eq!(
                outbound_secret_scan(&json_string(probe), &ctx),
                Ok(()),
                "{probe}"
            );
        }
        for probe in [
            "sk-abc",
            "key=sk-abc",
            "\"sk-abc",
            " sk-abc",
            "ghp_abc",
            "=github_pat_abc",
            "(AIzaFakeKey",
            ".ya29.fake",
        ] {
            assert_eq!(
                outbound_secret_scan(&json_string(probe), &ctx),
                Err(JudgmentPayloadRefusalReason::SecretScanHit),
                "{probe}"
            );
        }
    }

    #[test]
    fn m5_wp14_scan_secret_file_trailing_newline() {
        let root = tempfile::tempdir().expect("tempdir");
        let creds = root.path().join("creds");
        fs::create_dir(&creds).expect("creds");
        fs::write(creds.join("key"), b"secret-value-at-least-16\n  \t").expect("key");
        fs::write(creds.join("short"), b"short\n").expect("short key");
        fs::write(creds.join("empty"), b"\n \t").expect("empty key");

        let ctx = SecretScanContext::from_dirs(&[creds.as_path()], &[] as &[&str]);
        assert_eq!(ctx.secrets, vec![b"secret-value-at-least-16".to_vec()]);
        assert_eq!(
            outbound_secret_scan(&json_string("body: secret-value-at-least-16"), &ctx),
            Err(JudgmentPayloadRefusalReason::SecretScanHit)
        );
    }

    #[test]
    fn m5_wp14_scan_empty_secret_never_matches_everything() {
        let ctx = context(vec![Vec::new(), SENTINEL.as_bytes().to_vec()]);
        for body in legitimate_bodies() {
            assert_eq!(outbound_secret_scan(&body, &ctx), Ok(()));
        }
        assert_eq!(
            outbound_secret_scan(&json_string(SENTINEL), &ctx),
            Err(JudgmentPayloadRefusalReason::SecretScanHit)
        );

        let root = tempfile::tempdir().expect("tempdir");
        let creds = root.path().join("creds");
        let outside = root.path().join("outside");
        fs::create_dir(&creds).expect("creds");
        fs::create_dir(&outside).expect("outside");
        fs::write(creds.join("empty.key"), b"").expect("empty key");
        fs::create_dir(creds.join("jev")).expect("jev dir");
        fs::write(creds.join("jev").join("key"), SENTINEL.as_bytes()).expect("jev key");
        fs::write(outside.join("secret"), b"outside-sentinel-zz").expect("outside");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("secret"), creds.join("link.key"))
            .expect("symlink");

        let loaded = SecretScanContext::from_dirs(&[creds.as_path()], &["/tmp/wp14-job-home"]);
        assert_eq!(loaded.skipped_files(), 0);
        assert!(!loaded.secrets.iter().any(Vec::is_empty));
        assert!(loaded
            .secrets
            .iter()
            .any(|secret| secret == SENTINEL.as_bytes()));
        assert!(!loaded
            .secrets
            .iter()
            .any(|secret| secret == b"outside-sentinel-zz"));
        assert!(loaded.path_prefixes.iter().any(|prefix| prefix == "/claim"));
        assert!(loaded
            .path_prefixes
            .iter()
            .any(|prefix| prefix == "/run/thala"));
        assert!(loaded.path_prefixes.iter().any(|prefix| prefix == "/state"));
        assert!(loaded
            .path_prefixes
            .iter()
            .any(|prefix| prefix == "/tmp/wp14-job-home"));
        for body in legitimate_bodies() {
            assert_eq!(outbound_secret_scan(&body, &loaded), Ok(()));
        }
        assert_eq!(
            outbound_secret_scan(&json_string(SENTINEL), &loaded),
            Err(JudgmentPayloadRefusalReason::SecretScanHit)
        );
        assert_eq!(
            outbound_secret_scan(&json_string("outside-sentinel-zz"), &loaded),
            Ok(())
        );

        let missing: PathBuf = root.path().join("missing-cred-dir");
        let skipped = SecretScanContext::from_dirs(&[missing.as_path()], &[] as &[&str]);
        assert_eq!(skipped.skipped_files(), 1);
        assert!(skipped.secrets.is_empty());
    }
}
