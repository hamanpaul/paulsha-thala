//! 以真實 CLI 與暫存設定驗收授權範本。預覽刻意不建立資料庫。
#![cfg(all(target_os = "linux", feature = "test-support"))]
#[path = "m7_repo_template/children.rs"]
mod children;
mod common;
#[allow(dead_code)]
#[path = "support/direct_ctl.rs"]
mod direct_ctl;
#[path = "m7_repo_template/routing.rs"]
mod routing;
#[path = "m7_repo_template/submit.rs"]
mod submit;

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

    fn command(&self, input: &Value, args: &[&str]) -> Command {
        let config = common::cli::write_config(&self.runtime, &self.config).unwrap();
        let file = self.runtime.root.path().join("request.json");
        fs::write(&file, serde_json::to_vec(input).unwrap()).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
        command
            .env_clear()
            .env("HOME", self.runtime.root.path())
            .arg("--config")
            .arg(config)
            .args(["submit", "--file"])
            .arg(file)
            .args(args)
            .current_dir(&self.runtime.repo_dir);
        command
    }

    fn invoke(&self, input: &Value, args: &[&str]) -> Output {
        self.command(input, args).output().unwrap()
    }

    fn preview(&self, input: &Value) -> Value {
        let output = self.invoke(input, &["--dry-run", "--from-template"]);
        assert!(output.status.success(), "{output:?}");
        let mut preview: Value = serde_json::from_slice(&output.stdout).unwrap();
        // 選用說明只供核對，其餘就是完整的送件內容。
        assert!(preview["workflow_preview"]["minimum_jobs"].is_u64());
        preview.as_object_mut().unwrap().remove("workflow_preview");
        let _: SubmitRecord = serde_json::from_value(preview.clone()).unwrap();
        assert!(!Path::new(&self.config.paths.state_db).exists());
        preview
    }

    fn refused(&self, input: &Value) -> String {
        let output = self.invoke(input, &["--from-template", "--dry-run"]);
        assert!(
            !output.status.success() && output.stdout.is_empty(),
            "{output:?}"
        );
        assert!(!Path::new(&self.config.paths.state_db).exists());
        String::from_utf8(output.stderr).unwrap()
    }
}

#[test]
fn m7_config_template_json_reports_location_without_values() {
    let site = Site::new();
    let mut invalid = template("alpha");
    invalid["workflow"] = json!("private-value");
    site.put("alpha", &invalid);
    let reason = site.refused(&request("alpha"));
    assert!(
        reason.contains("alpha.json") && reason.contains("line") && reason.contains("column"),
        "{reason}"
    );
    assert!(!reason.contains("private-value"), "{reason}");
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
        let digest = thala_domain::digest::Digest::of(&input).to_string();
        let claim = format!("claim-{digest:.16}");
        assert_eq!(record["claim"], claim);
        assert_eq!(record["claim"].as_str().unwrap().len(), 22);
        assert_eq!(record["budget"]["id"], format!("budget-{claim}"));
        assert_eq!(record["spec"]["id"], format!("spec-{claim}"));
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
        let mut changed = defaults;
        changed["authorization"]["same_uid_opt_in"] = json!(false);
        let file = site.put(repo, &changed);
        let updated = site.preview(&input);
        assert_eq!(updated["claim"], claim);
        assert_eq!(updated["authorization"]["same_uid_opt_in"], false);
        fs::remove_file(file).unwrap();
        let full = site.invoke(&record, &["--dry-run"]);
        assert!(full.status.success(), "{full:?}");
        let mut again: Value = serde_json::from_slice(&full.stdout).unwrap();
        again.as_object_mut().unwrap().remove("workflow_preview");
        assert_eq!(again, record);
    }
}

#[test]
fn gate_revision_or_unknown_verification_fields_cannot_be_silently_dropped() {
    let site = Site::new();
    for verification in [
        json!({"machine_gate":{"gate":"integration","revision":1}}),
        json!({"review":{"independence":"different_agent_model","optional":true}}),
        json!({"machine_gate":{"gate":" "}}),
    ] {
        let mut invalid = template("alpha");
        invalid["verification_by_id"]["AC-1"] = verification;
        site.put("alpha", &invalid);
        let reason = site.refused(&request("alpha"));
        assert!(
            reason.contains("alpha.json") && reason.contains("AC-1"),
            "{reason}"
        );
        site.put("alpha", &template("alpha"));
        let mut override_input = request("alpha");
        override_input["spec"]["acceptance_criteria"][1]["verification"] =
            invalid["verification_by_id"]["AC-1"].take();
        assert!(site.refused(&override_input).contains("AC-1"));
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
    for key in ["issue", "target_branch", "budget", "claim"] {
        assert_eq!(result[key], input[key], "{key}");
    }
    auth["same_uid_opt_in"] = json!(false);
    assert_eq!(result["authorization"], auth);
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
        site.refused(&input);
    }
}

