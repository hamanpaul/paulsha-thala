//! 以真實 CLI 與暫存設定驗收授權範本。預覽刻意不建立資料庫。
#![cfg(all(target_os = "linux", feature = "test-support"))]
mod common;
#[allow(dead_code)]
#[path = "support/direct_ctl.rs"]
mod direct_ctl;

use common::TestRuntime;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use thala_daemon::config::{DaemonConfig, RepoRegistrationRecord};
use thala_domain::projection::SubmitRecord;
use thala_testkit::builders::ClaimFactsBuilder;

fn template(id: &str) -> Value {
    let mut auth = ClaimFactsBuilder::new("fixture").build().authorization;
    auth.same_uid_opt_in = true;
    auth.max_concurrent_jobs_global = 8;
    let mut value = json!({
        "repo": id, "workflow": "satisfy_until_done", "budget_limit": 16, "authorization": auth,
        "spec": {"scope": "src", "task_class": "normal_development", "touched_areas": ["src"],
                 "uncertainty": "low", "candidate_context": "Rust"},
        "verification_by_id": {
            "AC-1":{"machine_gate":{"gate":"rust-tests"}},
            "AC-2":{"review":{"independence":"different_agent_model"}}
        }
    });
    if id == "team/beta" {
        value["budget_limit"] = json!(8);
        value["target_branch"] = json!("stable");
        value["spec"]["candidate_context"] = json!("Python");
        value["authorization"]["independence"] = json!("different_harness");
        value["verification_by_id"]["AC-1"]["machine_gate"]["gate"] = json!("python-tests");
        value["verification_by_id"]["AC-2"]["review"]["independence"] = json!("different_harness");
    }
    value
}

fn request(id: &str) -> Value {
    json!({"repo":id, "spec":{"goal":"修正空列處理", "acceptance_criteria":[
        {"id":"AC-2", "statement":"審查舊資料相容性"},
        {"id":"AC-1", "statement":"空列後仍可讀取下一筆"}
    ]}})
}

struct Site {
    runtime: TestRuntime,
    config: DaemonConfig,
}

impl Site {
    fn new() -> Self {
        let runtime = TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.repo_id.clear();
        config.repo_dir.clear();
        config.paths.state_db = runtime
            .root
            .path()
            .join("unused.sqlite")
            .to_str()
            .unwrap()
            .into();
        config.repos = vec![
            RepoRegistrationRecord {
                repo_id: "alpha".into(),
                repo_dir: runtime.repo_dir.to_str().unwrap().into(),
                target_branch: Some("main".into()),
                forge: None,
            },
            RepoRegistrationRecord {
                repo_id: "team/beta".into(),
                repo_dir: runtime.root.path().join("second").to_str().unwrap().into(),
                target_branch: None,
                forge: None,
            },
        ];
        Self { runtime, config }
    }

    fn put(&self, id: &str, contents: &Value) -> PathBuf {
        let path = self
            .runtime
            .root
            .path()
            .join("submit-templates")
            .join(format!("{id}.json"));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path.parent().unwrap())
            .unwrap();
        fs::write(&path, serde_json::to_vec(contents).unwrap()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path
    }

    fn invoke(&self, input: &Value, args: &[&str]) -> Output {
        let config = common::cli::write_config(&self.runtime, &self.config).unwrap();
        let file = self.runtime.root.path().join("request.json");
        fs::write(&file, serde_json::to_vec(input).unwrap()).unwrap();
        Command::new(env!("CARGO_BIN_EXE_thala"))
            .env_clear()
            .env("HOME", self.runtime.root.path())
            .arg("--config")
            .arg(config)
            .args(["submit", "--file"])
            .arg(file)
            .args(args)
            .current_dir(&self.runtime.repo_dir)
            .output()
            .unwrap()
    }

    fn preview(&self, input: &Value) -> Value {
        let output = self.invoke(input, &["--dry-run", "--from-template"]);
        assert!(output.status.success(), "{output:?}");
        let record: SubmitRecord = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!Path::new(&self.config.paths.state_db).exists());
        serde_json::to_value(record).unwrap()
    }
}

