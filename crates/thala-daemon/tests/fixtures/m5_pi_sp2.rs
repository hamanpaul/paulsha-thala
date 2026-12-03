//! SP2 / F-VTX1、F-VTX5：鎖版證據缺失或與 image lock 不一致時必須失敗。
//! 不執行 pi CLI；只在空 HOME 內載入已驗證的上游純函式，SDK constructor 為離線邊界。

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn fixture_root() -> PathBuf {
    super::repo_root().join("crates/thala-daemon/tests/fixtures/pi-1.3.0")
}

fn verified_fixture_root() -> PathBuf {
    let root = fixture_root();
    let lock: Value = serde_json::from_slice(
        &std::fs::read(super::repo_root().join("docker/harness/package-lock.json")).unwrap(),
    )
    .unwrap();
    // 從 lock integrity 驗證過的 npm cache tarball 擷取；來源與命令見同目錄 README.md。
    for (package, version, integrity) in [
        ("@earendil-works/pi-ai", "1.3.0", "sha512-KaBI8x7q7sPoFUXICNGD9efHzDG+oRNwVvkA9jdIsSQWH1RjFssOlEGsbLtewUPPgCrvmz0l2KTgSLXTyj3acw=="),
        ("@earendil-works/pi-coding-agent", "1.3.0", "sha512-V/WoCjA2hQSe3QLWIUB24cTRdtEdeLiIzkDqU5RMXV6VWuD+KGZnzVBMhglwdnQTySkehZsjt8a3g6Jd2g4nnw=="),
        ("@google/genai", "2.21.0", "sha512-+PDtco2/Z0ONdzCGekCoCT+O1VJS9xJQNN4XzQpXG/t3El/SWWMkCWlFRO1KmivOHPa4Q0VjUYu1HBKCZ/v33Q=="),
    ] {
        let entry = &lock["packages"][format!("node_modules/{package}")];
        assert_eq!(entry["version"], version, "SP2 必須重新複核 {package}");
        assert_eq!(entry["integrity"], integrity, "SP2 套件內容已改變 {package}");
    }
    for (file, digest) in [
        (
            "google-vertex.js",
            "6f6c69ece547a7851a211aa7680e90edd93748992fbc78805918b73254f81b65",
        ),
        (
            "env-api-keys.js",
            "8166f316e3c8adaa8c089561c644169a89fdc9ef2d67a752bbba738a5415a616",
        ),
        (
            "provider-env.js",
            "e1f64c60f0fde39a3a649e541d8248a85fdeefe414ff8b4dddf5f1be962d47e6",
        ),
        (
            "google-vertex.json",
            "564d692a4292ef12e98c8ec056a39948ea64e10851f5ddaaebcc37b585545231",
        ),
        (
            "args.js",
            "231eca0304b149165a35b12730052586603f23208667e3a57355638017450175",
        ),
    ] {
        let bytes = std::fs::read(root.join(file))
            .unwrap_or_else(|error| panic!("SP2 缺少鎖定 pi 1.3.0 的離線證據 {file}: {error}"));
        assert_eq!(
            format!("{:x}", Sha256::digest(bytes)),
            digest,
            "SP2 上游快照被改寫 {file}"
        );
    }
    root
}

fn probe(env: &BTreeMap<String, String>, argv: &[String]) -> Value {
    let root = verified_fixture_root();
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new("node")
        .arg("--experimental-vm-modules")
        .arg(root.join("probe.mjs"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("SP2 需要 Node.js，不得跳過鎖定套件的複核");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&json!({"env": env, "argv": argv})).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "SP2 離線複核失敗: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

pub(super) fn assert_vertex_client(env: &BTreeMap<String, String>, argv: &[String]) {
    let result = probe(env, argv);
    assert_eq!(result["parsed"]["provider"], "google-vertex");
    assert_eq!(result["parsed"]["model"], "gemini-4-argon");
    let client = &result["client"];
    assert_eq!(client["vertexai"], true);
    assert_eq!(client["apiVersion"], "v1");
    // 1.3.0 對 {location} 樣板回 undefined，由 SDK 使用預設端點；不得把樣板當 URL。
    assert!(client["httpOptions"]["baseUrl"].is_null());
    if let Some(key) = env.get("GOOGLE_CLOUD_API_KEY") {
        assert_eq!(client["apiKey"], key.as_str());
        assert!(client["project"].is_null());
        assert!(client["location"].is_null());
        assert!(client["googleAuthOptions"].is_null());
    } else {
        assert!(client["apiKey"].is_null());
        assert_eq!(client["project"], env["GOOGLE_CLOUD_PROJECT"]);
        assert_eq!(client["location"], env["GOOGLE_CLOUD_LOCATION"]);
        assert_eq!(
            client["googleAuthOptions"]["keyFilename"],
            env["GOOGLE_APPLICATION_CREDENTIALS"]
        );
    }
}

#[test]
fn s17_1_pi_google_profile_selects_provider_flag_from_spike_locked_1_3_0() {
    let root = fixture_root();
    assert!(
        root.join("google-vertex.json").is_file(),
        "SP2 缺少 lockfile 鎖定 pi 1.3.0 的離線套件證據，不能以 fake pi 解除 Vertex 拒絕"
    );
    let catalogue: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("google-vertex.json")).unwrap()).unwrap();
    let provider =
        thala_domain::agent::pi_provider_flag(thala_domain::agent::ApiEndpointKind::GoogleVertex)
            .expect("已複核的 Vertex provider");
    let model = &catalogue[provider]["chat:gemini-4-argon"];
    assert_eq!(model["id"], "gemini-4-argon");
    assert_eq!(model["provider"], provider);
    assert_eq!(model["api"], provider);
    verified_fixture_root();
    let profile: thala_domain::agent::ApiProfileRecord = serde_json::from_value(json!({
        "profile": provider, "endpoint": "google_vertex", "base_url": model["baseUrl"],
        "models": [model["id"]], "key_file": "pi/vertex-key", "unit_kind": "kilo_tokens",
        "reserve_units_per_job": 200, "budget_version": 1
    }))
    .unwrap();
    let argv = thala_daemon::launch::expand_provider_placeholder(
        &[
            "--provider".into(),
            "{provider}".into(),
            "--model".into(),
            "gemini-4-argon".into(),
        ],
        thala_domain::agent::HarnessKind::Pi,
        "gemini-4-argon",
        &[profile],
    )
    .unwrap();
    let env = BTreeMap::from([(
        "GOOGLE_CLOUD_API_KEY".into(),
        "fixture-key-not-a-secret".into(),
    )]);
    assert_vertex_client(&env, &argv);
}
