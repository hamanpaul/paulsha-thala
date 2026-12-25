//! M5 WP9：pi Vertex（google-vertex／gemini-4-argon）與 429 限流冷卻。
//! 本檔為 wrapper 與 defaults 的整合測試檔（F-VTX5，WP9-10 會續寫）。
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[path = "fixtures/m5_pi_sp2.rs"]
mod sp2;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct WrapperHarness {
    temp: tempfile::TempDir,
    wrapper_path: PathBuf,
    probe_log_dir: PathBuf,
}

impl WrapperHarness {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        fs::create_dir_all(home.join("pi")).unwrap();

        let probe_log_dir = temp.path().join("probe_log");
        fs::create_dir_all(&probe_log_dir).unwrap();

        let probe_script = temp.path().join("pi-probe.sh");
        let probe_content = format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$@\" > \"{}/argv.txt\"\n\
             env > \"{}/env.txt\"\n\
             printf 'PROBE_EXECUTED\\n'\n",
            probe_log_dir.display(),
            probe_log_dir.display()
        );
        fs::write(&probe_script, probe_content).unwrap();

        let raw_wrapper =
            fs::read_to_string(repo_root().join("docker/harness/pi-wrapper.sh")).unwrap();
        let exec_target = "exec \"${harness_root%/*}/node/bin/node\" \"$harness_root/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js\" \"$@\"";
        assert!(
            raw_wrapper.contains(exec_target),
            "wrapper must contain the node exec line"
        );

        let patched_wrapper = raw_wrapper.replace(
            exec_target,
            &format!("exec /bin/sh {} \"$@\"", probe_script.display()),
        );

        let wrapper_path = temp.path().join("pi-wrapper.sh");
        fs::write(&wrapper_path, patched_wrapper).unwrap();

        Self {
            temp,
            wrapper_path,
            probe_log_dir,
        }
    }

    fn home_dir(&self) -> PathBuf {
        self.temp.path().join("home")
    }

    fn run(
        &self,
        args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> (
        Output,
        Option<BTreeMap<String, String>>,
        Vec<String>,
        String,
    ) {
        self.run_at_home(&self.home_dir(), args, extra_env)
    }

    /// Run the wrapper with an explicit HOME (used by the grant→wrapper integration test, where
    /// HOME is the job HOME that Thala's credential grant materialized the Vertex key into).
    fn run_at_home(
        &self,
        home: &Path,
        args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> (
        Output,
        Option<BTreeMap<String, String>>,
        Vec<String>,
        String,
    ) {
        let argv_file = self.probe_log_dir.join("argv.txt");
        let env_file = self.probe_log_dir.join("env.txt");
        let _ = fs::remove_file(&argv_file);
        let _ = fs::remove_file(&env_file);

        let mut cmd = Command::new("/bin/sh");
        cmd.arg(&self.wrapper_path)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home);

        for (k, v) in extra_env {
            cmd.env(k, v);
        }

        let output = cmd.output().unwrap();

        let raw_env = if env_file.exists() {
            fs::read_to_string(&env_file).unwrap()
        } else {
            String::new()
        };

        let env_map = if env_file.exists() {
            let mut map = BTreeMap::new();
            for line in raw_env.lines() {
                if let Some((k, v)) = line.split_once('=') {
                    map.insert(k.to_string(), v.to_string());
                }
            }
            Some(map)
        } else {
            None
        };

        let argv_lines = if argv_file.exists() {
            let content = fs::read_to_string(&argv_file).unwrap();
            content.lines().map(|s| s.to_string()).collect()
        } else {
            Vec::new()
        };

        (output, env_map, argv_lines, raw_env)
    }
}

