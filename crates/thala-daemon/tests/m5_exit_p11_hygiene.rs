//! M5 出關整合修正包 P11（owner R87）：ship-required 的衛生 gate `.thala/gates/hygiene.json`。
//!
//! 產品原本只有兩個 CargoTest gate（unit、integration），都不帶 test-support、也不檢查 fmt，前一張
//! claim 留下的污染會卡住後面的 claim（R75 #09 讓 test-support 編不過、R76 #08 留下沒跑 rustfmt 的
//! 測試）。衛生 gate 以 worktree-exec runner 執行 repo 內的 `.thala/gates/hygiene/run.py`，依序跑
//! `cargo fmt --all -- --check`、`cargo test --workspace --locked --features thala-daemon/test-support
//! --no-run` 與 `cargo clippy --workspace --all-targets --locked -- -D warnings`。
//!
//! - 定義測試讀 repo 內真正的 gate 檔，不需 test-support，任何平台都跑。
//! - runner 測試（Linux＋test-support）把真正的腳本與 gate 定義放進暫存的小型 cargo 專案，經
//!   `gate_runner::run_gate`（`run_worktree_exec`，與正式 job wrapper 同一個入口）執行，不連 docker。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use thala_domain::gate::{bootstrap_gate_pins, gate_self_modification, Gate};
use thala_domain::ids::{GateId, GateRevision};
use thala_domain::plan::PlanValidationError;
use thala_domain::spec::AcceptanceCriterion;

/// 範本為衛生 gate 新增的 AC（逐字；id 依範本既有 AC 順延）。
const TEMPLATE_HYGIENE_AC: &str = r#"{"id": "AC-4", "statement": "ship-required hygiene gate 在 ship candidate 上執行並通過。", "verification": {"machine_gate": {"gate": "hygiene"}}, "gherkin": []}"#;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn real_gate(name: &str) -> Gate {
    let path = repo_root().join(format!(".thala/gates/{name}.json"));
    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap()
}

#[test]
fn m5_exit_p11_hygiene_gate_definition_is_ship_required_worktree_exec() {
    let gate = real_gate("hygiene");
    assert_eq!(gate.id, GateId::from("hygiene"));
    assert_eq!(gate.revision, GateRevision(1));
    gate.validate()
        .expect("hygiene gate passes the bootstrap contract");
    assert!(gate.ship_required);

    // worktree-exec：CargoTest 不經 shell、只接受單一 cargo test 且不允許 --no-run。
    let environment = gate
        .required_environment
        .lines()
        .map(str::trim)
        .collect::<Vec<_>>();
    assert_eq!(
        environment,
        [
            "runner=worktree-exec",
            "package=thala_hygiene",
            "CARGO_INCREMENTAL=0",
            "CARGO_PROFILE_DEV_DEBUG=0",
            "CARGO_PROFILE_TEST_DEBUG=0",
        ]
    );
    let argv = gate
        .how_to_execute
        .split_ascii_whitespace()
        .collect::<Vec<_>>();
    assert_eq!(
        argv,
        [
            ".thala/gates/hygiene/run.py",
            "--features",
            "thala-daemon/test-support",
            "--clippy",
        ]
    );
    assert!(!gate.how_to_execute.chars().any(|character| matches!(
        character,
        ';' | '|' | '&' | '<' | '>' | '$' | '`' | '\'' | '"'
    )));
    assert!(repo_root().join(argv[0]).is_file());
    assert!(repo_root()
        .join(".thala/gates/hygiene/thala_hygiene.py")
        .is_file());

    // 與 integration 相同的 evidence 面：在 ship candidate 上執行，視為 integration criterion。
    let integration = real_gate("integration");
    assert_eq!(gate.evidence_surfaces, integration.evidence_surfaces);

    // candidate 動到 gate 定義或腳本時需經核准（GateImplementationTouched），一般程式碼不受影響。
    assert_eq!(
        gate.implementation_paths,
        BTreeSet::from([
            ".thala/gates/hygiene.json".to_owned(),
            ".thala/gates/hygiene/".to_owned(),
        ])
    );
    for touched in [
        ".thala/gates/hygiene.json",
        ".thala/gates/hygiene/run.py",
        ".thala/gates/hygiene/thala_hygiene.py",
    ] {
        assert!(
            gate_self_modification(&gate, Some(&BTreeSet::from([touched.to_owned()]))).is_err(),
            "{touched}"
        );
    }
    assert!(gate_self_modification(
        &gate,
        Some(&BTreeSet::from([
            "crates/thala-daemon/src/lib.rs".to_owned()
        ]))
    )
    .is_ok());
}