#[test]
fn named_legacy_repo_requires_a_branch_and_cannot_enable_same_uid_or_relax_limits() {
    use thala_daemon::config::DeploymentKind;
    use thala_domain::measurement::effective_concurrency_limit;
    use thala_domain::resource::ConcurrencyLimitRecord;

    let mut site = Site::new();
    site.config.repo_dir = site.config.repos[0].repo_dir.clone();
    site.config.repos.clear();
    site.config.concurrency_limits = Some(ConcurrencyLimitRecord {
        global: 2,
        default_per_subscription: 1,
        per_subscription: Default::default(),
        per_provider: Default::default(),
    });
    let input = request("alpha");
    let mut defaults = template("alpha");
    site.put("alpha", &defaults);
    assert!(site.refused(&input).contains("已登記"));
    site.config.repo_id = "alpha".into();
    let reason = site.refused(&input);
    assert!(
        reason.contains("alpha.json") && reason.contains("target_branch"),
        "{reason}"
    );
    defaults["target_branch"] = json!("main");
    site.put("alpha", &defaults);
    let record: SubmitRecord = serde_json::from_value(site.preview(&input)).unwrap();
    assert_eq!(record.authorization.max_concurrent_jobs_global, 8);
    assert_eq!(
        effective_concurrency_limit(
            &[&record.authorization],
            site.config.concurrency_limits.as_ref(),
            None,
            None
        )
        .0,
        2
    );
    site.config.same_uid_execution_enabled = false;
    assert!(site.refused(&input).contains("同 UID"));
    site.config.same_uid_execution_enabled = true;
    site.config.deployment = DeploymentKind::Container;
    site.refused(&input);
}

#[test]
fn unsafe_defaults_cannot_be_hidden_by_an_explicit_authorization() {
    let site = Site::new();
    let mut input = request("alpha");
    input["authorization"] = template("alpha")["authorization"].take();
    for (key, value) in [
        ("measurement_freeze", json!("0".repeat(64))),
        (
            "expiry",
            json!({"expires_at_unix":123, "restore":"with_parent"}),
        ),
        ("version", json!(2)),
    ] {
        let mut invalid = template("alpha");
        invalid["authorization"][key] = value;
        site.put("alpha", &invalid);
        let reason = site.refused(&input);
        assert!(
            reason.contains("alpha.json") && reason.contains("authorization"),
            "{reason}"
        );
    }
    let mut invalid = template("alpha");
    invalid["target_branch"] = json!("wrong-branch");
    site.put("alpha", &invalid);
    let reason = site.refused(&input);
    assert!(
        reason.contains("alpha.json") && reason.contains("target_branch"),
        "{reason}"
    );
}

#[test]
fn unavailable_mismatched_or_unsafe_template_fails_only_its_own_repo() {
    use std::os::unix::fs::symlink;
    let site = Site::new();
    site.put("team/beta", &template("team/beta"));
    let denied = || {
        let reason = site.refused(&request("alpha"));
        assert!(reason.contains("alpha.json"), "{reason}");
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
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let linked = path.with_extension("link");
    fs::hard_link(&path, &linked).unwrap();
    denied();
    fs::remove_file(&linked).unwrap();
    let redirected = path.with_extension("outside");
    fs::rename(&path, &redirected).unwrap();
    fs::set_permissions(&redirected, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&redirected, &path).unwrap();
    denied();
    fs::remove_file(&path).unwrap();
    fs::rename(&redirected, &path).unwrap();
    let parent = path.parent().unwrap().join("team");
    let saved = parent.with_file_name("other");
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(site.refused(&request("team/beta")).contains("0700"));
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    fs::rename(&parent, &saved).unwrap();
    symlink(&saved, &parent).unwrap();
    site.refused(&request("team/beta"));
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
        site.refused(&request(repo));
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
        site.refused(&invalid);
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
    let steps: Vec<_> = blocks("```bash\n").collect();
    let run = |script: String, reviewed: &Path| {
        let output = Command::new("bash")
            .env_clear()
            .envs(command.get_envs().filter_map(|(k, v)| v.map(|s| (k, s))))
            .env("reviewed", reviewed)
            .current_dir(root)
            .arg("-c")
            .arg(script)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        output.stdout
    };
    let preview = run(steps[..3].concat(), Path::new(""));
    let saved = fs::read_dir(&work)
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().starts_with("reviewed."))
        .unwrap();
    let bytes = fs::read(saved.path()).unwrap();
    assert_eq!(preview, bytes);
    let mut saved_record: Value = serde_json::from_slice(&bytes).unwrap();
    saved_record
        .as_object_mut()
        .unwrap()
        .remove("workflow_preview");
    let record: SubmitRecord = serde_json::from_value(saved_record).unwrap();
    assert_eq!(record.repo, "alpha");
    assert!(record.authorization.same_uid_opt_in);
    assert!(!Path::new(&site.config.paths.state_db).exists());
    assert!(!root.join("audit/ops.jsonl").exists());

    let db = site.store();
    run([steps[0], steps[3]].concat(), &saved.path());
    submit::stored(&db, &record);
    let file = work.join("request.json");
    let mut input: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    input["claim"] = json!("second-guide-run");
    fs::write(file, serde_json::to_vec(&input).unwrap()).unwrap();
    let direct = run([steps[0], steps[4]].concat(), Path::new(""));
    let report = String::from_utf8(direct).unwrap();
    assert!(
        report.starts_with("OK ") && report.contains("second-guide-run"),
        "{report}"
    );
    assert_eq!(
        fs::read_to_string(root.join("audit/ops.jsonl"))
            .unwrap()
            .lines()
            .count(),
        2
    );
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