/// 審查 #6（m5-owner-40）：API key 模式不需 project／location，但 owner 設定的
/// GOOGLE_CLOUD_LOCATION（us-central1 再現 404 時改為 global）必須照傳給 pi；未設時不得補上。
#[test]
fn s17_1_pi_vertex_api_key_mode_passes_owner_location_through() {
    let harness = WrapperHarness::new();
    let home = harness.home_dir();
    let api_key = "AIzaSyD-1234567890abcdefghijklmnop";
    fs::write(home.join("pi/vertex-key"), format!("{api_key}\n")).unwrap();
    let args = [
        "--provider",
        "google-vertex",
        "--model",
        "gemini-4-argon",
        "--mode",
        "json",
    ];

    // (a) owner 設 global → 子程序環境含 GOOGLE_CLOUD_LOCATION=global；project 仍被移除。
    let (output_a, env_a, argv_a, _) = harness.run(
        &args,
        &[
            ("GOOGLE_CLOUD_PROJECT", "stale-project"),
            ("GOOGLE_CLOUD_LOCATION", "global"),
        ],
    );
    assert!(
        output_a.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output_a.stderr)
    );
    let env_map_a = env_a.expect("probe should have executed for valid API key");
    sp2::assert_vertex_client(&env_map_a, &argv_a);
    assert_eq!(
        env_map_a.get("GOOGLE_CLOUD_LOCATION").map(String::as_str),
        Some("global")
    );
    assert!(!env_map_a.contains_key("GOOGLE_CLOUD_PROJECT"));
    assert_eq!(
        env_map_a.get("GOOGLE_CLOUD_API_KEY").map(String::as_str),
        Some(api_key)
    );

    // (b) owner 未設 LOCATION → 子程序環境不含 GOOGLE_CLOUD_LOCATION。
    let (output_b, env_b, argv_b, _) =
        harness.run(&args, &[("GOOGLE_CLOUD_PROJECT", "stale-project")]);
    assert!(
        output_b.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output_b.stderr)
    );
    let env_map_b = env_b.expect("probe should have executed for valid API key");
    sp2::assert_vertex_client(&env_map_b, &argv_b);
    assert!(!env_map_b.contains_key("GOOGLE_CLOUD_LOCATION"));
    assert!(!env_map_b.contains_key("GOOGLE_CLOUD_PROJECT"));
}