#[test]
fn m5_exit_p11_spec_needs_hygiene_ac_for_ship_gate() {
    let gates = ["unit", "integration", "hygiene"].map(real_gate).to_vec();
    // 既有範本只有 unit、review、integration 三條 AC。
    let mut spec = thala_testkit::builders::ClaimFactsBuilder::new("claim-p11-template")
        .build()
        .spec;
    let errors = bootstrap_gate_pins(&gates, &spec).expect_err("hygiene AC is missing");
    assert!(
        errors.contains(&PlanValidationError::ShipGateWithoutCriterion(
            GateId::from("hygiene")
        )),
        "{errors:?}"
    );

    let criterion: AcceptanceCriterion = serde_json::from_str(TEMPLATE_HYGIENE_AC).unwrap();
    spec.acceptance_criteria.push(criterion);
    let pins = bootstrap_gate_pins(&gates, &spec).expect("template AC satisfies the ship gate");
    assert!(pins
        .iter()
        .any(|pin| pin.gate == GateId::from("hygiene") && pin.revision == GateRevision(1)));
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
mod common;

#[cfg(all(target_os = "linux", feature = "test-support"))]
mod runner {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    use thala_domain::agent::GateRunnerKind;
    use thala_domain::digest::Digest;
    use thala_domain::evidence::{Finding, FindingDisposition};
    use thala_domain::job::LaunchKind;
    use thala_domain::persona::Persona;

    use super::{common, real_gate, repo_root};

    const PROBE_FEATURE: &str = "hygiene-probe/test-support";
    const FORMATTED_LIB: &str = "pub fn answer() -> u32 {\n    42\n}\n";

    struct Outcome {
        exit: Option<i32>,
        stdout: String,
        diagnostics: String,
    }

    impl Outcome {
        /// harvest 的 `fill_gate_findings` 擷取的行：以 `test ` 開頭、以 ` FAILED` 結尾。
        fn finding_lines(&self) -> Vec<&str> {
            self.stdout
                .lines()
                .map(str::trim)
                .filter(|line| line.starts_with("test ") && line.ends_with(" FAILED"))
                .collect()
        }

        fn assert_findings_fit_harvest_limits(&self) {
            let lines = self.finding_lines();
            assert!(lines.len() <= 20, "{}", self.diagnostics);
            let findings = lines
                .iter()
                .map(|line| {
                    assert!(line.len() <= 512, "{line}");
                    Finding {
                        id: (*line).to_owned(),
                        disposition: FindingDisposition::Repair,
                    }
                })
                .collect::<Vec<_>>();
            assert!(
                serde_json::to_vec(&findings).unwrap().len() <= 2048,
                "{}",
                self.diagnostics
            );
        }
    }

    /// 小型 cargo 專案（含 `test-support` feature）＋repo 內真正的衛生 gate 檔，commit 後經
    /// `run_worktree_exec` 執行。`features` 取代 gate 定義裡 `--features` 的值（暫存專案沒有
    /// thala-daemon），其餘參數、package 宣告與環境變數都取自真正的 `hygiene.json`。
    fn run_hygiene(lib_rs: &str, features: Option<&str>) -> Outcome {
        let runtime = common::TestRuntime::new().unwrap();
        let repo = runtime.repo_dir.clone();
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"hygiene-probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\ntest-support = []\n",
        )
        .unwrap();
        fs::write(
            repo.join("Cargo.lock"),
            "version = 3\n\n[[package]]\nname = \"hygiene-probe\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(repo.join("src/lib.rs"), lib_rs).unwrap();
        fs::write(repo.join(".gitignore"), "/target/\n").unwrap();
        fs::create_dir_all(repo.join(".thala/gates/hygiene")).unwrap();
        for path in [
            ".thala/gates/hygiene.json",
            ".thala/gates/hygiene/run.py",
            ".thala/gates/hygiene/thala_hygiene.py",
        ] {
            fs::copy(repo_root().join(path), repo.join(path)).unwrap();
        }
        runtime.git_fixture(&["add", "."]).unwrap();
        runtime
            .git_fixture(&["commit", "--quiet", "-m", "hygiene probe"])
            .unwrap();

        let mut config = common::daemon_config(&runtime).unwrap();
        // 直接的 toolchain 目錄（不經 rustup proxy）：cargo fmt／clippy 需要的子命令與 driver
        // 必須在 job PATH（`.thala-bin`）上，否則 cargo 找不到 `cargo-fmt`／`cargo-clippy`。
        let bin = PathBuf::from(&config.toolchain_executables["cargo"])
            .parent()
            .unwrap()
            .to_path_buf();
        for tool in ["cargo-fmt", "rustfmt", "cargo-clippy", "clippy-driver"] {
            let path = bin.join(tool);
            assert!(
                path.is_file(),
                "{tool} is missing from the toolchain ({}); install the rustfmt and clippy components",
                bin.display()
            );
            config
                .toolchain_executables
                .insert(tool.into(), path.to_string_lossy().into_owned());
        }
        assert!(config.toolchain_executables.contains_key("python3"));

        let gate = real_gate("hygiene");
        let mut argv = gate
            .how_to_execute
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let index = argv.iter().position(|part| part == "--features").unwrap();
        argv.drain(index..index + 2);
        if let Some(features) = features {
            argv.splice(1..1, ["--features".to_owned(), features.to_owned()]);
        }
        let command = argv.join(" ");

        let git = thala_git::cli::GitCli {
            repo_dir: repo.clone(),
            git_bin: PathBuf::from(&config.toolchain_executables["git"]),
        };
        let baseline = git.tracked_file_baseline(&repo).unwrap();
        let runtime_dir = Path::new(&runtime.paths.runtime_root).join("hygiene-gate");
        fs::create_dir_all(&runtime_dir).unwrap();
        thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
            .unwrap();
        let mut launch = common::launch_record(
            &runtime,
            LaunchKind::Gate {
                gate: gate.identity(),
                command,
                required_environment: gate.required_environment.clone(),
                runner: Some(GateRunnerKind::WorktreeExec),
            },
            Vec::new(),
            BTreeMap::new(),
            None,
        );
        launch.persona = Persona::Reviewer;
        launch.worktree_path = Some(repo.to_string_lossy().into_owned());
        launch.launch_commit = git.head_commit(&repo).unwrap();
        launch.checkout_baseline_digest = Some(Digest::of(&baseline));
        launch.timeout_secs = 600;

        let (exit, timed_out, artifacts, _, verified, _) =
            common::run_gate(&launch, &config, &runtime_dir).unwrap_or_else(|error| {
                panic!("{error}\n{}", common::gate_diagnostics(&runtime_dir))
            });
        let diagnostics = common::gate_diagnostics(&runtime_dir);
        assert!(!timed_out, "{diagnostics}");
        // Pass／Fail 只能來自腳本的結束碼：runner 必須驗證通過（套件從 worktree 載入、沒有
        // python 或 shell 子程序、入口未被改動），否則 Fail 可能只是 runner 拒絕。
        assert_eq!(verified, Some(true), "{diagnostics}");
        assert_eq!(
            artifacts.map(|artifacts| artifacts
                .into_iter()
                .map(|artifact| artifact.path)
                .collect::<Vec<_>>()),
            Some(vec![".thala/gates/hygiene/run.py".to_owned()]),
            "{diagnostics}"
        );
        let evidence: serde_json::Value =
            thala_daemon::envelope_io::read_json(runtime_dir.join("gate-artifacts.json")).unwrap();
        assert_eq!(
            evidence["observation"]["python_child_spawned"], false,
            "{diagnostics}"
        );
        assert!(
            evidence["observation"]["packages"]["thala_hygiene"]
                .as_str()
                .is_some_and(|path| path.ends_with("thala_hygiene.py")),
            "{diagnostics}"
        );
        let spawned = evidence["observation"]["child_events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["classification"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert!(
            !spawned.is_empty() && spawned.iter().all(|kind| kind == "native"),
            "{diagnostics}"
        );
        Outcome {
            exit,
            stdout: fs::read_to_string(runtime_dir.join("stdout.log")).unwrap(),
            diagnostics,
        }
    }

    #[test]
    fn m5_exit_p11_real_repo_gates_with_hygiene_dir_bootstrap_through_core() {
        // 真 Core 的 bootstrap 從 target tip 讀 `.thala/gates/*.json`；`.thala/gates/hygiene/` 子目錄
        // 的腳本不是 gate 定義，必須略過而不讓 bootstrap 失敗。
        let runtime = common::TestRuntime::new().unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        let connection = common::launch::open_test_store(&runtime).unwrap();
        let mut initial = thala_testkit::builders::ClaimFactsBuilder::new("p11-bootstrap").build();
        initial.gates.clear();
        initial.gate_sources.clear();
        initial.plan = None;
        thala_testkit::builders::write_claim_facts_fixture(&connection, &initial).unwrap();
        let claim = initial.claim.id;
        let repo = runtime.repo_dir.clone();
        fs::create_dir_all(repo.join(".thala/gates/hygiene")).unwrap();
        for path in [
            ".thala/gates/unit.json",
            ".thala/gates/integration.json",
            ".thala/gates/integration-slow.json",
            ".thala/gates/hygiene.json",
            ".thala/gates/hygiene/run.py",
            ".thala/gates/hygiene/thala_hygiene.py",
        ] {
            fs::copy(repo_root().join(path), repo.join(path)).unwrap();
        }
        runtime.git_fixture(&["add", ".thala"]).unwrap();
        runtime
            .git_fixture(&["commit", "--quiet", "-m", "real gates"])
            .unwrap();
        let expected = ["unit", "integration", "integration-slow", "hygiene"].map(real_gate);

        let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-p11").unwrap();
        core.wait_for_runtime_identity().unwrap();
        core.wait_for_first_tick().unwrap();
        let facts = thala_store::facts::load_claim_facts(&connection, &claim).unwrap();
        let diagnostics = core.stderr_diagnostics();
        core.request_stop().unwrap();
        assert!(core.wait().unwrap().success());
        for gate in &expected {
            assert!(facts.gates.contains(gate), "{}\n{diagnostics}", gate.id);
        }
        assert_eq!(facts.gates.len(), expected.len(), "{diagnostics}");
        assert!(
            !diagnostics.contains("gate definition rejected")
                && !diagnostics.contains("invalid gate definition"),
            "{diagnostics}"
        );
    }

    #[test]
    fn m5_exit_p11_hygiene_gate_passes_clean_worktree() {
        let lib = format!(
            "{FORMATTED_LIB}\n#[cfg(feature = \"test-support\")]\npub fn support() -> u32 {{\n    answer()\n}}\n"
        );
        let outcome = run_hygiene(&lib, Some(PROBE_FEATURE));
        assert_eq!(outcome.exit, Some(0), "{}", outcome.diagnostics);
        assert!(
            outcome.finding_lines().is_empty(),
            "{}",
            outcome.diagnostics
        );
        for step in ["fmt", "build[hygiene-probe/test-support]", "clippy"] {
            assert!(
                outcome
                    .stdout
                    .contains(&format!("[thala hygiene] {step}：通過")),
                "{step}\n{}",
                outcome.diagnostics
            );
        }
        assert!(outcome.stdout.contains("[thala hygiene] 結果：通過"));
    }

    #[test]
    fn m5_exit_p11_hygiene_gate_fails_unformatted_file_with_file_finding() {
        // R76 #08 的形狀：能編譯、測試會過，但沒跑 rustfmt。
        let outcome = run_hygiene("pub fn answer()->u32{42}\n", Some(PROBE_FEATURE));
        assert_eq!(outcome.exit, Some(1), "{}", outcome.diagnostics);
        assert_eq!(
            outcome.finding_lines(),
            ["test hygiene/fmt src/lib.rs 未經 rustfmt 格式化 ... FAILED"],
            "{}",
            outcome.diagnostics
        );
        outcome.assert_findings_fit_harvest_limits();
        assert!(outcome
            .stdout
            .contains("[thala hygiene] build[hygiene-probe/test-support]：通過"));
    }

    #[test]
    fn m5_exit_p11_hygiene_gate_fails_test_support_only_compile_error() {
        // R75 #09 的形狀：不帶 feature 能編譯（unit／integration gate 會過），帶 test-support 編不過。
        let lib = format!(
            "{FORMATTED_LIB}\n#[cfg(feature = \"test-support\")]\npub fn support() -> u32 {{\n    missing_symbol\n}}\n"
        );
        let without_feature = run_hygiene(&lib, None);
        assert_eq!(
            without_feature.exit,
            Some(0),
            "{}",
            without_feature.diagnostics
        );

        let outcome = run_hygiene(&lib, Some(PROBE_FEATURE));
        assert_eq!(outcome.exit, Some(1), "{}", outcome.diagnostics);
        let findings = outcome.finding_lines();
        assert_eq!(findings.len(), 1, "{}", outcome.diagnostics);
        assert!(
            findings[0]
                .starts_with("test hygiene/build[hygiene-probe/test-support] src/lib.rs:7: ")
                && findings[0].contains("missing_symbol"),
            "{}",
            outcome.diagnostics
        );
        outcome.assert_findings_fit_harvest_limits();
        assert!(outcome.stdout.contains("[thala hygiene] fmt：通過"));
        assert!(outcome
            .stdout
            .contains("clippy：因 build[hygiene-probe/test-support] 失敗而略過"));
    }

    #[test]
    fn m5_exit_p11_hygiene_gate_fails_clippy_warning_with_location() {
        let lib = format!(
            "{FORMATTED_LIB}\npub fn count(values: &Vec<u32>) -> usize {{\n    values.len()\n}}\n"
        );
        let outcome = run_hygiene(&lib, Some(PROBE_FEATURE));
        assert_eq!(outcome.exit, Some(1), "{}", outcome.diagnostics);
        let findings = outcome.finding_lines();
        assert_eq!(findings.len(), 1, "{}", outcome.diagnostics);
        assert!(
            findings[0].starts_with("test hygiene/clippy src/lib.rs:5: "),
            "{}",
            outcome.diagnostics
        );
        outcome.assert_findings_fit_harvest_limits();
    }
}