#[test]
fn preview_resolves_only_the_named_repo_by_criterion_id_without_a_database() {
    let site = Site::new();
    for (repo, branch, limit, gate, context) in [
        ("alpha", "main", 16, "rust-tests", "Rust"),
        ("team/beta", "stable", 8, "python-tests", "Python"),
    ] {
        let defaults = template(repo);
        site.put(repo, &defaults);
        let input = request(repo);
        let record = site.preview(&input);
        assert_eq!(record, site.preview(&input));
        assert_eq!(record["repo"], repo);
        assert_eq!(record["target_branch"], branch);
        assert_eq!(record["authorization"], defaults["authorization"]);
        assert_eq!(record["budget"]["limit"], limit);
        assert_eq!(record["budget"]["owner"]["claim"], record["claim"]);
        let spec = &record["spec"];
        assert_eq!(
            spec["acceptance_criteria"][1]["verification"]["machine_gate"]["gate"],
            gate
        );
        assert_eq!(spec["jev_fields"]["candidate_context"], context);
        assert_eq!(spec["jev_fields"]["sizing_inputs"]["criteria_count"], 2);
        assert_eq!(
            spec["jev_fields"]["agent_model_context"],
            record["authorization"]["allowed_agent_models"]
        );
        let full = site.invoke(&record, &["--dry-run"]);
        assert!(full.status.success(), "{full:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&full.stdout).unwrap(),
            record
        );
    }
}

#[test]
fn explicit_sections_replace_instead_of_inheriting_authority() {
    let site = Site::new();
    let id = "team/beta";
    let mut defaults = template(id);
    defaults["spec"]["constraints"] = json!(["固定依賴版本"]);
    site.put(id, &defaults);
    let mut input = request(id);
    input["claim"] = json!("explicit");
    input["issue"] = json!("123");
    input["target_branch"] = json!("topic");
    input["budget"] =
        json!({"id":"specific","scope":"claim","owner":{"claim":"explicit"},"limit":2});
    input["spec"]["constraints"] = json!([]);
    input["spec"]["acceptance_criteria"][1]["verification"] =
        json!({"machine_gate":{"gate":"alternate"}});
    let mut auth = defaults["authorization"].clone();
    auth.as_object_mut().unwrap().remove("same_uid_opt_in");
    auth["retry_limit"] = json!(0);
    auth["allowed_git_operations"] = json!([]);
    auth["allowed_agent_models"] = json!([{"harness":"codex","model":"gpt-6-luna"}]);
    input["authorization"] = auth.clone();
    let result = site.preview(&input);
    for key in ["issue", "target_branch", "budget", "claim", "authorization"] {
        assert_eq!(result[key], input[key], "{key}");
    }
    assert_eq!(result["spec"]["constraints"], json!([]));
    assert_eq!(
        result["spec"]["jev_fields"]["agent_model_context"],
        auth["allowed_agent_models"]
    );
    assert_eq!(
        result["spec"]["acceptance_criteria"][1]["verification"]["machine_gate"]["gate"],
        "alternate"
    );
    for invalid in [json!({"retry_limit":1}), Value::Null] {
        input["authorization"] = invalid;
        assert!(!site
            .invoke(&input, &["--from-template", "--dry-run"])
            .status
            .success());
    }
}

#[test]
fn unavailable_mismatched_or_unsafe_template_fails_only_its_own_repo() {
    use std::os::unix::fs::symlink;
    let site = Site::new();
    site.put("team/beta", &template("team/beta"));
    let denied = || {
        let output = site.invoke(&request("alpha"), &["--from-template", "--dry-run"]);
        assert!(
            !output.status.success() && output.stdout.is_empty(),
            "{output:?}"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("alpha.json"),
            "{output:?}"
        );
        assert_eq!(site.preview(&request("team/beta"))["repo"], "team/beta");
    };
    denied();
    let path = site.put("alpha", &template("team/beta"));
    denied();
    fs::write(&path, "{").unwrap();
    denied();
    let mut invalid = template("alpha");
    invalid["authorizaton"] = json!({});
    site.put("alpha", &invalid);
    denied();
    site.put("alpha", &template("alpha"));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    denied();
    let redirected = path.with_extension("outside");
    fs::rename(&path, &redirected).unwrap();
    fs::set_permissions(&redirected, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&redirected, &path).unwrap();
    denied();
    fs::remove_file(&path).unwrap();
    fs::rename(&redirected, &path).unwrap();
    let parent = path.parent().unwrap().join("team");
    let saved = parent.with_file_name("other");
    fs::rename(&parent, &saved).unwrap();
    symlink(&saved, &parent).unwrap();
    assert!(!site
        .invoke(&request("team/beta"), &["--from-template", "--dry-run"])
        .status
        .success());
    assert_eq!(site.preview(&request("alpha"))["repo"], "alpha");
}