/// F-VTX5: fake pi 記錄環境與 argv → key 只在 SP2 確認的變數；argv／stderr 無 key。
#[test]
fn s17_1_pi_wrapper_maps_endpoint_env_without_argv_secret() {
    let harness = WrapperHarness::new();
    let home = harness.home_dir();

    // -------------------------------------------------------------------------
    // (a) API key 形狀：
    //     fake 看到 GOOGLE_CLOUD_API_KEY＝key；
    //     unset project/location/credentials；
    //     argv 與 stderr 都不含 key 字串。
    // -------------------------------------------------------------------------
    let api_key = "AIzaSyD-1234567890abcdefghijklmnop";
    fs::write(home.join("pi/vertex-key"), format!("{api_key}\n")).unwrap();

    let (output_a, env_a, argv_a, _) = harness.run(
        &[
            "--provider",
            "google-vertex",
            "--model",
            "gemini-4-argon",
            "--mode",
            "json",
        ],
        &[
            ("GOOGLE_CLOUD_PROJECT", "stale-project"),
            ("GOOGLE_CLOUD_LOCATION", "stale-location"),
            ("ANTHROPIC_AUTH_TOKEN", "stale-anthropic"),
        ],
    );
    assert!(
        output_a.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output_a.stderr)
    );
    let env_map_a = env_a.expect("probe should have executed for valid API key");
    sp2::assert_vertex_client(&env_map_a, &argv_a);
    assert_eq!(
        env_map_a.get("GOOGLE_CLOUD_API_KEY").map(String::as_str),
        Some(api_key)
    );
    assert!(!env_map_a.contains_key("GOOGLE_APPLICATION_CREDENTIALS"));
    assert!(!env_map_a.contains_key("GOOGLE_CLOUD_PROJECT"));
    // API key 模式保留 owner 設定的 LOCATION（審查 #6；m5-owner-40）
    assert_eq!(
        env_map_a.get("GOOGLE_CLOUD_LOCATION").map(String::as_str),
        Some("stale-location")
    );
    assert!(!env_map_a.contains_key("ANTHROPIC_AUTH_TOKEN"));
    assert_eq!(env_map_a.get("PI_OFFLINE").map(String::as_str), Some("1"));
    assert!(
        !argv_a.iter().any(|a| a.contains(api_key)),
        "argv must not contain api_key: {argv_a:?}"
    );
    assert!(
        !String::from_utf8_lossy(&output_a.stderr).contains(api_key),
        "stderr must not contain api_key"
    );

    // -------------------------------------------------------------------------
    // (b) 服務帳號 JSON：
    //     看到 GOOGLE_APPLICATION_CREDENTIALS 指向 $HOME/pi/vertex-key；
    //     環境變數中沒有 JSON 內容；
    //     argv 與 stderr 都不含 key 字串。
    // -------------------------------------------------------------------------
    let sa_secret = "MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQCfakekeycontent";
    let sa_json = format!(
        "{{\n  \"type\": \"service_account\",\n  \"project_id\": \"vertex-test-prj\",\n  \"private_key\": \"{}\"\n}}\n",
        sa_secret
    );
    fs::write(home.join("pi/vertex-key"), &sa_json).unwrap();

    let (output_b, env_b, argv_b, raw_env_b) = harness.run(
        &[
            "--provider",
            "google-vertex",
            "--model",
            "gemini-4-argon",
            "--mode",
            "json",
        ],
        &[
            ("GOOGLE_CLOUD_PROJECT", "vertex-test-prj"),
            ("GOOGLE_CLOUD_LOCATION", "us-central1"),
            ("GOOGLE_CLOUD_API_KEY", "stale-key"),
            ("ANTHROPIC_AUTH_TOKEN", "stale-anthropic"),
        ],
    );
    assert!(
        output_b.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output_b.stderr)
    );
    let env_map_b = env_b.expect("probe should have executed for service account JSON");
    sp2::assert_vertex_client(&env_map_b, &argv_b);
    let expected_sa_path = home.join("pi/vertex-key");
    assert_eq!(
        env_map_b
            .get("GOOGLE_APPLICATION_CREDENTIALS")
            .map(String::as_str),
        Some(expected_sa_path.to_str().unwrap())
    );
    assert_eq!(
        env_map_b.get("GOOGLE_CLOUD_PROJECT").map(String::as_str),
        Some("vertex-test-prj")
    );
    assert_eq!(
        env_map_b.get("GOOGLE_CLOUD_LOCATION").map(String::as_str),
        Some("us-central1")
    );
    assert!(!env_map_b.contains_key("GOOGLE_CLOUD_API_KEY"));
    assert!(!env_map_b.contains_key("ANTHROPIC_AUTH_TOKEN"));
    assert_eq!(env_map_b.get("PI_OFFLINE").map(String::as_str), Some("1"));
    // 環境變數中不得包含 JSON 內容
    assert!(
        !raw_env_b.contains(sa_secret),
        "raw environment must not contain private key secret"
    );
    assert!(
        !raw_env_b.contains("service_account"),
        "raw environment must not contain service_account marker from json"
    );
    assert!(
        !argv_b.iter().any(|a| a.contains(sa_secret)),
        "argv must not contain sa_secret"
    );
    assert!(
        !String::from_utf8_lossy(&output_b.stderr).contains(sa_secret),
        "stderr must not contain sa_secret"
    );

    // -------------------------------------------------------------------------
    // (c) `--provider anthropic`：
    //     與舊行為相同（ANTHROPIC_AUTH_TOKEN，可寫 models.json workspace header）；
    //     不得看到 GOOGLE_* 的 key。
    // -------------------------------------------------------------------------
    let anthropic_token = "sk-ant-api03-fixture-token-value";
    fs::write(home.join("pi/key"), format!("{anthropic_token}\n")).unwrap();
    fs::write(home.join("pi/workspace-id"), b"wrkspc_anthropic_test_01\n").unwrap();

    let (output_c, env_c, _, _) = harness.run(
        &["--provider", "anthropic", "--mode", "json"],
        &[
            ("GOOGLE_CLOUD_API_KEY", "leaked-api-key"),
            ("GOOGLE_APPLICATION_CREDENTIALS", "/leaked/credentials.json"),
        ],
    );
    assert!(
        output_c.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output_c.stderr)
    );
    let env_map_c = env_c.expect("probe should have executed for anthropic provider");
    assert_eq!(
        env_map_c.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
        Some(anthropic_token)
    );
    assert!(!env_map_c.contains_key("GOOGLE_CLOUD_API_KEY"));
    assert!(!env_map_c.contains_key("GOOGLE_APPLICATION_CREDENTIALS"));
    let models_json = home.join(".pi/agent/models.json");
    assert!(
        models_json.is_file(),
        "models.json should be written for anthropic"
    );

    // -------------------------------------------------------------------------
    // (d) vertex 但缺 key：
    //     exit 78 且訊息含 config invalid；fake 不執行。
    // -------------------------------------------------------------------------
    fs::remove_file(home.join("pi/vertex-key")).unwrap();
    let (output_d, env_d, _, _) =
        harness.run(&["--provider", "google-vertex", "--mode", "json"], &[]);
    assert_eq!(output_d.status.code(), Some(78));
    assert!(
        String::from_utf8_lossy(&output_d.stderr).contains("config invalid"),
        "stderr should say config invalid: {}",
        String::from_utf8_lossy(&output_d.stderr)
    );
    assert!(
        env_d.is_none(),
        "probe must not run when vertex key is missing"
    );

    // -------------------------------------------------------------------------
    // 邊界與反例：
    // (e) 服務帳號 JSON 但缺少 GOOGLE_CLOUD_PROJECT 或 GOOGLE_CLOUD_LOCATION → 78
    // -------------------------------------------------------------------------
    fs::write(home.join("pi/vertex-key"), &sa_json).unwrap();
    let (output_e1, env_e1, _, _) = harness.run(
        &["--provider", "google-vertex"],
        &[("GOOGLE_CLOUD_LOCATION", "us-central1")], // 缺 PROJECT
    );
    assert_eq!(output_e1.status.code(), Some(78));
    assert!(String::from_utf8_lossy(&output_e1.stderr).contains("config invalid"));
    assert!(env_e1.is_none());

    let (output_e2, env_e2, _, _) = harness.run(
        &["--provider", "google-vertex"],
        &[("GOOGLE_CLOUD_PROJECT", "vertex-test-prj")], // 缺 LOCATION
    );
    assert_eq!(output_e2.status.code(), Some(78));
    assert!(String::from_utf8_lossy(&output_e2.stderr).contains("config invalid"));
    assert!(env_e2.is_none());

    // (f) 非法 API key（不符合 [A-Za-z0-9._~+/=-]{16,512} 或多行）→ 78
    for bad_key in [
        "short",                                    // 長度 < 16
        "has spaces in the middle of key 12345678", // 含有空白
        "invalid@char!notallowed1234567890",        // 不合字元集
        "line111111111111111\nline222222222222222", // 多行
    ] {
        fs::write(home.join("pi/vertex-key"), bad_key).unwrap();
        let (output_f, env_f, _, _) = harness.run(&["--provider", "google-vertex"], &[]);
        assert_eq!(
            output_f.status.code(),
            Some(78),
            "bad_key {bad_key:?} should yield 78"
        );
        assert!(String::from_utf8_lossy(&output_f.stderr).contains("config invalid"));
        assert!(env_f.is_none());
    }

    // (g) vertex-key 為 symlink → 78
    fs::remove_file(home.join("pi/vertex-key")).unwrap();
    let external_key = harness.temp.path().join("external-key");
    fs::write(&external_key, format!("{api_key}\n")).unwrap();
    symlink(&external_key, home.join("pi/vertex-key")).unwrap();
    let (output_g, env_g, _, _) = harness.run(&["--provider", "google-vertex"], &[]);
    assert_eq!(output_g.status.code(), Some(78));
    assert!(String::from_utf8_lossy(&output_g.stderr).contains("config invalid"));
    assert!(env_g.is_none());
}

