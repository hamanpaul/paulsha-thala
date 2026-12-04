use serde_json::Value;

#[test]
fn agy_dispatch_contract_has_models_and_native_identity() {
    let table: Value = serde_json::from_str(include_str!("../harness/agy.json")).unwrap();
    assert_eq!(table["dispatch_enabled"], true);
    for model in ["gemini-4-neon-high", "gemini-4-hydrogen-high"] {
        assert!(table["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == model));
    }
    assert_eq!(table["identity_pointer"], "/init/model");
    assert!(table["launch_argv"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "stream-json"));
}

#[test]
fn agy_native_init_observes_full_model() {
    use std::fs;
    use thala_daemon::agents::{adapter_for, HarnessCommandTable};
    use thala_domain::agent::HarnessKind;
    let table: HarnessCommandTable =
        serde_json::from_str(include_str!("../harness/agy.json")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    fs::write(&out, "{\"event\":\"init\",\"init\":{\"model\":\"gemini-4-neon-high\"}}\n{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",\"response\":\"ok\"}}\n").unwrap();
    let adapter = adapter_for(HarnessKind::Agy, false, &table).unwrap();
    let facts = adapter.collect(
        out.to_str().unwrap(),
        dir.path().join("err").to_str().unwrap(),
        dir.path().join("payload").to_str().unwrap(),
    );
    assert_eq!(
        facts.observed_agent_model.unwrap().model,
        "gemini-4-neon-high"
    );
}

#[cfg(unix)]
#[test]
fn wrapper_delivers_prompt_and_complete_model_to_fake_agy() {
    use std::{
        fs,
        io::Write,
        os::unix::fs::PermissionsExt,
        process::{Command, Stdio},
    };
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("agy-real");
    fs::write(&fake, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let wrapper = include_str!("../../../docker/harness/agy-wrapper.sh")
        .replace("/opt/harness/bin/agy-real", fake.to_str().unwrap());
    let script = dir.path().join("wrapper");
    fs::write(&script, wrapper).unwrap();
    let mut child = Command::new("sh")
        .arg(script)
        .args([
            "--model",
            "gemini-4-hydrogen-high",
            "--output-format",
            "stream-json",
            "-p",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"first line\nsecond line\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "--model\ngemini-4-hydrogen-high\n--output-format\nstream-json\n-p\nfirst line\nsecond line\n\n");
}