#[test]
fn strict_submission_revisions_and_workflow_bindings_cannot_fall_back_to_defaults() {
    let site = Site::new();
    site.put("alpha", &template("alpha"));
    let input = request("alpha");
    for args in [
        &[][..],
        &["--dry-run"],
        &["--from-template", "--smoke"],
        &["--from-template", "--revise-spec", "old"],
        &["--dry-run", "--revise-authorization", "old"],
        &["--from-template", "--dry-run", "--text"],
    ] {
        assert_eq!(site.invoke(&input, args).status.code(), Some(2), "{args:?}");
    }
    for repo in ["", "../alpha", "ALPHA", "other", "team/../alpha"] {
        assert!(!site
            .invoke(&request(repo), &["--from-template", "--dry-run"])
            .status
            .success());
    }
    let mut wrong_branch = input.clone();
    wrong_branch["target_branch"] = json!("forbidden");
    let mut missing = input.clone();
    missing["spec"]["acceptance_criteria"]
        .as_array_mut()
        .unwrap()
        .pop();
    let mut unknown = input.clone();
    unknown["spec"]["acceptance_criteria"][1]["id"] = json!("AC-3");
    for invalid in [wrong_branch, missing, unknown] {
        assert!(
            !site
                .invoke(&invalid, &["--from-template", "--dry-run"])
                .status
                .success(),
            "{invalid}"
        );
    }
}

#[test]
fn guide_saves_pure_json_through_direct_ctl_without_writing_a_claim_or_ops_record() {
    use std::os::unix::fs::symlink;
    let ctl = direct_ctl::Fixture::new();
    let root = ctl.tmp.path();
    let mut site = Site::new();
    let program = root.join("program");
    site.config.paths.program_root = program.to_string_lossy().into_owned();
    site.config.core_uid = None;
    site.config.persona_uids.clear();
    site.config.managed_release = true;
    fs::remove_file(program.join("bin/thala")).unwrap();
    symlink(env!("CARGO_BIN_EXE_thala"), program.join("bin/thala")).unwrap();
    symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts"),
        root.join("scripts"),
    )
    .unwrap();
    let config = root.join(".config/thala/example");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("daemon.json"),
        serde_json::to_vec(&site.config).unwrap(),
    )
    .unwrap();
    fs::write(
        config.join("ctl.env"),
        r#"THALA_DIRECT_CONFIG="$HOME/.config/thala/example/daemon.json""#,
    )
    .unwrap();
    direct_ctl::executable(
        &root.join("fakebin/systemctl"),
        "#!/bin/sh\necho \"Environment=THALA_CONFIG=$THALA_DIRECT_CONFIG\"\n",
    );
    let guide = include_str!("../../../docs/m7-repo-template.md");
    let blocks = |fence| {
        guide
            .split(fence)
            .skip(1)
            .map(|part| part.split_once("```").unwrap().0)
    };
    let work = root.join("thala-submit");
    fs::create_dir(&work).unwrap();
    for (name, json) in ["alpha.json", "request.json"]
        .into_iter()
        .zip(blocks("```json\n"))
    {
        fs::write(work.join(name), json).unwrap();
    }
    let command = ctl.command(&[]);
    let output = Command::new("bash")
        .env_clear()
        .envs(command.get_envs().filter_map(|(k, v)| v.map(|s| (k, s))))
        .current_dir(root)
        .arg("-c")
        .arg(blocks("```bash\n").take(3).collect::<String>())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let saved = fs::read_dir(&work)
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().starts_with("reviewed."))
        .unwrap();
    let bytes = fs::read(saved.path()).unwrap();
    assert_eq!(output.stdout, bytes);
    let record: SubmitRecord = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(record.repo, "alpha");
    assert!(record.authorization.same_uid_opt_in);
    assert!(!Path::new(&site.config.paths.state_db).exists());
    assert!(!root.join("audit/ops.jsonl").exists());
}

#[test]
fn direct_ctl_only_skips_submit_audit_for_the_actual_preview_flag() {
    let ctl = direct_ctl::Fixture::new();
    let log = ctl.tmp.path().join("audit/ops.jsonl");
    let run = |args: &[&str]| {
        let output = ctl.run(args);
        assert!(output.status.success(), "{output:?}");
    };
    run(&["exec", "submit", "--dry-run", "--file", "full.json"]);
    run(&[
        "exec",
        "submit",
        "--from-template",
        "--dry-run",
        "--file=request.json",
    ]);
    assert!(!log.exists());
    run(&["exec", "submit", "--from-template", "--file=--dry-run"]);
    run(&["exec", "submit", "--file", "full.json"]);
    let text = fs::read_to_string(log).unwrap();
    let rows: Vec<Value> = text
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .all(|row| row["command"] == "exec submit" && row["mutating"] == true));
    assert_eq!(rows[0]["flag_names"], json!(["--from-template", "--file"]));
}