/// F-VTX5 反例（審查 #7）：繞過 sync-creds、直接把使用者 ADC（`authorized_user`）或無 `type`
/// 的 JSON 放進 pi/vertex-key → wrapper 必須 exit 78 並說明原因，fake pi 不執行，錯誤訊息不含秘密。
#[test]
fn s17_1_pi_wrapper_rejects_non_service_account_json() {
    let harness = WrapperHarness::new();
    let home = harness.home_dir();

    let refresh_secret = "1//0fixture-refresh-token-secret-value";
    let authorized_user_json = format!(
        "{{\n  \"type\": \"authorized_user\",\n  \"client_id\": \"fixture.apps.googleusercontent.com\",\n  \"client_secret\": \"fixture-client-secret\",\n  \"refresh_token\": \"{refresh_secret}\"\n}}\n"
    );
    let typeless_json =
        "{\n  \"project_id\": \"vertex-test-prj\",\n  \"private_key\": \"fixture\"\n}\n";
    let private_fragment = "fixture-private-fragment-9x";
    let nested_type_json = format!(
        "{{\"type\":\"authorized_user\",\"extra\":{{\"type\":\"service_account\"}},\"private_key\":\"{private_fragment}\"}}"
    );
    let duplicate_type_service_account_first = format!(
        "{{\"type\":\"service_account\",\"type\":\"authorized_user\",\"private_key\":\"{private_fragment}\"}}"
    );
    let duplicate_type_authorized_user_first = format!(
        "{{\"type\":\"authorized_user\",\"type\":\"service_account\",\"private_key\":\"{private_fragment}\"}}"
    );
    let malformed_json =
        format!("{{\"type\":\"service_account\",\"private_key\":\"{private_fragment}\"");
    let array_json =
        format!("[{{\"type\":\"service_account\",\"private_key\":\"{private_fragment}\"}}]");

    for (label, body) in [
        ("authorized_user ADC", authorized_user_json.as_str()),
        ("typeless JSON", typeless_json),
        ("nested service_account type", nested_type_json.as_str()),
        (
            "duplicate type with service_account first",
            duplicate_type_service_account_first.as_str(),
        ),
        (
            "duplicate type with authorized_user first",
            duplicate_type_authorized_user_first.as_str(),
        ),
        ("malformed JSON", malformed_json.as_str()),
        ("top-level array", array_json.as_str()),
    ] {
        fs::write(home.join("pi/vertex-key"), body).unwrap();
        let (output, env, argv, _) = harness.run(
            &["--provider", "google-vertex", "--mode", "json"],
            &[
                ("GOOGLE_CLOUD_PROJECT", "vertex-test-prj"),
                ("GOOGLE_CLOUD_LOCATION", "us-central1"),
            ],
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(78), "{label} must exit 78");
        assert!(
            stderr.contains("config invalid") && stderr.contains("service_account"),
            "{label}: stderr should name the reason: {stderr}"
        );
        assert!(
            !stderr.contains(refresh_secret),
            "{label}: stderr leaked secret"
        );
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains(refresh_secret),
            "{label}: stdout leaked secret"
        );
        assert!(
            !stderr.contains(private_fragment),
            "{label}: stderr leaked private key fragment"
        );
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains(private_fragment),
            "{label}: stdout leaked private key fragment"
        );
        assert!(env.is_none(), "{label}: probe must not run");
        assert!(argv.is_empty(), "{label}: probe argv must not be recorded");
    }
}

/// F-VTX9: 既有 Anthropic 路徑行為不變回歸（共同）：
/// 執行 generate-default-config.py 到暫存檔，解析後斷言：
/// (a) 兩 profile 的 models 不重疊且 validate 通過；
/// (b) anthropic 列各欄位與改動前逐欄相同（pi/key、claude-haiku-5-5、72_000 limit）；
/// (c) 以此設定對 claude-haiku-5-5 展開 launch argv（呼叫 WP9-4 的 helper）與 M4 的期望完全相同（--provider anthropic）；
/// (d) M4 既有 pi 相關測試（cred_grant、discovery、vendor_harness 的 pi 案例）回歸守護。
#[test]
fn s17_1_pi_anthropic_path_unchanged_regression() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("daemon.json");
    let result = Command::new("python3")
        .arg(repo_root().join("docker/generate-default-config.py"))
        .arg(repo_root().join("crates/thala-daemon/harness"))
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "generate-default-config.py failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );

    let config = thala_daemon::config::load_config(&output).expect("default config loads");

    // (a) 兩 profile 的 models 不重疊且 validate 通過
    assert_eq!(
        config.api_profiles.len(),
        2,
        "default config must ship two api profiles"
    );
    let mut all_models = std::collections::BTreeSet::new();
    for profile in &config.api_profiles {
        for model in &profile.models {
            assert!(
                all_models.insert(model),
                "model {model} is duplicated across profiles"
            );
        }
    }
    assert!(config.validate().is_ok(), "config.validate() must pass");

    // (b) anthropic 列各欄位與改動前逐欄相同（pi/key、claude-haiku-5-5、72_000 limit）
    let anthropic = config
        .api_profiles
        .iter()
        .find(|p| p.profile == "anthropic")
        .expect("anthropic profile must exist");
    assert_eq!(
        anthropic.endpoint,
        thala_domain::agent::ApiEndpointKind::Anthropic
    );
    assert_eq!(anthropic.base_url, "https://api.anthropic.com");
    assert_eq!(anthropic.models, ["claude-haiku-5-5"]);
    assert_eq!(anthropic.key_file, "pi/key");
    assert_eq!(
        anthropic.unit_kind,
        thala_domain::budget::BudgetUnitKind::KiloTokens
    );
    assert_eq!(
        anthropic.reserve_units_per_job,
        thala_domain::budget::Units(200)
    );
    assert_eq!(anthropic.budget_version, 1);
    assert_eq!(
        config.api_budget_limits.get("anthropic"),
        Some(&thala_domain::budget::Units(72_000))
    );

    // 檢查 google-vertex profile 預期結構
    let vertex = config
        .api_profiles
        .iter()
        .find(|p| p.profile == "google-vertex")
        .expect("google-vertex profile must exist");
    assert_eq!(
        vertex.endpoint,
        thala_domain::agent::ApiEndpointKind::GoogleVertex
    );
    assert!(
        !vertex.base_url.is_empty(),
        "base_url must be a non-empty recorded string"
    );
    assert_eq!(vertex.models, ["gemini-4-argon"]);
    assert_eq!(vertex.key_file, "pi/vertex-key");
    assert_eq!(
        vertex.unit_kind,
        thala_domain::budget::BudgetUnitKind::KiloTokens
    );
    assert_eq!(
        vertex.reserve_units_per_job,
        thala_domain::budget::Units(200)
    );
    assert_eq!(vertex.budget_version, 1);
    assert!(
        vertex.provider_env.is_empty(),
        "provider_env must default to empty map"
    );
    assert_eq!(
        config.api_budget_limits.get("google-vertex"),
        None,
        "vertex should not have default budget limit (Q-A12)"
    );

    // (c) 以此設定對 claude-haiku-5-5 展開 launch argv（呼叫 WP9-4 的 helper）與 M4 的期望完全相同（--provider anthropic）
    let pi_table = config
        .harness_tables
        .iter()
        .find(|t| t.harness == thala_domain::agent::HarnessKind::Pi)
        .expect("pi harness table must exist");
    let expanded_argv = thala_daemon::launch::expand_provider_placeholder(
        &pi_table.launch_argv,
        thala_domain::agent::HarnessKind::Pi,
        "claude-haiku-5-5",
        &config.api_profiles,
    )
    .expect("expand_provider_placeholder for claude-haiku-5-5 must succeed");

    let expected_provider_argv = vec![
        "--mode".to_owned(),
        "json".to_owned(),
        "--provider".to_owned(),
        "anthropic".to_owned(),
        "--model".to_owned(),
        "{model}".to_owned(),
        "--no-session".to_owned(),
    ];
    assert_eq!(expanded_argv, expected_provider_argv);
}

/// End-to-end (grant → wrapper) regression test for finding rv6-2b: a job whose selected profile
/// declares a **non-default** `key_file` (e.g. `pi/trial-vertex-key`) must have that key materialized
/// by Thala's credential grant into the wrapper's fixed convention path (`pi/vertex-key`), so the
/// wrapper launches successfully instead of rejecting with exit 78. F-VTX5 / the cred_grant unit
/// tests cover the two halves separately; this test covers the joined path with a fake pi.
#[test]
fn s17_1_pi_vertex_non_default_key_file_grant_reaches_wrapper() {
    use std::os::unix::fs::MetadataExt;

    let base = tempfile::tempdir().unwrap();
    let root = base.path();
    // This fixture verifies credential mapping, not UID separation. Use its
    // actual owner so it also runs in an unprivileged UID-mapped sandbox.
    let owner = fs::metadata(root).unwrap();

    // --- Build a cred_grant fixture: one Vertex profile whose key_file is a non-default path ---
    let key_file = "pi/trial-vertex-key";
    let trial_key = "AIzaSyD-non-default-trial-vertex-key-0123456789";

    let mut paths = thala_daemon::config::runtime_paths_from(root, root);
    paths.state_dir = root.join("state").display().to_string();
    paths.state_db = root.join("state.db").display().to_string();
    paths.job_home_root = root.join("homes").display().to_string();
    paths.credential_cache_dir = root.join("cache").display().to_string();
    paths.credential_source_dir = root.join("source").display().to_string();

    let cache_key = Path::new(&paths.credential_cache_dir).join(key_file);
    fs::create_dir_all(cache_key.parent().unwrap()).unwrap();
    fs::write(&cache_key, trial_key).unwrap();

    let config: thala_daemon::config::DaemonConfig = serde_json::from_value(serde_json::json!({
        "paths": paths,
        "repo_dir": root.join("repo"),
        "harness_tables": [],
        "persona_uids": {},
        "core_uid": null,
        "same_uid_execution_enabled": false,
        "discovery_concurrency": 1,
        "launch_quota_max_age_secs": 60,
        "job_timeout_secs": {},
        "gate_timeout_secs": 60,
        "straggler_grace_secs": 1,
        "kill_grace_secs": 1,
        "retention_secs": 60,
        "tick_interval_ms": 50,
        "worktree_capacity": 2,
        "job_git_identity": ["thala", "thala@example.invalid"],
        "powershell_bin": "pwsh",
        "inherited_env": {},
        "toolchain_executables": {},
        "deployment": "container",
        "api_profiles": [{
            "profile": "google-vertex",
            "endpoint": "google_vertex",
            "base_url": "https://example.invalid",
            "models": ["gemini-4-argon"],
            "key_file": key_file,
            "unit_kind": "kilo_tokens",
            "reserve_units_per_job": 10,
            "budget_version": 1
        }]
    }))
    .unwrap();

    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    connection
        .execute_batch(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq) \
               VALUES ('spec-1', 1, '{{}}', 'd-spec', 1); \
             INSERT INTO workflows(workflow_identity, kind, version, definition_json) \
               VALUES ('wf-1', 'classify_children', 1, '{{}}'); \
             INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo, \
                                target_branch, spec_id, spec_version, workflow_identity, \
                                authorization_version, created_seq) \
               VALUES ('claim-1', 'claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1, \
                       'wf-1', 1, 2); \
             INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, \
                              agent_model, shell, stage_contract_digest, input_manifest_digest, \
                              input_manifest_json, skill_list_digest, reservation_id, \
                              generation, state, is_current, terminal_collected, created_seq) \
               VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'pi', 'gemini-4-argon', 'bash', \
                       'd-stage', 'd-manifest', '{}', 'd-skills', 'res-1', 0, 'launched', 1, \
                       0, 3);",
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq) \
               VALUES ('job-1:1', 'builder', ?1, ?2, 'job-1', 1, 4)",
            rusqlite::params![owner.uid(), owner.gid()],
        )
        .unwrap();
    let job = thala_domain::job::JobRef {
        job: thala_domain::ids::JobId::from("job-1"),
        attempt: 1,
    };

    // Grant materializes the selected non-default key into the wrapper convention path.
    thala_daemon::cred_grant::materialize(&connection, &config, &job).unwrap();
    let materialized_home = root.join("homes/job-1@1");
    let granted_key = fs::read(materialized_home.join("pi/vertex-key"))
        .expect("grant must materialize the selected key at the wrapper convention path");
    assert_eq!(
        granted_key,
        trial_key.as_bytes(),
        "the non-default key_file bytes must reach the wrapper convention path",
    );

    // --- Launch the wrapper against the materialized job HOME (fake pi records env/argv) ---
    let harness = WrapperHarness::new();
    let (output, env, argv, _raw_env) = harness.run_at_home(
        &materialized_home,
        &[
            "--provider",
            "google-vertex",
            "--model",
            "gemini-4-argon",
            "--mode",
            "json",
        ],
        &[
            ("GOOGLE_CLOUD_PROJECT", "trial-project"),
            ("GOOGLE_CLOUD_LOCATION", "us-central1"),
        ],
    );
    assert!(
        output.status.success(),
        "wrapper must launch the (fake) pi job with a non-default key_file, not reject with 78; \
         stderr: {}",
        String::from_utf8_lossy(&output.stderr),
    );
    let env_map = env.expect("the fake pi probe must execute once the grant delivered the key");
    assert_eq!(
        env_map.get("GOOGLE_CLOUD_API_KEY").map(String::as_str),
        Some(trial_key),
        "wrapper must see the selected key via the API key env var",
    );
    assert!(!env_map.contains_key("GOOGLE_APPLICATION_CREDENTIALS"));
    assert!(!argv.iter().any(|a| a.contains(trial_key)));
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains(trial_key),
        "stderr must not leak the key",
    );

    // The profile's declared key_file path must NOT be present in the job HOME.
    assert!(
        !materialized_home.join(key_file).exists(),
        "the profile key_file path must not be materialized in job HOME",
    );
}
