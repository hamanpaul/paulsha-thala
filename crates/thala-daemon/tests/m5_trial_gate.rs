#![cfg(feature = "test-support")]

//! M5 WP4（`m5-trial-gate`）的 CLI 測試。WP4-1 只驗參數樹與退出碼；各 handler 的實際行為由後續子任務補上。

mod common;
#[path = "common/migrated_store.rs"]
mod migrated_store;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use thala_daemon::config::DaemonConfig;
use thala_domain::agent::{
    DiscoveryRecord, DiscoverySignalKind, HarnessKind, LoginState, SkillSupport,
};
use thala_domain::authorization::AgentModel;
use thala_domain::candidate::CandidateIdentity;
use thala_domain::capability::{
    CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
};
use thala_domain::digest::Digest;
use thala_domain::ids::{BuildId, CommitId, JobId, NonEmptyString, TreeId, WorkDiffId};
use thala_domain::intervention::counted_intervention_kinds;
use thala_domain::job::JobRef;
use thala_domain::measurement::{
    freeze_digest, wall_time_secs, ArmKind, CohortItemKey, ControlSampleRecord, LaneKind,
    MeasurementFreezeRecord, OwnerSignoffRecord, PriceTableRecord, RegisteredIssueRecord,
    RouteVersionKind, SignoffSubjectKind, StatDefinitionKind, SuspensionClockKind,
    WallClockPolicyKind, TAXONOMY_REVISION,
};
use thala_domain::release::{BuildFlavorKind, ReleaseId, ReleaseManifestRecord};
use thala_domain::snapshot::SnapshotBody;
use thala_domain::trial::{
    EgressSampleRecord, EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord,
};

/// 在獨立的測試執行環境下呼叫 `thala trial …`；`args` 不含 `trial` 本身。
fn run_trial(args: &[&str]) -> Output {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let mut full = vec!["trial"];
    full.extend_from_slice(args);
    common::cli::run(&runtime, &config, &full).expect("run thala trial")
}

/// 在指定 runtime/config 上呼叫 `thala trial …`（`args` 不含 `trial` 本身）。與 [`Site`] 共用
/// 同一 state db，因此先 [`attempt`] 安裝的凍結在此命令仍為 active。
fn run_lane(runtime: &common::TestRuntime, config: &DaemonConfig, args: &[&str]) -> Output {
    let mut full = Vec::with_capacity(args.len() + 1);
    full.push("trial");
    full.extend_from_slice(args);
    common::cli::run(runtime, config, &full).expect("run thala trial lane")
}

#[test]
fn m5_wp4_trial_help_lists_all_subcommands() {
    let top = run_trial(&["--help"]);
    assert!(top.status.success(), "trial --help 必須可見且退出 0");
    let text = String::from_utf8_lossy(&top.stdout);
    for name in [
        "preflight",
        "freeze",
        "lane",
        "issue",
        "envelope",
        "throttle",
        "parallel-window",
        "reservation",
    ] {
        assert!(text.contains(name), "trial --help 缺少 {name}：\n{text}");
    }

    let group_helps: &[&[&str]] = &[
        &["freeze", "--help"],
        &["freeze", "install", "--help"],
        &["lane", "open", "--help"],
        &["lane", "close", "--help"],
        &["issue", "skip", "--help"],
        &["issue", "add-rc-defect", "--help"],
        &["envelope", "status", "--help"],
        &["envelope", "suspend", "--help"],
        &["envelope", "resume", "--help"],
        &["throttle", "status", "--help"],
        &["parallel-window", "certify", "--help"],
        &["reservation", "audit", "--help"],
        &["preflight", "--help"],
    ];
    for args in group_helps {
        let output = run_trial(args);
        assert!(output.status.success(), "{args:?} --help 必須退出 0");
    }
}

#[test]
fn m5_wp4_trial_help_does_not_claim_unimplemented() {
    let top = run_trial(&["--help"]);
    let text = String::from_utf8_lossy(&top.stdout);
    assert!(
        !text.contains("尚未實作"),
        "trial --help 應反映實際狀態，不得宣稱「尚未實作」：\n{text}"
    );

    for args in [
        &["freeze", "--help"],
        &["lane", "--help"],
        &["throttle", "--help"],
        &["parallel-window", "--help"],
        &["reservation", "--help"],
    ] {
        let output = run_trial(args);
        let help = String::from_utf8_lossy(&output.stdout);
        assert!(
            !help.contains("尚未實作"),
            "{args:?} --help 不得標示「尚未實作」：\n{help}"
        );
    }
}

#[test]
fn m5_wp4_trial_required_flags_are_enforced_by_clap() {
    // 參數錯誤必須在 handler 之前以用法錯誤結束（退出碼 2、無「尚未實作」）。
    let invalid: &[&[&str]] = &[
        &["preflight", "--format", "text"],
        &["freeze", "install"],
        &["freeze", "supersede"],
        &["lane", "open", "--kind", "coverage", "--reason", "r"],
        &[
            "lane",
            "open",
            "--kind",
            "bogus",
            "--reason",
            "r",
            "--signoff",
            "s",
        ],
        &["lane", "close"],
        &[
            "issue",
            "skip",
            "--issue",
            "12",
            "--reason-kind",
            "duplicate",
            "--evidence",
            "e",
            "--reason",
            "r",
        ],
        &[
            "issue",
            "skip",
            "--issue",
            "12",
            "--reason-kind",
            "unknown",
            "--evidence",
            "e",
            "--signoff",
            "s",
            "--reason",
            "r",
        ],
        &["issue", "add-rc-defect", "--issue", "12"],
        &["envelope", "suspend"],
        &["envelope", "resume"],
    ];
    for args in invalid {
        let output = run_trial(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}：{stderr}");
        assert!(
            !stderr.contains("尚未實作"),
            "{args:?} 應在 handler 前被 clap 拒絕：{stderr}"
        );
    }
}

// ---- WP4-2／WP4-3：freeze install 檢查（規格 §5.1 第 3 點；F-FRZ1、F-FRZ2、F-FRZ7、F-ISS5、F-PRE7）----

const TARGET_REPO: &str = "hamanpaul/paulsha-thala";
const OTHER_COMMIT: &str = "2222222222222222222222222222222222222222";
const TIER_REVISION: &str = "m5-owner-63";
/// git 內建的空 tree（任何 repo 皆可解析，不需寫入物件）。
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// §4.10／m5-owner-63 正式 tier 表：Site 載入的表與凍結 tier_set_digest 共用同一份內容。
fn trial_tier_entries() -> Vec<ModelCapabilityRecord> {
    let entry = |harness: &str, model: &str, tier| ModelCapabilityRecord {
        agent_model: AgentModel {
            harness: harness.into(),
            model: model.into(),
        },
        tier,
        evidence_source: CapabilityEvidenceKind::OwnerAssignment,
        evidence_revision: TIER_REVISION.into(),
    };
    vec![
        entry("claude", "claude-haiku-5-5", CapabilityTierKind::Tier1),
        entry("copilot", "mai-code-1.1-flash", CapabilityTierKind::Tier1),
        entry("pi", "gemini-4-argon", CapabilityTierKind::Tier2),
        entry("claude", "claude-sonnet-5-5", CapabilityTierKind::Tier3),
    ]
}

/// 測試暫存受管 repo 內的 git 命令（隔離使用者與系統設定）。
fn git_command(runtime: &common::TestRuntime, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(&runtime.repo_dir)
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", runtime.root.path().join("home"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &runtime.empty_git_config)
        .env("XDG_CONFIG_HOME", &runtime.xdg_config_dir)
        .env("GIT_AUTHOR_NAME", "Test Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid");
    command
}

/// 在測試暫存的受管 repo 內執行 git（隔離使用者與系統設定），回傳去尾端空白的 stdout。
fn git_output(runtime: &common::TestRuntime, args: &[&str]) -> String {
    let output = git_command(runtime, args)
        .output()
        .expect("run git in test repo");
    assert!(
        output.status.success(),
        "git {args:?} 失敗：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("git 輸出為 UTF-8")
        .trim()
        .to_owned()
}

/// 與 RC image label 同源的 source tree（Dockerfile 的 `THALA_BUILD_SOURCE_TREE`）對應的 build-id。
fn build_id_of_tree(tree: &str) -> BuildId {
    BuildId::of_candidate(&CandidateIdentity::Git {
        tree: TreeId::from(tree),
        base: CommitId::from(""),
        work_diff: WorkDiffId::from(""),
    })
}

/// 建立 current release 的 manifest（source_tree＝RC build-id；release id＝build-id 前 16 hex）。
fn release_manifest(build: BuildId) -> ReleaseManifestRecord {
    let digest = Digest::of(&("rc-core", build));
    ReleaseManifestRecord {
        format_version: 1,
        release: ReleaseId(digest.to_string()[..16].to_owned()),
        source_tree: Some(build),
        binary_sha256: digest,
        schema_version: 6,
        daemon_protocol: 2,
        monitor_wire: 2,
        envelope_format: 1,
        terminal_contract: 1,
        stage_contract: 1,
        build_flavor: BuildFlavorKind::TestSupport,
    }
}

/// `releases/current` 指向 `build-<release>`，與 release 目錄的正式佈局同形。
fn link_current(releases: &Path, release: &ReleaseId) {
    fs::create_dir_all(releases).expect("建立暫存 release 根");
    let target = format!("build-{}", release.0);
    let link = releases.join("current");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, &link).expect("連結 current release");
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(&target, &link).expect("連結 current release");
    }
}

/// 可用模型 discovery（已安裝、已登入）；tier 覆蓋以此判定可派的 builder／reviewer。
fn discovery(harness: HarnessKind, models: &[&str]) -> DiscoveryRecord {
    DiscoveryRecord {
        harness,
        cli_present: true,
        version: Some("1.0.0".into()),
        available_models: models.iter().map(|model| (*model).to_owned()).collect(),
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::new(),
        observed_unix: 1,
        login_failure_valid_until_unix: None,
        unavailable_reason: None,
    }
}

/// copilot 的 F-COP8 現有證據：最新 discovery 紀錄含 RealJobResult 且已登入。
fn copilot_discovery() -> DiscoveryRecord {
    DiscoveryRecord {
        harness: HarnessKind::Copilot,
        cli_present: true,
        version: Some("1.0.92".into()),
        available_models: vec!["mai-code-1.1-flash".into()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::from([DiscoverySignalKind::RealJobResult]),
        observed_unix: 1,
        login_failure_valid_until_unix: None,
        unavailable_reason: None,
    }
}

/// 隔離站台：凍結檢查 (f)(g)(i)(j) 所需的外部事實，全部來自真實來源（不呼叫 docker）。
/// - 受管 repo：fixture 的 HEAD 為 base；`m5-trial`、`m5-inject` 指向 base。
/// - RC source tree：環境 `THALA_BUILD_SOURCE_TREE`＝base 的 tree（RC image label 的同源值）。
/// - current release：`releases/current` 指向的 manifest 之 source_tree＝RC build-id。
/// - tier 表：已載入 `m5-owner-63` 正式 roster。
/// - copilot：可選地種入一筆含 RealJobResult 的 discovery 紀錄。
struct Site {
    runtime: common::TestRuntime,
    config: DaemonConfig,
    base: String,
    tree: String,
    rc_build: BuildId,
}

impl Site {
    fn new(copilot_real_job: bool) -> Self {
        let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
        let mut config = common::cli::config(&runtime).expect("build injected CLI config");
        let base = git_output(&runtime, &["rev-parse", "--verify", "HEAD"]);
        let tree = git_output(&runtime, &["rev-parse", "--verify", "HEAD^{tree}"]);
        git_output(&runtime, &["update-ref", "refs/heads/m5-trial", &base]);
        git_output(&runtime, &["update-ref", "refs/heads/m5-inject", &base]);
        config.capability_tiers = Some(thala_testkit::m5_input::legacy_trial().tier_set);
        // 判斷服務 UID 改由設定提供：與容器預設一致，讓第 17 項的繞過取樣有可比對的 UID。
        config.judgment_uid = Some((23_013, 23_013));
        config.judgment_proxy_uid = Some((23_014, 23_014));
        for table in &mut config.harness_tables {
            if matches!(
                table.harness,
                HarnessKind::Claude | HarnessKind::Pi | HarnessKind::Copilot
            ) {
                table.dispatch_enabled = true;
            }
        }

        config.api_profiles = vec![thala_domain::agent::ApiProfileRecord {
            profile: "vertex".into(),
            endpoint: thala_domain::agent::ApiEndpointKind::GoogleVertex,
            base_url: "https://aiplatform.googleapis.com".into(),
            models: vec!["gemini-4-argon".into()],
            key_file: "pi/vertex-key".into(),
            unit_kind: thala_domain::budget::BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(1),
            budget_version: 1,
            provider_env: BTreeMap::from([
                ("GOOGLE_CLOUD_PROJECT".into(), "fixture".into()),
                ("GOOGLE_CLOUD_LOCATION".into(), "global".into()),
            ]),
        }];
        config
            .inherited_env
            .insert("THALA_BUILD_SOURCE_TREE".into(), tree.clone());
        // 容器內 `/etc/thala/m5-exit/` 的測試替身（test-support）：submit 讀凍結登記清單不碰真實系統路徑。
        config.inherited_env.insert(
            M5_EXIT_DIR_ENV.into(),
            config_bundle_dir(&runtime).to_string_lossy().into_owned(),
        );
        let releases = runtime.root.path().join("releases");
        config.paths.release_root = releases.to_string_lossy().into_owned();

        let connection = migrated_store::open(Path::new(&config.paths.state_db));
        let rc_build = build_id_of_tree(&tree);
        let manifest = release_manifest(rc_build);
        thala_store::write::record_release_manifest(&connection, &manifest)
            .expect("record current release manifest");
        link_current(&releases, &manifest.release);
        thala_store::write::record_capability_tier_set(
            &connection,
            &CapabilityTierSetRecord {
                revision: TIER_REVISION.into(),
                entries: trial_tier_entries(),
            },
            1,
        )
        .expect("record loaded tier set");
        thala_store::write::persist_discovery_batch(
            &connection,
            &SnapshotBody::AgentCapability {
                available: Vec::new(),
                discovered: vec![
                    discovery(
                        HarnessKind::Claude,
                        &["claude-haiku-5-5", "claude-sonnet-5-5"],
                    ),
                    discovery(HarnessKind::Pi, &["gemini-4-argon"]),
                ],
            },
            None,
            1,
        )
        .expect("persist claude and pi discovery");
        if copilot_real_job {
            thala_store::write::persist_discovery_batch(
                &connection,
                &SnapshotBody::AgentCapability {
                    available: Vec::new(),
                    discovered: vec![copilot_discovery()],
                },
                None,
                1,
            )
            .expect("persist copilot discovery");
        }
        drop(connection);
        Self {
            runtime,
            config,
            base,
            tree,
            rc_build,
        }
    }
}

/// 凍結包：freeze.json、price-table.json、issues.json、（可選）signoffs.json 同目錄（§5.1 第 3 點），
/// 以及 J13 的 preflight 證據（§5.2、J14；實作期修訂，WP4 review7 #4）。
/// price／issues 以 JSON 值保存，讓測試可直接改成「檔案不合格」的形狀（例如缺欄位）。
#[derive(Clone)]
struct FreezeBundle {
    freeze: MeasurementFreezeRecord,
    price: Value,
    issues: Value,
    signoffs: Option<Value>,
    /// `None`＝寫一份 build-id＝凍結 `rc_build_id` 的合格證據；`Some(files)`＝只寫這些（檔名, 內容）。
    preflight: Option<Vec<(String, Value)>>,
}

impl FreezeBundle {
    /// 合法凍結包（base＝站台 base）：digest 與 issues 登記已重算，Full 路由可安裝。
    fn valid(site: &Site) -> Self {
        Self::valid_at(site, &site.base)
    }

    /// 合法凍結包，base_commit 指定為 `base`（issues 登記同步指向它）。
    fn valid_at(site: &Site, base: &str) -> Self {
        let price = serde_json::to_value(PriceTableRecord {
            revision: "m5-price-1".into(),
            effective_date: "2026-10-01".into(),
            currency: "USD".into(),
            entries: Vec::new(),
        })
        .expect("價格表 JSON");
        let issues = serde_json::to_value(
            (1..=12)
                .map(|n| registered_issue(n, base))
                .collect::<Vec<_>>(),
        )
        .expect("issues JSON");
        let mut freeze = freeze_fields(site.rc_build, base);
        thala_testkit::m5_input::attach(&mut freeze, thala_testkit::m5_input::legacy_trial());
        freeze.price_table_digest = Digest::of(&price);
        freeze.issue_registry_digest = Digest::of(&issues);
        freeze.freeze_digest = freeze_digest(&freeze);
        Self {
            freeze: freeze.clone(),
            price,
            issues,
            signoffs: Some(
                serde_json::json!([{ "signoff_id": "so-f10", "subject": "measurement_routes", "subject_ref": freeze.freeze_digest, "note": "fixture", "signed_date": "2026-11-29" }]),
            ),
            preflight: None,
        }
    }

    /// 重算凍結 digest（內容改動後呼叫，使 digest 檢查通過、讓其他檢查獨立被測）。
    fn reseal(&mut self) {
        self.freeze.freeze_digest = freeze_digest(&self.freeze);
        let record = json!({"signoff_id":"so-f10","subject":"measurement_routes","subject_ref":self.freeze.freeze_digest,"note":"fixture approval","signed_date":"2026-11-29"});
        let rows = self
            .signoffs
            .get_or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap();
        if let Some(row) = rows
            .iter_mut()
            .find(|row| row["subject"] == "measurement_routes")
        {
            *row = record;
        } else {
            rows.push(record);
        }
    }

    /// 重算 issues 登記 digest 並重算凍結 digest。
    fn reseal_issues(&mut self) {
        self.freeze.issue_registry_digest = Digest::of(&self.issues);
        self.reseal();
    }

    fn write(&self, dir: &Path) -> PathBuf {
        fs::create_dir_all(dir).expect("建立凍結目錄");
        fs::write(
            dir.join("freeze.json"),
            serde_json::to_vec_pretty(&self.freeze).expect("凍結 JSON"),
        )
        .expect("寫入 freeze.json");
        fs::write(
            dir.join("price-table.json"),
            serde_json::to_vec_pretty(&self.price).expect("價格表 JSON"),
        )
        .expect("寫入 price-table.json");
        fs::write(
            dir.join("issues.json"),
            serde_json::to_vec_pretty(&self.issues).expect("issues JSON"),
        )
        .expect("寫入 issues.json");
        match &self.signoffs {
            Some(signoffs) => fs::write(
                dir.join("signoffs.json"),
                serde_json::to_vec_pretty(signoffs).expect("signoffs JSON"),
            )
            .expect("寫入 signoffs.json"),
            None => {
                let _ = fs::remove_file(dir.join("signoffs.json"));
            }
        }
        for entry in fs::read_dir(dir).expect("列出凍結目錄") {
            let path = entry.expect("凍結目錄項").path();
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("preflight-"))
            {
                fs::remove_file(&path).expect("移除舊 preflight 證據");
            }
        }
        let preflight = self.preflight.clone().unwrap_or_else(|| {
            vec![(PREFLIGHT_EVIDENCE.into(), {
                let mut view = ready_preflight_evidence(self.freeze.rc_build_id);
                view["freeze_digest"] = serde_json::json!(self.freeze.freeze_digest);
                view
            })]
        });
        for (name, view) in preflight {
            fs::write(
                dir.join(name),
                serde_json::to_vec_pretty(&view).expect("preflight JSON"),
            )
            .expect("寫入 preflight 證據");
        }
        dir.join("freeze.json")
    }
}

/// test-support：submit 讀凍結登記清單的目錄（替代容器內 `/etc/thala/m5-exit/`）。
const M5_EXIT_DIR_ENV: &str = "THALA_TEST_M5_EXIT_DIR";

/// 站台的 `/etc/thala/m5-exit/` 替身（owner 依 J14 放凍結包的 config bind）。
fn config_bundle_dir(runtime: &common::TestRuntime) -> PathBuf {
    runtime.root.path().join("etc-thala").join("m5-exit")
}

/// 預設的 J13 證據檔名（`thala-ctl m5 preflight` 的 `preflight-<date -u +%Y%m%dT%H%M%SZ>.json`）。
const PREFLIGHT_EVIDENCE: &str = "preflight-20261029T000000Z.json";

/// §1.7 的 18 項（ReadinessCheckKind 的 snake_case 名）。
const READINESS_KINDS: [&str; 18] = [
    "rc_build_id",
    "schema_version",
    "credentials",
    "copilot_state",
    "harness_discovery",
    "quota_snapshot",
    "disk",
    "load",
    "flaky_prerequisite",
    "issue_supply",
    "clock_skew",
    "egress_sampler",
    "trial_branch",
    "host_egress_capture",
    "tier_coverage",
    "credential_scope",
    "judgment_provider",
    "follow_up_policy",
];

/// 合格的 J13 證據（ReadinessView）：18 項皆 pass、ready、build-id＝`build`。
fn ready_preflight_evidence(build: BuildId) -> Value {
    json!({
        "checks": READINESS_KINDS
            .iter()
            .map(|kind| json!([kind, "pass", "fixture"]))
            .collect::<Vec<_>>(),
        "ready": true,
        "build_id": build,
    })
}

/// 與 domain 測試夾具同型的合法凍結欄位；digest 欄位由 [`FreezeBundle::valid_at`] 重算。
fn freeze_fields(rc_build: BuildId, base: &str) -> MeasurementFreezeRecord {
    MeasurementFreezeRecord {
        measurement_input: None,
        freeze_digest: Digest([0; 32]),
        schema_version: 1,
        source_repo: TARGET_REPO.into(),
        rc_build_id: rc_build,
        target_repo: TARGET_REPO.into(),
        trial_branch: "m5-trial".into(),
        inject_branch: "m5-inject".into(),
        evidence_branch: "m5-evidence".into(),
        base_commit: base.into(),
        issue_registry_digest: Digest([0; 32]),
        taxonomy_revision: TAXONOMY_REVISION.into(),
        counted_kinds: counted_intervention_kinds(),
        min_cohort_items: 8,
        wall_limit_secs: 172_800,
        wall_clock_policy: WallClockPolicyKind::ExcludeFinalApprovalWait,
        suspension_clock: SuspensionClockKind::ExcludeSuspended,
        approval_wait_cap_secs: 43_200,
        deduction_total_cap_secs: 86_400,
        mean_intervention_max_milli: 1_000,
        zero_intervention_min_milli: 750,
        cost_ratio_max_milli: 1_500,
        statistic: StatDefinitionKind::NearestRank,
        regression_window_secs: 604_800,
        parallel_window_secs: 1_800,
        parallel_min_active_claims: 3,
        parallel_gap_tolerance_secs: 300,
        price_table_digest: Digest([0; 32]),
        control_group_schema_revision: "m5-control-1".into(),
        size_rule_revision: "m5-size-1".into(),
        route_version: RouteVersionKind::Full,
        tier_set_revision: TIER_REVISION.into(),
        tier_set_digest: Digest::of(&trial_tier_entries()),
        command_map: Vec::new(),
        envelope: TrialEnvelopeRecord {
            tokens_per_job_p90: None,
            tokens_per_job_p90_by_route: None,
            claude_kilo_tokens_per_basis_point: BTreeMap::from([
                (
                    AgentModel {
                        harness: "claude".into(),
                        model: "claude-haiku-5-5".into(),
                    },
                    1_000,
                ),
                (
                    AgentModel {
                        harness: "claude".into(),
                        model: "claude-sonnet-5-5".into(),
                    },
                    1_000,
                ),
            ]),
            per_harness: vec![
                HarnessEnvelopeRecord {
                    harness: HarnessKind::Pi,
                    model: Some("gemini-4-argon".into()),
                    profile: Some("vertex".into()),
                    limit: EnvelopeLimitKind::KiloTokens(10_000),
                    share_basis_points: None,
                },
                HarnessEnvelopeRecord {
                    harness: HarnessKind::Claude,
                    model: Some("claude-haiku-5-5".into()),
                    profile: None,
                    limit: EnvelopeLimitKind::WeeklyQuotaBasisPoints(10_000),
                    share_basis_points: None,
                },
                HarnessEnvelopeRecord {
                    harness: HarnessKind::Claude,
                    model: Some("claude-sonnet-5-5".into()),
                    profile: None,
                    limit: EnvelopeLimitKind::WeeklyQuotaBasisPoints(10_000),
                    share_basis_points: None,
                },
                HarnessEnvelopeRecord {
                    harness: HarnessKind::Copilot,
                    model: Some("mai-code-1.1-flash".into()),
                    profile: None,
                    limit: EnvelopeLimitKind::Requests(100_000),
                    share_basis_points: None,
                },
            ],
            per_claim_job_max: 24,
            warn_basis_points: 8_000,
            suspend_basis_points: 10_000,
            max_consecutive_429: 6,
            cooldown_secs: 300,
            throttle_suspend_secs: 7_200,
        },
        lane_caps: BTreeMap::from([(LaneKind::Coverage, 6), (LaneKind::FaultInjection, 14)]),
        skip_cap: 1,
        break_glass_readiness_threshold: 2,
        rc_subset_fixtures: vec!["F-RC1".into()],
        follow_up_issue_authors: BTreeSet::from(["owner".to_owned()]),
        follow_up_check_max_age_secs: 86_400,
        break_glass_event_gap_secs: 1_800,
        child_allowance_cap: None,
        judgment_outbound_revision: "m5-outbound-1".into(),
    }
}

/// 下層包絡測試使用單一 Pi 列；CLI install 的凍結 fixture 則使用完整路由 roster。
fn pi_only_freeze(site: &Site) -> MeasurementFreezeRecord {
    let mut freeze = FreezeBundle::valid(site).freeze;
    freeze
        .envelope
        .per_harness
        .retain(|row| row.harness == HarnessKind::Pi);
    let mut input = thala_testkit::m5_input::legacy_trial();
    input.builders.retain(|m| m.harness == "pi");
    input.required_routes.retain(|m| m.harness != "copilot");
    input
        .tier_set
        .entries
        .retain(|e| e.agent_model.harness != "copilot");
    thala_testkit::m5_input::attach(&mut freeze, input);
    freeze.freeze_digest = freeze_digest(&freeze);
    freeze
}

/// 測試資料明示路由政策與角色；不在產品或 reseal 自動補名單。
fn fixture_route(site: &mut Site, freeze: &mut MeasurementFreezeRecord, route: RouteVersionKind) {
    freeze.route_version = route;
    let mut input = thala_testkit::m5_input::legacy_trial();
    if route == RouteVersionKind::NoCopilot {
        input.builders.retain(|m| m.harness != "copilot");
        input.required_routes.retain(|m| m.harness != "copilot");
        input
            .tier_set
            .entries
            .retain(|e| e.agent_model.harness != "copilot");
        input.tier_set.revision = "fixture-no-copilot".into();
        freeze
            .envelope
            .per_harness
            .retain(|r| r.harness != HarnessKind::Copilot);
    }
    thala_testkit::m5_input::attach(freeze, input.clone());
    site.config.capability_tiers = Some(input.tier_set.clone());
    thala_store::write::record_capability_tier_set(
        &site_connection(site),
        &input.tier_set,
        unix_now(),
    )
    .unwrap();
}

fn registered_issue(number: u32, base: &str) -> RegisteredIssueRecord {
    RegisteredIssueRecord {
        issue: CohortItemKey {
            repo: TARGET_REPO.into(),
            issue: number.to_string(),
        },
        title: format!("base 上可重現的缺陷 {number}"),
        created_date: "2026-10-01".into(),
        base_commit: base.into(),
        reproduction: NonEmptyString::new("在 base 以 cargo test 重現，預期通過、實際失敗")
            .expect("非空重現說明"),
    }
}

/// `CopilotRouteWaiver` 簽註列（signoffs.json 的一筆）。
fn routes_signoff(freeze: &MeasurementFreezeRecord) -> Value {
    json!({"signoff_id":"so-f10", "subject":"measurement_routes", "subject_ref":freeze.freeze_digest, "note":"fixture routes", "signed_date":"2026-11-29"})
}

fn copilot_route_waiver() -> Value {
    serde_json::to_value(OwnerSignoffRecord {
        signoff_id: "so-1".into(),
        subject: SignoffSubjectKind::CopilotRouteWaiver,
        subject_ref: "copilot".into(),
        note: NonEmptyString::new("owner 本月停用 copilot 非互動，豁免 Full 路由")
            .expect("非空說明"),
        signed_date: "2026-10-20".into(),
    })
    .expect("簽註 JSON")
}

fn freeze_rows(config: &DaemonConfig) -> i64 {
    let connection = thala_store::connection::open_read_only(common::cli::state_db(config))
        .expect("開啟測試 state db");
    connection
        .query_row("SELECT COUNT(*) FROM measurement_freezes", [], |row| {
            row.get(0)
        })
        .expect("計算凍結列")
}

fn install(runtime: &common::TestRuntime, config: &DaemonConfig, file: &Path) -> Output {
    common::cli::run(
        runtime,
        config,
        &[
            "trial",
            "freeze",
            "install",
            "--file",
            file.to_str().expect("UTF-8 路徑"),
        ],
    )
    .expect("run thala trial freeze install")
}

/// 在站台內安裝一個凍結包；回傳輸出與安裝後的凍結列數。
fn attempt(site: &Site, bundle: &FreezeBundle) -> (Output, i64) {
    let file = bundle.write(&site.runtime.root.path().join("m5-exit"));
    let output = install(&site.runtime, &site.config, &file);
    (output, freeze_rows(&site.config))
}

fn assert_installed(output: &Output, rows: i64, case: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{case} 應安裝成功：{stderr}");
    assert!(
        String::from_utf8_lossy(&output.stdout).starts_with("OK freeze="),
        "{case} 應印出 OK 行"
    );
    assert_eq!(rows, 1, "{case} 應寫入一列凍結");
}

fn assert_refused_without_row(output: &Output, rows: i64, case: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(3),
        "{case} 應 REFUSED（退出 3）：{stderr}"
    );
    assert!(
        stderr.contains("REFUSED"),
        "{case} 應印出 REFUSED：{stderr}"
    );
    assert_eq!(rows, 0, "{case} 不得寫入任何凍結列");
}

fn assert_refused_without_row_keeping_one(output: &Output, rows: i64, case: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(3),
        "{case} 應 REFUSED（退出 3）：{stderr}"
    );
    assert!(
        stderr.contains("REFUSED"),
        "{case} 應印出 REFUSED：{stderr}"
    );
    assert_eq!(rows, 1, "{case} 不得新增凍結列（仍只有原本的一列）");
}

#[test]
fn s18_1_freeze_install_checks_digest_taxonomy_price_issues_rc_route() {
    // 控制組：合法凍結（Full、copilot 已有 F-COP8 紀錄）可安裝；否則下列 REFUSED 可能只是夾具壞掉。
    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&output, rows, "合法凍結");

    // 凍結路由中的 Sonnet reviewer 必須有唯一可歸屬的包絡列。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.freeze.envelope.per_harness.retain(|row| {
        !(row.harness == HarnessKind::Claude && row.model.as_deref() == Some("claude-sonnet-5-5"))
    });
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "缺少 Sonnet reviewer per_harness 列");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("claude-sonnet-5-5"),
        "拒絕原因應指出缺少的 Sonnet reviewer：{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // 同一 Sonnet reviewer 對到兩列時也不能含糊安裝。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    let sonnet = bundle
        .freeze
        .envelope
        .per_harness
        .iter()
        .find(|row| {
            row.harness == HarnessKind::Claude && row.model.as_deref() == Some("claude-sonnet-5-5")
        })
        .expect("valid Full route has a Sonnet reviewer envelope")
        .clone();
    bundle.freeze.envelope.per_harness.push(sonnet);
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "重複 Sonnet reviewer per_harness 列");

    // digest：凍結內容改動但未重算 freeze_digest。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.freeze.wall_limit_secs += 1;
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "凍結 digest 不符");

    // taxonomy：改版本並重算 digest。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.freeze.taxonomy_revision = "m5-taxonomy-2".into();
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "taxonomy 不符");

    // 價格表：price-table.json 改一位，凍結仍載著原 digest。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.price["revision"] = json!("m5-price-2");
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "價格表 digest 不符");

    // issues：登記內容改一位，凍結仍載著原 digest。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.issues[0]["title"] = json!("被改過的標題");
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "issues 登記 digest 不符");

    // build-id：RC build-id 改一位（重算 digest）；與目前 Core release 的 build-id 不符。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    let mut flipped = site.rc_build.0 .0;
    flipped[0] ^= 1;
    bundle.freeze.rc_build_id = BuildId(Digest(flipped));
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "rc_build_id 與目前 release 不符");

    // 路由：Full 改為 NoCopilot 但沒有 CopilotRouteWaiver 簽註。
    let mut site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    fixture_route(&mut site, &mut bundle.freeze, RouteVersionKind::NoCopilot);
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "NoCopilot 缺 owner 豁免簽註");

    // 路由：NoCopilot 的簽註列主題不是 CopilotRouteWaiver。
    let mut site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    fixture_route(&mut site, &mut bundle.freeze, RouteVersionKind::NoCopilot);
    bundle.reseal();
    let mut wrong = copilot_route_waiver();
    wrong["subject"] = json!("lane_open");
    bundle.signoffs = Some(json!([wrong]));
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "NoCopilot 簽註主題不符");

    // 路由：Full 但 copilot 沒有 F-COP8 紀錄（站台未種入 discovery）。
    let site = Site::new(false);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_refused_without_row(&output, rows, "Full 但 copilot 無 F-COP8 紀錄");

    // 路由：NoCopilot 有 owner 豁免簽註時可安裝（copilot 紀錄不影響此路由）。
    let mut site = Site::new(false);
    let mut bundle = FreezeBundle::valid(&site);
    fixture_route(&mut site, &mut bundle.freeze, RouteVersionKind::NoCopilot);
    bundle.reseal();
    bundle.signoffs = Some(json!([
        copilot_route_waiver(),
        routes_signoff(&bundle.freeze)
    ]));
    let (output, rows) = attempt(&site, &bundle);
    assert_installed(&output, rows, "NoCopilot 含 owner 豁免簽註");
}

#[test]
fn s18_1_full_route_uses_latest_copilot_discovery_record() {
    // 曾成功（RealJobResult）但最新一筆為 OwnerDisabled：與 preflight 第 4 項一致，不得安裝。
    let site = Site::new(true);
    let connection = thala_store::connection::open_path(Path::new(&site.config.paths.state_db))
        .expect("open test store");
    let mut disabled = copilot_discovery();
    disabled.signals = BTreeSet::new();
    disabled.unavailable_reason = Some(thala_domain::agent::UnavailableReasonKind::OwnerDisabled);
    thala_store::write::persist_discovery_batch(
        &connection,
        &SnapshotBody::AgentCapability {
            available: Vec::new(),
            discovered: vec![disabled],
        },
        None,
        2,
    )
    .expect("persist later owner-disabled copilot discovery");
    drop(connection);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_refused_without_row(&output, rows, "Full 但 copilot 最新紀錄為 OwnerDisabled");
}

#[test]
fn s18_1_counted_kinds_must_equal_domain_list() {
    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&output, rows, "合法 counted_kinds");

    // 少一種計入類別（重算 digest，讓 counted_kinds 檢查獨立被測）。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.freeze.counted_kinds.pop();
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "少一種計入類別");

    // 重複一種計入類別（集合相等但不是原清單）。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    let first = bundle.freeze.counted_kinds[0];
    bundle.freeze.counted_kinds.push(first);
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "計入類別重複");
}

#[test]
fn m5_iss5_registry_entry_requires_base_commit_and_reproduction() {
    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&output, rows, "合法 issues 登記");

    // base_commit 與凍結不同（登記 digest 已重算，確保是 base_commit 檢查擋下）。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.issues[3]["base_commit"] = json!(OTHER_COMMIT);
    bundle.reseal_issues();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "登記 base_commit 與凍結不同");

    // reproduction 只有空白。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.issues[0]["reproduction"] = json!("   ");
    bundle.reseal_issues();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "reproduction 空白");

    // reproduction 欄位缺漏。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.issues[0]
        .as_object_mut()
        .expect("issue 物件")
        .remove("reproduction");
    bundle.reseal_issues();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "reproduction 缺漏");

    // 登記下限讀凍結值 min_cohort_items＋skip_cap（§5.1 第 3 點 (e)；實作期修訂，m5-owner-43 連帶，WP4 review7）：
    // 本夾具凍結 8＋1，9 筆可裝、8 筆 REFUSED。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle
        .issues
        .as_array_mut()
        .expect("issues 陣列")
        .truncate(9);
    bundle.reseal_issues();
    let (output, rows) = attempt(&site, &bundle);
    assert_installed(&output, rows, "登記恰為 min_cohort_items＋skip_cap 筆");

    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle
        .issues
        .as_array_mut()
        .expect("issues 陣列")
        .truncate(8);
    bundle.reseal_issues();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "登記少於 min_cohort_items＋skip_cap 筆");
    assert_registry_minimum_refusal(&output, 9);

    // 下限不是常數：凍結把 min_cohort_items 提高到 12 時，12 筆也不足（需 13）。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.freeze.min_cohort_items = 12;
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "登記少於凍結值提高後的下限");
    assert_registry_minimum_refusal(&output, 13);
}

/// 登記下限的 REFUSED 說明須點名凍結欄位與算出的下限（確認是 (e) 擋下，而非其他檢查）。
fn assert_registry_minimum_refusal(output: &Output, minimum: u64) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("min_cohort_items＋skip_cap") && stderr.contains(&format!("{minimum} 筆")),
        "應由登記下限擋下（下限 {minimum}）：{stderr}"
    );
}

/// m5-owner-43：cohort 只用這 6 個 issue（標籤 m5-cohort；登記順序即此順序）。
const OWNER43_COHORT: [u32; 6] = [7, 8, 9, 13, 14, 18];
/// m5-owner-43：對照臂 6 個 issue（標籤改 m5-control，由 pair-run 做，永不以 cohort 提交）。
const OWNER43_CONTROL: [u32; 6] = [10, 11, 12, 15, 16, 17];

impl FreezeBundle {
    /// m5-owner-43 的試跑凍結包：只登記 6 個 cohort issue，min_cohort_items 試跑值 5、skip_cap 1。
    fn owner43(site: &Site) -> Self {
        let mut bundle = Self::valid(site);
        bundle.freeze.min_cohort_items = 5;
        bundle.freeze.skip_cap = 1;
        bundle.issues =
            serde_json::to_value(registry_of(&site.base, &OWNER43_COHORT)).expect("issues JSON");
        bundle.reseal_issues();
        bundle
    }
}

#[test]
fn m5_iss5_owner43_six_issue_registry_installs_and_lower_bound_reads_freeze() {
    // 正例：6 筆登記（5＋1）可安裝。
    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::owner43(&site));
    assert_installed(&output, rows, "m5-owner-43 的 6 筆登記");

    // 反例：只剩 5 筆（少了 #18）→ REFUSED，不寫列。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::owner43(&site);
    bundle.issues.as_array_mut().expect("issues 陣列").pop();
    bundle.reseal_issues();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "m5-owner-43 只登記 5 筆");
    assert_registry_minimum_refusal(&output, 6);
}

#[test]
fn m5_iss1_owner43_registry_submits_in_order_without_skip() {
    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::owner43(&site));
    assert_installed(&output, rows, "安裝 m5-owner-43 凍結");
    let registry = registry_of(&site.base, &OWNER43_COHORT);

    // 依登記順序提交 6 張：#13 前的 #10～#12 不在登記清單，不需 skip。
    for number in OWNER43_COHORT {
        submit_cohort(&site, number, &registry)
            .unwrap_or_else(|error| panic!("登記 issue #{number} 依序提交應接受：{error:?}"));
    }
    assert_eq!(issue_event_rows(&site), 0, "依序提交不應需要任何 skip 事件");

    // 對照臂 issue 不在登記清單、也無 rc_defect 事件 → 不得以 cohort 提交。
    for number in OWNER43_CONTROL {
        assert!(
            is_store_refused(submit_cohort(&site, number, &registry)),
            "對照臂 #{number} 以 cohort 提交應 REFUSED"
        );
    }
}

#[test]
fn m5_pre7_follow_up_policy_required_before_t1() {
    // 合法邊界（與 §1.7 第 18 項同一口徑）：白名單一個合格 login、兩個數值取邊界。
    let site = Site::new(true);
    let mut boundary = FreezeBundle::valid(&site);
    boundary.freeze.follow_up_issue_authors = BTreeSet::from(["a".repeat(39)]);
    boundary.freeze.follow_up_check_max_age_secs = 3_600;
    boundary.freeze.break_glass_event_gap_secs = 60;
    boundary.reseal();
    let (output, rows) = attempt(&site, &boundary);
    assert_installed(&output, rows, "follow-up 口徑邊界值");

    let site = Site::new(true);
    let mut upper = FreezeBundle::valid(&site);
    upper.freeze.follow_up_check_max_age_secs = 604_800;
    upper.freeze.break_glass_event_gap_secs = 86_400;
    upper.reseal();
    let (output, rows) = attempt(&site, &upper);
    assert_installed(&output, rows, "follow-up 口徑上界");

    type Mutation = fn(&mut FreezeBundle);
    let cases: &[(&str, Mutation)] = &[
        ("白名單留空", |bundle| {
            bundle.freeze.follow_up_issue_authors.clear()
        }),
        ("login 含空白", |bundle| {
            bundle.freeze.follow_up_issue_authors = BTreeSet::from(["bad login".to_owned()])
        }),
        ("login 以 - 結尾", |bundle| {
            bundle.freeze.follow_up_issue_authors = BTreeSet::from(["owner-".to_owned()])
        }),
        ("login 超過 39 字元", |bundle| {
            bundle.freeze.follow_up_issue_authors = BTreeSet::from(["a".repeat(40)])
        }),
        ("login 以 - 開頭", |bundle| {
            bundle.freeze.follow_up_issue_authors = BTreeSet::from(["-owner".to_owned()])
        }),
        ("max_age=0", |bundle| {
            bundle.freeze.follow_up_check_max_age_secs = 0
        }),
        ("max_age 超過 604800", |bundle| {
            bundle.freeze.follow_up_check_max_age_secs = 604_801
        }),
        ("gap=0", |bundle| {
            bundle.freeze.break_glass_event_gap_secs = 0
        }),
        ("gap 超過 86400", |bundle| {
            bundle.freeze.break_glass_event_gap_secs = 86_401
        }),
    ];
    for (case, mutate) in cases {
        let site = Site::new(true);
        let mut bundle = FreezeBundle::valid(&site);
        mutate(&mut bundle);
        bundle.reseal();
        let (output, rows) = attempt(&site, &bundle);
        assert_refused_without_row(&output, rows, case);
    }
}

#[test]
fn s18_1_freeze_install_refuses_second_active_and_bad_caps() {
    // 同一站台：第一次安裝成功，第二次因已有 active 凍結被拒，列數不變。
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    let (output, rows) = attempt(&site, &bundle);
    assert_installed(&output, rows, "第一次安裝");
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row_keeping_one(&output, rows, "第二次安裝");

    // 上限違反（§5.1 第 3 點 (l)）：每一種都必須被拒。
    let site = Site::new(true);
    let mut skip = FreezeBundle::valid(&site);
    skip.freeze.skip_cap = 2;
    skip.reseal();
    let (output, rows) = attempt(&site, &skip);
    assert_refused_without_row(&output, rows, "skip_cap 超過 1");

    let site = Site::new(true);
    let mut approval = FreezeBundle::valid(&site);
    approval.freeze.approval_wait_cap_secs = 90_000;
    approval.reseal();
    let (output, rows) = attempt(&site, &approval);
    assert_refused_without_row(&output, rows, "approval_wait_cap 超過 deduction_total_cap");

    let site = Site::new(true);
    let mut deduction = FreezeBundle::valid(&site);
    deduction.freeze.deduction_total_cap_secs = deduction.freeze.wall_limit_secs;
    deduction.reseal();
    let (output, rows) = attempt(&site, &deduction);
    assert_refused_without_row(&output, rows, "deduction_total_cap 不小於 wall_limit");
}

#[test]
fn s18_1_freeze_install_refuses_invalid_envelope_parameters() {
    // F-FRZ1：移除任一包絡數值檢查，就會接受相應反例並寫入凍結列。
    for route in [RouteVersionKind::Full, RouteVersionKind::NoCopilot] {
        let mut site = Site::new(true);
        let template = FreezeBundle::valid(&site);
        for (case, envelope) in invalid_envelope_parameters(&template.freeze.envelope, route) {
            let mut bundle = FreezeBundle::valid(&site);
            fixture_route(&mut site, &mut bundle.freeze, route);
            bundle.freeze.envelope = envelope;
            bundle.signoffs = Some(json!([
                copilot_route_waiver(),
                routes_signoff(&bundle.freeze)
            ]));
            bundle.reseal();
            let (output, rows) = attempt(&site, &bundle);
            assert_refused_without_row(&output, rows, &format!("{route:?}: {case}"));
            assert!(String::from_utf8_lossy(&output.stderr).contains("envelope"));
        }
    }
}

/// owner 裁決的非法參數；Full 每列上限均須正值，NoCopilot 只豁免 copilot 列。
fn invalid_envelope_parameters(
    envelope: &TrialEnvelopeRecord,
    route: RouteVersionKind,
) -> Vec<(String, TrialEnvelopeRecord)> {
    let mut cases = Vec::new();
    for (field, value) in [
        ("max_consecutive_429", 0),
        ("warn_basis_points", 10_000),
        ("warn_basis_points", 10_001),
        ("suspend_basis_points", 0),
        ("cooldown_secs", 0),
    ] {
        let mut wire = serde_json::to_value(envelope).unwrap();
        wire[field] = json!(value);
        cases.push((
            format!("{field}={value}"),
            serde_json::from_value(wire).unwrap(),
        ));
    }
    for (index, row) in envelope.per_harness.iter().enumerate() {
        if route == RouteVersionKind::NoCopilot && row.harness == HarnessKind::Copilot {
            continue;
        }
        let mut invalid = envelope.clone();
        invalid.per_harness[index].limit = match row.limit {
            EnvelopeLimitKind::WeeklyQuotaBasisPoints(_) => {
                EnvelopeLimitKind::WeeklyQuotaBasisPoints(0)
            }
            EnvelopeLimitKind::KiloTokens(_) => EnvelopeLimitKind::KiloTokens(0),
            EnvelopeLimitKind::Requests(_) => EnvelopeLimitKind::Requests(0),
        };
        cases.push((format!("per_harness[{index}].limit=0"), invalid));
    }
    cases
}

#[test]
fn m5_pre3_invalid_envelope_parameters_fail_for_draft_and_active_freeze() {
    // F-PRE3：只在 install 驗證會漏掉草稿或既存的非法凍結；preflight 也必須拒絕。
    for route in [RouteVersionKind::Full, RouteVersionKind::NoCopilot] {
        let template_site = Site::new(true);
        let template = FreezeBundle::valid(&template_site);
        for (case, envelope) in invalid_envelope_parameters(&template.freeze.envelope, route) {
            let mut site = Site::new(true);
            let mut bundle = FreezeBundle::valid(&site);
            fixture_route(&mut site, &mut bundle.freeze, route);
            bundle.freeze.envelope = envelope;
            bundle.reseal();
            record_egress_sample(&site, unix_ms());
            let mut host = preflight_host(&site);
            host["freeze_draft"] = serde_json::to_value(&bundle.freeze).unwrap();
            host["branch_protection_signoffs"]
                .as_array_mut()
                .unwrap()
                .push(copilot_route_waiver());
            for active in [false, true] {
                if active {
                    // 直接經既有 store API 模擬未經 CLI 檢查的既存凍結。
                    install_freeze_direct(&site, &bundle.freeze);
                    host.as_object_mut().unwrap().remove("freeze_draft");
                }
                let output = run_preflight(&site, &host.to_string(), true);
                let view: Value = serde_json::from_slice(&output.stdout).unwrap();
                let (outcome, detail) = preflight_check(&view, "quota_snapshot");
                assert_eq!(
                    outcome, "fail",
                    "{route:?}: {case}, active={active}: {view}"
                );
                assert!(detail.contains("envelope"), "{case}: {detail}");
                assert_eq!(output.status.code(), Some(3), "{case}: {output:?}");
                assert_eq!(view["ready"], false, "{case}: {view}");
                assert_eq!(freeze_rows(&site.config), i64::from(active));
            }
        }
    }
}

#[test]
fn s18_1_freeze_install_accepts_envelope_boundaries_and_no_copilot_zero_limit() {
    for route in [RouteVersionKind::Full, RouteVersionKind::NoCopilot] {
        let mut site = Site::new(true);
        let mut bundle = FreezeBundle::valid(&site);
        fixture_route(&mut site, &mut bundle.freeze, route);
        bundle.freeze.envelope.max_consecutive_429 = 1;
        bundle.freeze.envelope.cooldown_secs = 1;
        bundle.freeze.envelope.warn_basis_points = 0;
        bundle.freeze.envelope.suspend_basis_points = 1;
        if route == RouteVersionKind::NoCopilot {
            for row in &mut bundle.freeze.envelope.per_harness {
                if row.harness == HarnessKind::Copilot {
                    row.limit = EnvelopeLimitKind::Requests(0);
                    row.share_basis_points = Some(0);
                }
            }
        }
        bundle.signoffs = Some(json!([
            copilot_route_waiver(),
            routes_signoff(&bundle.freeze)
        ]));
        bundle.reseal();
        let (output, rows) = attempt(&site, &bundle);
        assert_installed(&output, rows, &format!("{route:?} 合法邊界"));
        record_egress_sample(&site, unix_ms());
        let mut host = preflight_host(&site);
        host["branch_protection_signoffs"]
            .as_array_mut()
            .unwrap()
            .push(copilot_route_waiver());
        let output = run_preflight(&site, &host.to_string(), true);
        assert_eq!(output.status.code(), Some(0), "{route:?}: {output:?}");
        let view: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(preflight_check(&view, "quota_snapshot").0, "pass");
        assert_eq!(view["ready"], true);
    }
}

#[test]
fn s18_1_freeze_binds_target_repo_branches_and_base_commit() {
    // 控制組：base＝RC source tree 的 commit、兩分支皆在 base、tier 表已載入。
    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&output, rows, "合法的分支與 base 綁定");

    // base_commit ≠ RC source commit：另一個 commit（tree 不同），三分支與凍結都指向它；只有 RC label 不符。
    let site = Site::new(true);
    let other = git_output(
        &site.runtime,
        &[
            "commit-tree",
            EMPTY_TREE,
            "-p",
            &site.base,
            "-m",
            "other source",
        ],
    );
    git_output(
        &site.runtime,
        &["update-ref", "refs/heads/m5-trial", &other],
    );
    git_output(
        &site.runtime,
        &["update-ref", "refs/heads/m5-inject", &other],
    );
    let (output, rows) = attempt(&site, &FreezeBundle::valid_at(&site, &other));
    assert_refused_without_row(&output, rows, "base_commit 與 RC source tree 不符");

    // 受管 repo 缺 m5-inject 分支。
    let site = Site::new(true);
    git_output(&site.runtime, &["update-ref", "-d", "refs/heads/m5-inject"]);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_refused_without_row(&output, rows, "m5-inject 分支不存在");

    // m5-trial 的 tip 已前進（≠ base_commit）。
    let site = Site::new(true);
    let advanced = git_output(
        &site.runtime,
        &["commit-tree", &site.tree, "-p", &site.base, "-m", "advance"],
    );
    git_output(
        &site.runtime,
        &["update-ref", "refs/heads/m5-trial", &advanced],
    );
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_refused_without_row(&output, rows, "m5-trial tip ≠ base_commit");

    // trial＝inject。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.freeze.inject_branch = bundle.freeze.trial_branch.clone();
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "trial＝inject");

    // inject＝evidence。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.freeze.evidence_branch = bundle.freeze.inject_branch.clone();
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "inject＝evidence");

    // base_commit 不是完整 commit id（分支名也能解析，必須被拒）。
    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::valid_at(&site, "m5-trial"));
    assert_refused_without_row(&output, rows, "base_commit 非 40 hex");

    // tier_set_digest ≠ 已載入的 tier 表。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.freeze.tier_set_digest = Digest([7; 32]);
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "tier_set_digest 與已載入不符");

    // tier_set_revision 未載入。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.freeze.tier_set_revision = "m5-tier-9".into();
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "tier_set_revision 未載入");
}

// ---- WP4-4：lane open/close（規格 §5.4 第 2～4 點；F-LNE4、F-LNE8）----

use rusqlite::Connection;
use thala_domain::authorization::Authorization;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units, UsageSourceKind};
use thala_domain::child_claim::{child_spawn_evaluation, ChildClaimAllowanceRecord};
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{BudgetId, ChildName, ClaimId, SpecId};
use thala_domain::projection::{SubmitPlacementRecord, SubmitRecord};
use thala_domain::workflow::{ChildClaimDeclaration, Workflow};
use thala_store::connection::open_in_memory;
use thala_testkit::builders::ClaimFactsBuilder;

/// store 層判定 REFUSED（`StoreError::InvalidData` 開頭 「REFUSED」）。
fn is_store_refused<T: std::fmt::Debug>(
    result: Result<T, thala_store::connection::StoreError>,
) -> bool {
    matches!(
        result,
        Err(thala_store::connection::StoreError::InvalidData(message)) if message.starts_with("REFUSED")
    )
}

/// lane 測試用 active 凍結（coverage caps＝6），寫入一列後回傳。
fn lane_freeze(
    conn: &Connection,
    repo: &str,
) -> thala_domain::measurement::MeasurementFreezeRecord {
    let mut freeze = thala_domain::measurement::MeasurementFreezeRecord {
        measurement_input: None,
        freeze_digest: thala_domain::digest::Digest([0; 32]),
        schema_version: 1,
        source_repo: repo.into(),
        rc_build_id: thala_domain::ids::BuildId(thala_domain::digest::Digest([9; 32])),
        target_repo: repo.into(),
        trial_branch: "m5-trial".into(),
        inject_branch: "m5-inject".into(),
        evidence_branch: "m5-evidence".into(),
        base_commit: "a".repeat(40),
        issue_registry_digest: thala_domain::digest::Digest([1; 32]),
        taxonomy_revision: TAXONOMY_REVISION.into(),
        counted_kinds: counted_intervention_kinds(),
        min_cohort_items: 8,
        wall_limit_secs: 172_800,
        wall_clock_policy: WallClockPolicyKind::ExcludeFinalApprovalWait,
        suspension_clock: SuspensionClockKind::ExcludeSuspended,
        approval_wait_cap_secs: 43_200,
        deduction_total_cap_secs: 86_400,
        mean_intervention_max_milli: 1_000,
        zero_intervention_min_milli: 750,
        cost_ratio_max_milli: 1_500,
        statistic: StatDefinitionKind::NearestRank,
        regression_window_secs: 604_800,
        parallel_window_secs: 1_800,
        parallel_min_active_claims: 3,
        parallel_gap_tolerance_secs: 300,
        price_table_digest: thala_domain::digest::Digest([2; 32]),
        control_group_schema_revision: "m5-control-1".into(),
        size_rule_revision: "m5-size-1".into(),
        route_version: RouteVersionKind::Full,
        tier_set_revision: "tier-1".into(),
        tier_set_digest: thala_domain::digest::Digest([3; 32]),
        command_map: Vec::new(),
        envelope: TrialEnvelopeRecord {
            tokens_per_job_p90: None,
            tokens_per_job_p90_by_route: None,
            claude_kilo_tokens_per_basis_point: Default::default(),
            per_harness: vec![HarnessEnvelopeRecord {
                harness: thala_domain::agent::HarnessKind::Pi,
                model: Some("gemini-4-argon".into()),
                profile: Some("vertex".into()),
                limit: EnvelopeLimitKind::KiloTokens(10_000),
                share_basis_points: None,
            }],
            per_claim_job_max: 24,
            warn_basis_points: 8_000,
            suspend_basis_points: 10_000,
            max_consecutive_429: 6,
            cooldown_secs: 300,
            throttle_suspend_secs: 7_200,
        },
        lane_caps: BTreeMap::from([(LaneKind::Coverage, 6), (LaneKind::FaultInjection, 14)]),
        skip_cap: 1,
        break_glass_readiness_threshold: 2,
        rc_subset_fixtures: vec!["F-RC1".into()],
        follow_up_issue_authors: BTreeSet::from(["owner".to_owned()]),
        follow_up_check_max_age_secs: 86_400,
        break_glass_event_gap_secs: 1_800,
        child_allowance_cap: None,
        judgment_outbound_revision: "m5-outbound-1".into(),
    };
    freeze.freeze_digest = freeze_digest(&freeze);
    thala_testkit::m5_input::attach(&mut freeze, thala_testkit::m5_input::claim_builder());
    thala_store::write::install_measurement_freeze(conn, &freeze, 500).unwrap();
    freeze
}

/// 以 lane 提交的 coverage root claim（無 issue、target＝m5-trial、無子 claim 授權）。
fn submit_coverage(
    conn: &Connection,
    freeze: &thala_domain::measurement::MeasurementFreezeRecord,
    workflow: &Workflow,
    lane_id: &str,
    number: u32,
) -> Result<ClaimId, thala_store::connection::StoreError> {
    submit_coverage_as(conn, freeze, workflow, lane_id, number, None)
}

/// 同 [`submit_coverage`]；`allowance` 為 Some 時父授權帶子 claim 授權（可派生子 claim）。
fn submit_coverage_as(
    conn: &Connection,
    freeze: &thala_domain::measurement::MeasurementFreezeRecord,
    workflow: &Workflow,
    lane_id: &str,
    number: u32,
    allowance: Option<ChildClaimAllowanceRecord>,
) -> Result<ClaimId, thala_store::connection::StoreError> {
    let facts = ClaimFactsBuilder::new(&format!("cov-{number}")).build();
    let mut spec = facts.spec.clone();
    spec.id = SpecId::from(format!("spec-cov-{number}"));
    let budget = Budget::new(
        BudgetId::from(format!("budget-cov-{number}")),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(100),
    )
    .expect("budget");
    let authorization = coverage_authorization(&facts.authorization, freeze, allowance);
    let record = SubmitRecord {
        claim: facts.claim.id.clone(),
        issue: None,
        repo: facts.claim.repo.to_string(),
        target_branch: "m5-trial".into(),
        spec,
        authorization,
        budget,
        workflow: workflow.kind,
    };
    let placement = SubmitPlacementRecord {
        lane: Some(lane_id.to_string()),
        spec_inputs: Vec::new(),
    };
    thala_store::write::submit_claim_m5(conn, &record, workflow, &placement, &[], 2_000)
}

/// 目前 state db 內 measurement_lanes 列數。
fn lane_rows(config: &DaemonConfig) -> i64 {
    let connection = thala_store::connection::open_read_only(common::cli::state_db(config))
        .expect("開啟測試 state db");
    connection
        .query_row("SELECT COUNT(*) FROM measurement_lanes", [], |row| {
            row.get(0)
        })
        .expect("計算 lane 列")
}

#[test]
fn m5_lne4_lane_cap_refuses_dilution() {
    let conn = open_in_memory().unwrap();
    let repo = ClaimFactsBuilder::new("cov-root")
        .build()
        .claim
        .repo
        .to_string();
    let freeze = lane_freeze(&conn, &repo);
    let workflow =
        include_str!("../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json");
    let workflow: Workflow =
        serde_json::from_str(workflow).expect("multi_producer_integrate workflow");
    let lane = thala_store::write::open_measurement_lane(
        &conn,
        LaneKind::Coverage,
        "dilution test",
        None,
        "so-1",
        1_000,
    )
    .expect("開 coverage lane");

    // 第 1 張根 claim 帶子 claim 授權；其子 claim 經 Core 派生並掛同一 lane，但不計入 cap（只計根 claim）。
    let parent_workflow = with_child_declaration(&workflow);
    submit_coverage_as(
        &conn,
        &freeze,
        &parent_workflow,
        &lane.lane_id,
        1,
        Some(child_allowance()),
    )
    .expect("第 1 張（帶子授權的根）應通過");
    for number in 2..=5 {
        submit_coverage(&conn, &freeze, &workflow, &lane.lane_id, number)
            .unwrap_or_else(|error| panic!("第 {number} 張應通過：{error:?}"));
    }
    let child = spawn_child(&conn, &freeze, &parent_workflow, 1);
    assert_eq!(
        thala_store::facts::load_claim_lane(&conn, &child)
            .unwrap()
            .as_deref(),
        Some(lane.lane_id.as_str()),
        "子 claim 應掛在父的 lane"
    );
    // 子 claim 不計：根 claim 數仍為 5。
    let listed = thala_store::facts::load_measurement_lanes(&conn).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].1, 5, "子 claim 不計入 lane 根 claim 數");

    // 第 6 張根 claim 仍通過（lane_usage 5 < cap 6）。
    submit_coverage(&conn, &freeze, &workflow, &lane.lane_id, 6)
        .unwrap_or_else(|error| panic!("第 6 張應通過：{error:?}"));
    // lane 內根 claim 數恰好等於 cap（6）。
    let listed = thala_store::facts::load_measurement_lanes(&conn).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].1, 6, "coverage lane 根 claim 數應為 cap 6");

    // 第 7 張：lane_usage(6) >= cap(6) → REFUSED。
    let seventh = submit_coverage(&conn, &freeze, &workflow, &lane.lane_id, 7);
    assert!(
        is_store_refused(seventh),
        "第 7 張 coverage claim 應被 lane_caps 拒收"
    );
}

#[test]
fn m5_lne8_lane_open_requires_signoff_reference() {
    // 控制組：合法簽註可開出 lane，且 lane 列帶該參照。
    let site = Site::new(true);
    let (installed, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&installed, rows, "先安裝凍結");
    let ok = run_lane(
        &site.runtime,
        &site.config,
        &[
            "lane",
            "open",
            "--kind",
            "coverage",
            "--reason",
            "cov",
            "--signoff",
            "so-1",
        ],
    );
    assert_eq!(ok.status.code(), Some(0), "{ok:?}");
    let stdout = String::from_utf8_lossy(&ok.stdout);
    assert!(stdout.starts_with("OK lane="), "stdout={stdout}");
    assert!(stdout.contains("signoff=so-1"), "stdout={stdout}");
    let lanes = lanes_at(&site.config);
    assert_eq!(lanes.len(), 1);
    assert_eq!(lanes[0].signoff, "so-1", "lane 列應帶簽註參照");

    // 空白签註 → store NOT NULL／REFUSED（退出 3）、不寫列。
    let empty = run_lane(
        &site.runtime,
        &site.config,
        &[
            "lane",
            "open",
            "--kind",
            "coverage",
            "--reason",
            "cov",
            "--signoff",
            "",
        ],
    );
    let stderr = String::from_utf8_lossy(&empty.stderr);
    assert_eq!(empty.status.code(), Some(3), "空白簽註應 REFUSED：{stderr}");
    assert!(
        stderr.contains("REFUSED"),
        "空白簽註應印出 REFUSED：{stderr}"
    );
    assert_eq!(lane_rows(&site.config), 1, "空白簽註不得新增列");
}

/// 子 claim 的 spec 模板（佔位符 `{parent_claim}`、`{child_name}`）。
const CHILD_TEMPLATE: &str = r#"{"id":"{parent_claim}+{child_name}","version":1,"goal":"research","scope":"scope","non_goals":[],"constraints":[],"acceptance_criteria":[{"id":"ac","statement":"statement","verification":{"review":{"independence":"none"}},"gherkin":[]}],"derived_from":null,"jev_fields":{"task_class":null,"sizing_inputs":null,"uncertainty":null,"candidate_context":null,"agent_model_context":[]}}"#;

/// 父 workflow：宣告一個子名稱 `research`（其餘與 `workflow` 相同）。
fn with_child_declaration(workflow: &Workflow) -> Workflow {
    let mut parent = workflow.clone();
    parent.children = vec![ChildClaimDeclaration {
        name: ChildName::from("research"),
        workflow: workflow.identity(),
        spec_template: CHILD_TEMPLATE.into(),
    }];
    parent
}

/// 父授權的子 claim allowance：可建 1 個 `research`，每個預留 10 單位。
fn child_allowance() -> ChildClaimAllowanceRecord {
    ChildClaimAllowanceRecord {
        allowed_children: BTreeSet::from([ChildName::from("research")]),
        budget_units_per_child: Units(10),
        total_budget_units: Units(10),
        max_children: 1,
    }
}

/// coverage 提交用的授權：綁凍結 digest；帶 allowance 時補足子 claim 派生所需的 git 操作集合。
fn coverage_authorization(
    base: &Authorization,
    freeze: &thala_domain::measurement::MeasurementFreezeRecord,
    allowance: Option<ChildClaimAllowanceRecord>,
) -> Authorization {
    let mut authorization = base.clone();
    authorization.measurement_freeze = Some(freeze.freeze_digest);
    if let Some(input) = &freeze.measurement_input {
        authorization.allowed_agent_models = input.required_routes.clone();
    }
    if allowance.is_some() {
        authorization.allowed_git_operations = [
            GitOperationKind::FormShipCandidate,
            GitOperationKind::Merge,
            GitOperationKind::CreateCandidateRef,
            GitOperationKind::Resync,
        ]
        .into_iter()
        .collect();
    }
    authorization.child_claim_allowance = allowance;
    authorization
}

/// 由根 claim（`cov-<number>`）的事實經 Core 純判定 `child_spawn_evaluation` 與 store spawn 交易建立子 claim；回傳子 claim id。
fn spawn_child(
    conn: &Connection,
    freeze: &thala_domain::measurement::MeasurementFreezeRecord,
    parent_workflow: &Workflow,
    number: u32,
) -> ClaimId {
    let mut facts = ClaimFactsBuilder::new(&format!("cov-{number}")).build();
    facts.claim = thala_store::facts::load_open_claims(conn)
        .unwrap()
        .into_iter()
        .find(|row| row.id == facts.claim.id)
        .expect("根 claim 已寫入");
    facts.workflow = parent_workflow.clone();
    facts.authorization =
        coverage_authorization(&facts.authorization, freeze, Some(child_allowance()));
    facts.budgets = vec![Budget::new(
        BudgetId::from(format!("budget-cov-{number}")),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(100),
    )
    .expect("budget")];
    facts.ledger = thala_store::facts::load_ledger(conn, &facts.claim.id).unwrap();
    let intent = child_spawn_evaluation(&facts, &ChildName::from("research"))
        .expect("父 claim 可派生子 claim");
    let child = intent.child.clone();
    thala_store::write::spawn_child_claim(conn, &intent, 2_000)
        .expect("spawn 交易")
        .expect("spawn 被接受");
    child
}

#[test]
fn m5_wp4_lane_open_scenario_and_close_rules() {
    let site = Site::new(true);
    let (installed, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&installed, rows, "先安裝凍結");
    let open = |kind: &str, extra: &[&str]| -> Output {
        let mut args = vec![
            "lane",
            "open",
            "--kind",
            kind,
            "--reason",
            "r",
            "--signoff",
            "so-1",
        ];
        args.extend_from_slice(extra);
        run_lane(&site.runtime, &site.config, &args)
    };
    // fault_injection 缺 scenario、coverage 帶 scenario、編號越界：用法錯（退出 2），不寫列。
    for output in [
        open("fault_injection", &[]),
        open("coverage", &["--scenario", "INJ-02"]),
        open("fault_injection", &["--scenario", "INJ-11"]),
    ] {
        assert_eq!(
            output.status.code(),
            Some(2),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_eq!(lane_rows(&site.config), 0, "用法錯不得寫列");

    // fault_injection＋INJ-02 → 開出，情境為 DaemonKill（§11.3 第 2 號）。
    let ok = open("fault_injection", &["--scenario", "INJ-02"]);
    assert_eq!(
        ok.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let lanes = lanes_at(&site.config);
    assert_eq!(lanes.len(), 1);
    assert_eq!(
        lanes[0].scenario,
        Some(thala_domain::trial::InjectionKind::DaemonKill)
    );
    assert!(lanes[0].closed_unix.is_none());

    // close 一次成功；同一 lane 再 close 為 REFUSED（退出 3）。
    let lane_id = lanes[0].lane_id.clone();
    let closed = run_lane(
        &site.runtime,
        &site.config,
        &["lane", "close", "--lane", lane_id.as_str()],
    );
    assert_eq!(closed.status.code(), Some(0), "{closed:?}");
    assert!(lanes_at(&site.config)[0].closed_unix.is_some());
    let again = run_lane(
        &site.runtime,
        &site.config,
        &["lane", "close", "--lane", lane_id.as_str()],
    );
    assert_eq!(again.status.code(), Some(3), "{again:?}");
}

/// 讀取測試 state db 內全部 lane（含根 claim 數）。
fn lanes_at(config: &DaemonConfig) -> Vec<thala_domain::measurement::MeasurementLaneRecord> {
    let connection = thala_store::connection::open_read_only(common::cli::state_db(config))
        .expect("開啟測試 state db");
    thala_store::facts::load_measurement_lanes(&connection)
        .expect("讀 lane 列")
        .into_iter()
        .map(|(lane, _)| lane)
        .collect()
}

// ---- WP4-5：issue skip／add-rc-defect 與提交順序（規格 §5.3；F-ISS1、F-ISS2、F-ISS4、F-ISS6）----

/// 站台 state db 的連線（與 CLI 共用同一檔）。呼叫端須在執行 CLI 子行程前釋放，避免維護鎖互卡。
fn site_connection(site: &Site) -> thala_store::connection::StoreConnectionReceipt {
    thala_store::connection::open_path(Path::new(&site.config.paths.state_db))
        .expect("開啟測試 state db")
}

/// 目前時間（Unix 秒）；提交時刻晚於 CLI 安裝凍結的時刻。
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("系統時間不早於 UNIX_EPOCH")
        .as_secs()
}

/// 站台內 active 凍結與其安裝時刻。
fn site_active_freeze(site: &Site) -> (MeasurementFreezeRecord, u64) {
    let conn = site_connection(site);
    thala_store::facts::load_active_measurement_freeze(&conn)
        .expect("讀取 active 凍結")
        .expect("應有 active 凍結")
}

/// 登記清單：`numbers` 各為一筆 base 上可重現的 RegisteredIssueRecord（repo＝凍結 target）。
fn registry_of(base: &str, numbers: &[u32]) -> Vec<RegisteredIssueRecord> {
    numbers
        .iter()
        .map(|number| registered_issue(*number, base))
        .collect()
}

/// 站台內 cohort 提交（無 lane、target＝凍結 trial 分支）：issue＝`number`，授權綁 active 凍結，
/// `registry` 由呼叫端給定（登記順序判定只看它與 cohort_issue_events）。
fn submit_cohort(
    site: &Site,
    number: u32,
    registry: &[RegisteredIssueRecord],
) -> Result<ClaimId, thala_store::connection::StoreError> {
    submit_cohort_at(site, number, registry, unix_now())
}

/// 同 [`submit_cohort`]，提交時刻由呼叫端指定（時鐘夾具用；不讀 `$HOME`）。
fn submit_cohort_at(
    site: &Site,
    number: u32,
    registry: &[RegisteredIssueRecord],
    now_unix: u64,
) -> Result<ClaimId, thala_store::connection::StoreError> {
    let (freeze, _) = site_active_freeze(site);
    let conn = site_connection(site);
    let workflow: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .expect("satisfy_until_done workflow");
    let facts = ClaimFactsBuilder::new(&format!("cohort-{number}")).build();
    let mut spec = facts.spec.clone();
    spec.id = SpecId::from(format!("spec-cohort-{number}"));
    let budget = Budget::new(
        BudgetId::from(format!("budget-cohort-{number}")),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(100),
    )
    .expect("budget");
    let mut authorization = facts.authorization.clone();
    authorization.measurement_freeze = Some(freeze.freeze_digest);
    if let Some(input) = &freeze.measurement_input {
        authorization.allowed_agent_models = input.required_routes.clone();
    }
    let record = SubmitRecord {
        claim: facts.claim.id.clone(),
        issue: Some(number.to_string()),
        repo: freeze.target_repo.clone(),
        target_branch: freeze.trial_branch.clone(),
        spec,
        authorization,
        budget,
        workflow: workflow.kind,
    };
    thala_store::write::submit_claim_m5(
        &conn,
        &record,
        &workflow,
        &SubmitPlacementRecord::default(),
        registry,
        now_unix,
    )
}

/// 以 `trial issue` 子命令執行（`args` 不含 `trial issue`）。
fn run_issue(site: &Site, args: &[&str]) -> Output {
    let mut full = vec!["trial", "issue"];
    full.extend_from_slice(args);
    common::cli::run(&site.runtime, &site.config, &full).expect("run thala trial issue")
}

/// 目前 state db 內 cohort_issue_events 列數。
fn issue_event_rows(site: &Site) -> i64 {
    let conn = site_connection(site);
    conn.query_row("SELECT COUNT(*) FROM cohort_issue_events", [], |row| {
        row.get(0)
    })
    .expect("計算 issue 事件列")
}

/// §5.3 第 2 點的登記清單：issue 1～12（與 [`FreezeBundle::valid`] 的登記一致）。
fn full_registry(site: &Site) -> Vec<RegisteredIssueRecord> {
    registry_of(&site.base, &(1..=12).collect::<Vec<u32>>())
}

#[test]
fn m5_iss1_submit_out_of_registry_refused() {
    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&output, rows, "安裝凍結");
    let registry = full_registry(&site);

    // 控制組：登記清單內、前面沒有未解決 issue 的第一張可接受。
    submit_cohort(&site, 1, &registry).expect("登記清單內的第一張應接受");
    // 不在登記清單、也沒有 rc_defect 事件 → REFUSED。
    assert!(
        is_store_refused(submit_cohort(&site, 99, &registry)),
        "登記清單外且無 rc_defect 事件的 issue 應 REFUSED"
    );
}

#[test]
fn m5_iss2_skip_without_record_refused_with_record_allowed() {
    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&output, rows, "安裝凍結");
    let registry = full_registry(&site);

    // 編號更小的登記 issue 1 既未提交也無 skip：2 的提交被拒（跳號）。
    assert!(
        is_store_refused(submit_cohort(&site, 2, &registry)),
        "跳號且無 skip 紀錄應 REFUSED"
    );

    // 以 CLI 寫入 issue 1 的 skip 紀錄後，2 接受；skip 以凍結 source_repo 正規化為登記鍵。
    let output = run_issue(
        &site,
        &[
            "skip",
            "--issue",
            "1",
            "--reason-kind",
            "duplicate",
            "--evidence",
            "#7",
            "--signoff",
            "so-1",
            "--reason",
            "與 #7 重複",
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "skip 應成功：{stderr}");
    submit_cohort(&site, 2, &registry).expect("issue 1 已 skip 後，2 應接受");

    let conn = site_connection(&site);
    let events = thala_store::facts::load_cohort_issue_events(&conn).expect("讀取 issue 事件");
    assert_eq!(events.len(), 1, "只應有 skip 1 一列");
    assert!(
        matches!(
            events[0].kind,
            thala_domain::measurement::CohortIssueEventKind::Skip
        ),
        "事件種類應為 skip"
    );
    assert_eq!(
        events[0].issue,
        CohortItemKey {
            repo: TARGET_REPO.into(),
            issue: "1".into(),
        },
        "skip 應以凍結 source_repo 正規化"
    );
}

#[test]
fn m5_iss4_rc_defect_issue_added_enters_cohort() {
    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&output, rows, "安裝凍結");
    let registry = full_registry(&site);

    // 控制組：未登記且未追加的 RC 缺陷 issue 被拒。
    assert!(
        is_store_refused(submit_cohort(&site, 42, &registry)),
        "未登記且無 rc_defect 事件應 REFUSED"
    );

    // reason 只有空白 → 用法錯（退出 2），不寫列。
    let output = run_issue(
        &site,
        &["add-rc-defect", "--issue", "43", "--reason", "   "],
    );
    assert_eq!(output.status.code(), Some(2), "空白 reason 應為用法錯");
    assert_eq!(issue_event_rows(&site), 0, "用法錯不得寫列");

    let output = run_issue(
        &site,
        &[
            "add-rc-defect",
            "--issue",
            "42",
            "--reason",
            "試跑中發現的 RC 缺陷",
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "add-rc-defect 應成功：{stderr}"
    );
    assert_eq!(issue_event_rows(&site), 1, "應寫入一列 rc_defect_added");

    // 追加後的 bug claim 照常進 cohort：無 lane，且出現在 cohort 併合結果中（未被排除）。
    let claim = submit_cohort(&site, 42, &registry).expect("追加後提交 bug claim 應接受");
    let conn = site_connection(&site);
    assert_eq!(
        thala_store::facts::load_claim_lane(&conn, &claim).expect("讀取 lane"),
        None,
        "RC 缺陷 claim 不得掛 lane"
    );
    let (freeze, installed) = site_active_freeze(&site);
    let price = PriceTableRecord {
        revision: "m5-price-1".into(),
        effective_date: "2026-10-01".into(),
        currency: "USD".into(),
        entries: Vec::new(),
    };
    let items =
        thala_store::facts::load_cohort_items(&conn, &freeze, installed, &price, unix_now())
            .expect("載入 cohort 併合");
    assert!(
        items.iter().any(|item| item.item
            == CohortItemKey {
                repo: TARGET_REPO.into(),
                issue: "42".into(),
            }),
        "RC 缺陷 claim 應進 cohort（不得被排除）"
    );
}

#[test]
fn m5_iss6_skip_requires_reason_kind_evidence_and_signoff() {
    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&output, rows, "安裝凍結");

    // 控制組（CLI）：三參數齊備且理由為三種之一 → 寫入一列 skip。
    let output = run_issue(
        &site,
        &[
            "skip",
            "--issue",
            "1",
            "--reason-kind",
            "upstream_closed",
            "--evidence",
            "#7",
            "--signoff",
            "so-1",
            "--reason",
            "上游已關閉",
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "合法 skip 應成功：{stderr}");
    assert_eq!(issue_event_rows(&site), 1, "合法 skip 應寫入一列");

    // 缺任一必填參數、理由不在三種、或證據／簽註只有空白 → 用法錯（退出 2），不寫列。
    let refused: &[&[&str]] = &[
        &[
            "skip",
            "--issue",
            "2",
            "--evidence",
            "#7",
            "--signoff",
            "so-1",
            "--reason",
            "r",
        ],
        &[
            "skip",
            "--issue",
            "2",
            "--reason-kind",
            "duplicate",
            "--signoff",
            "so-1",
            "--reason",
            "r",
        ],
        &[
            "skip",
            "--issue",
            "2",
            "--reason-kind",
            "duplicate",
            "--evidence",
            "#7",
            "--reason",
            "r",
        ],
        &[
            "skip",
            "--issue",
            "2",
            "--reason-kind",
            "duplicate",
            "--evidence",
            "#7",
            "--signoff",
            "so-1",
        ],
        &[
            "skip",
            "--issue",
            "2",
            "--reason-kind",
            "picked",
            "--evidence",
            "#7",
            "--signoff",
            "so-1",
            "--reason",
            "r",
        ],
        &[
            "skip",
            "--issue",
            "2",
            "--reason-kind",
            "duplicate",
            "--evidence",
            "  ",
            "--signoff",
            "so-1",
            "--reason",
            "r",
        ],
        &[
            "skip",
            "--issue",
            "2",
            "--reason-kind",
            "duplicate",
            "--evidence",
            "#7",
            "--signoff",
            "  ",
            "--reason",
            "r",
        ],
    ];
    for args in refused {
        let output = run_issue(&site, args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?} 應為用法錯：{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_eq!(issue_event_rows(&site), 1, "用法錯不得新增列");

    // 資料層（0006 CHECK）：skip 缺 skip_reason／evidence／signoff 任一、或理由不在三種 → 拒寫；合法列可寫。
    let (freeze, _) = site_active_freeze(&site);
    let conn = site_connection(&site);
    let insert = |number: u32,
                  skip_reason: Option<&str>,
                  evidence: Option<&str>,
                  signoff: Option<&str>|
     -> rusqlite::Result<usize> {
        conn.execute(
            "INSERT INTO cohort_issue_events(event_id, freeze_digest, repo, issue, kind, reason, skip_reason,
               evidence, signoff, recorded_unix, recorded_seq)
             VALUES (?1, ?2, ?3, ?4, 'skip', 'r', ?5, ?6, ?7, 1, ?8)",
            rusqlite::params![
                format!("iss6-{number}"),
                freeze.freeze_digest.to_string(),
                TARGET_REPO,
                number.to_string(),
                skip_reason,
                evidence,
                signoff,
                i64::from(number),
            ],
        )
    };
    insert(601, Some("duplicate"), Some("#7"), Some("so-1")).expect("資料層合法 skip 應可寫入");
    assert!(
        insert(602, None, Some("#7"), Some("so-1")).is_err(),
        "缺 skip_reason 應被 CHECK 拒"
    );
    assert!(
        insert(603, Some("duplicate"), None, Some("so-1")).is_err(),
        "缺 evidence 應被 CHECK 拒"
    );
    assert!(
        insert(604, Some("duplicate"), Some("#7"), None).is_err(),
        "缺 signoff 應被 CHECK 拒"
    );
    assert!(
        insert(605, Some("picked"), Some("#7"), Some("so-1")).is_err(),
        "理由不在三種應被拒"
    );
    assert!(
        insert(606, Some("duplicate"), Some("  "), Some("so-1")).is_err(),
        "證據只有空白應被拒"
    );
    assert!(
        insert(607, Some("duplicate"), Some("#7"), Some("  ")).is_err(),
        "簽註只有空白應被拒"
    );
}

// WP4-6：真 CLI 的 stdin／stdout／退出碼；全項成功的半邊待 WP4-7～9。
fn run_preflight(site: &Site, input: &str, json_format: bool) -> Output {
    let config_path = common::cli::write_config(&site.runtime, &site.config).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
    command
        .arg("--config")
        .arg(config_path)
        .args(["trial", "preflight"])
        .env_clear()
        .envs(&site.config.inherited_env)
        .env("HOME", &site.config.paths.credential_source_home)
        .env("USERPROFILE", &site.config.paths.credential_source_home)
        .current_dir(site.runtime.root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if json_format {
        command.args(["--format", "json"]);
    }
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// 第 17 項的 store facts：在測試 store 補一筆放行代理事件支撐的 answer（已有則不重補）。
fn ensure_judgment_answer(site: &Site) {
    let conn = Connection::open(&site.config.paths.state_db).unwrap();
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    let seeded: i64 = conn
        .query_row("SELECT count(*) FROM judgment_provider_calls", [], |row| {
            row.get(0)
        })
        .unwrap();
    if seeded == 0 {
        seed_judgment_db(&conn, JudgmentDb::Answer);
    }
}

fn preflight_host(site: &Site) -> Value {
    ensure_judgment_answer(site);
    preflight_host_facts(site)
}

fn preflight_host_facts(site: &Site) -> Value {
    let observed = unix_ms().saturating_sub(1_000);
    json!({
        "source_tree": site.tree,
        "build_id": site.rc_build,
        "disk_available_bytes": 120_u64 * 1024 * 1024 * 1024,
        "disk_guard_scheduled": true,
        "loadavg": "0.25 0.50 0.75 1/100 123",
        "other_long_running_containers": 2,
        "flaky_prerequisite_merged": true,
        "open_cohort_issues": (1..=12).map(|n| json!({"repo": "hamanpaul/paulsha-thala", "issue": n.to_string()})).collect::<Vec<_>>(),
        "issue_registry": registry_of(&site.base, &(1..=12).collect::<Vec<_>>()),
        "control_issues": [],
        "clock_skew_secs": -2.0,
        "judgment": true,
        "judgment_endpoint_strict": true,
        "judgment_uid_present": true,
        "judgment_proxy_uid_present": true,
        "judgment_proxy_running": true,
        "judgment_upstream_addrs": ["203.0.113.5:443"],
        "jobs_per_item_p90": 125,
        "tokens_per_job_p90": 80,
        "egress_capture_conntrack_observed_unix_ms": observed,
        "egress_capture_sni_summary_observed_unix_ms": observed,
        "trial_branch_tip": site.base,
        "inject_branch_tip": site.base,
        "github_trial_tip": site.base,
        "branch_protection_signoffs": [branch_protection_signoff(), credential_scope_signoff()],
        "follow_up_probe_status": 200,
        "profile_key_shape_ok": {"vertex": true}
    })
}

/// `BranchProtection` 簽註列（signoffs.json 的一筆；subject_ref＝受保護的 trial 分支名）。
fn branch_protection_signoff() -> Value {
    serde_json::to_value(OwnerSignoffRecord {
        signoff_id: "so-bp".into(),
        subject: SignoffSubjectKind::BranchProtection,
        subject_ref: "m5-trial".into(),
        note: NonEmptyString::new("owner 已為 m5-trial 設分支保護（禁 force push、禁刪除）")
            .expect("非空說明"),
        signed_date: "2026-10-20".into(),
    })
    .expect("簽註 JSON")
}

/// `CredentialScope` 簽註列（signoffs.json 的一筆；subject_ref＝受審核的 harness 名稱清單）。
fn credential_scope_signoff() -> Value {
    serde_json::to_value(OwnerSignoffRecord {
        signoff_id: "so-cs".into(),
        subject: SignoffSubjectKind::CredentialScope,
        subject_ref: "vertex".into(),
        note: NonEmptyString::new("owner 已簽署 copilot 與 Vertex 憑證範圍離線形狀檢查")
            .expect("非空說明"),
        signed_date: "2026-10-20".into(),
    })
    .expect("簽註 JSON")
}

/// 直接寫入 active 凍結（略過 CLI 的路由與分支檢查）；只用於 preflight 的反例夾具。
fn install_freeze_direct(site: &Site, freeze: &MeasurementFreezeRecord) {
    let connection = thala_store::connection::open_path(Path::new(&site.config.paths.state_db))
        .expect("open test store to install freeze directly");
    thala_store::write::install_measurement_freeze(&connection, freeze, unix_now())
        .expect("直接寫入測試凍結");
}

/// 執行 preflight（JSON 格式）並回傳解析後的 ReadinessView；退出碼由各測試自行斷言。
fn preflight_view(site: &Site, host: &Value) -> Value {
    let output = run_preflight(site, &host.to_string(), true);
    assert!(
        matches!(output.status.code(), Some(0) | Some(3)),
        "preflight 應輸出 ReadinessView（退出 0 或 3）：{:?} {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("ReadinessView JSON")
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after Unix epoch")
        .as_millis()
        .try_into()
        .expect("Unix milliseconds fit u64")
}

fn record_egress_sample(site: &Site, observed_unix_ms: u64) {
    let connection = thala_store::connection::open_path(Path::new(&site.config.paths.state_db))
        .expect("open test store to add egress sample");
    thala_store::write::record_egress_samples(
        &connection,
        &[EgressSampleRecord {
            local_addr: None,
            job: None,
            proto: "tcp".into(),
            socket_state: "ESTABLISHED".into(),
            observed_unix_ms,
            remote_addr: "192.0.2.1:443".into(),
            uid: None,
        }],
    )
    .expect("record egress sample in isolated test store");
}

fn preflight_check(view: &Value, kind: &str) -> (String, String) {
    let row = view["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row[0] == kind)
        .unwrap();
    (
        row[1].as_str().unwrap().into(),
        row[2].as_str().unwrap().into(),
    )
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "Linux host collector 使用 bash 與 POSIX 執行檔；Windows bash 可能指向 WSL"
)]
fn m5_pre1_host_collector_uses_frozen_repo_and_branch_names() {
    collector_frozen_names_case("/git/repo");
}

/// 反例：fake docker 只認 `/git`（錯路徑）時，採集器用 `/git/repo`，分支 tip 必須採集失敗（檔案為空）。
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "Linux host collector 使用 bash 與 POSIX 執行檔；Windows bash 可能指向 WSL"
)]
fn m5_pre1_host_collector_wrong_repo_path_fails_branch_tip_capture() {
    let root = collector_frozen_names_run("/git");
    let work = root.path().join("work");
    assert_eq!(
        fs::read_to_string(work.join("in/trial_branch_tip")).unwrap(),
        ""
    );
    assert_eq!(
        fs::read_to_string(work.join("in/inject_branch_tip")).unwrap(),
        ""
    );
}

fn collector_frozen_names_case(fake_repo: &str) {
    collector_frozen_names_run(fake_repo);
}

fn collector_frozen_names_run(fake_repo: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let docs = project.join("docs/m5-exit");
    fs::create_dir_all(&docs).unwrap();

    let source_repo = "fixture-org/frozen-repo";
    let trial_branch = "trial-renamed";
    let inject_branch = "inject-renamed";
    let base_commit = "1111111111111111111111111111111111111111";
    fs::write(
        docs.join("freeze.json"),
        json!({
            "source_repo": source_repo,
            "trial_branch": trial_branch,
            "inject_branch": inject_branch,
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        docs.join("issues.json"),
        json!([{"issue": {"issue": "42"}}]).to_string(),
    )
    .unwrap();

    let work = root.path().join("work");
    let call_log = root.path().join("calls.jsonl");
    let script_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl.d/m5.sh");
    let script = r#"
set -euo pipefail
source "$1"
work="$2"
docker() {
  printf 'docker|%s\n' "$*" >> "$THALA_TEST_CALL_LOG"
  case "$*" in
    'exec --user thala-core fixture-container date +%s') printf '2000000000\n' ;;
    *"git -C $THALA_TEST_FAKE_REPO rev-parse $THALA_TEST_TRIAL_BRANCH") printf '%s\n' "$THALA_TEST_BASE_COMMIT" ;;
    *"git -C $THALA_TEST_FAKE_REPO rev-parse $THALA_TEST_INJECT_BRANCH") printf '%s\n' "$THALA_TEST_BASE_COMMIT" ;;
    *) return 1 ;;
  esac
}
gh() {
  printf 'gh|%s\n' "$*" >> "$THALA_TEST_CALL_LOG"
  case "$*" in
    "issue list --repo $THALA_TEST_SOURCE_REPO --label m5-cohort --state open --limit 100 --json number") printf '[{"number":42}]\n' ;;
    "issue list --repo $THALA_TEST_SOURCE_REPO --label m5-control --state all --limit 100 --json number") printf '[{"number":43},{"number":"44"},{"number":0}]\n' ;;
    "api -i repos/$THALA_TEST_SOURCE_REPO/issues/42") printf 'HTTP/2 200 OK\n' ;;
    "api repos/$THALA_TEST_SOURCE_REPO/commits/$THALA_TEST_TRIAL_BRANCH --jq .sha") printf '%s\n' "$THALA_TEST_BASE_COMMIT" ;;
    *) return 1 ;;
  esac
}
crontab() { return 1; }
thala_ctl_probe_image() { return 1; }
thala_ctl_m5_min_disk() { printf '214748364800\n'; }
thala_ctl_m5_container_count() { printf '0\n'; }
thala_ctl_m5_capture_label() { printf '%s\n' "$THALA_TEST_BASE_COMMIT"; }
thala_ctl_egress_capture() { printf '{}\n'; }
thala_ctl_m5_check_flaky() { printf true; }
thala_ctl_m5_check_judgment() { printf false; }
thala_ctl_m5_check_vertex() { printf true; }
thala_ctl_m5_collect "$work"
thala_ctl_m5_write_facts "$work" > "$work/facts.json"
"#;
    let output = Command::new("bash")
        .args(["-c", script, "m5-pre1"])
        .arg(script_path)
        .arg(&work)
        .current_dir(&project)
        .env_clear()
        .env("HOME", root.path())
        .env("PATH", "/usr/bin:/bin")
        .env("THALA_HOST_ROOT", root.path())
        .env("THALA_CONTAINER", "fixture-container")
        .env("THALA_IMAGE", "")
        .env("THALA_TEST_CALL_LOG", &call_log)
        .env("THALA_TEST_FAKE_REPO", fake_repo)
        .env("THALA_TEST_SOURCE_REPO", source_repo)
        .env("THALA_TEST_TRIAL_BRANCH", trial_branch)
        .env("THALA_TEST_INJECT_BRANCH", inject_branch)
        .env("THALA_TEST_BASE_COMMIT", base_commit)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "collector stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    if fake_repo != "/git/repo" {
        return root;
    }

    let facts: Value = serde_json::from_slice(&fs::read(work.join("facts.json")).unwrap()).unwrap();
    assert_eq!(
        facts["open_cohort_issues"],
        json!([{"repo": source_repo, "issue": "42"}])
    );
    // §1.7 第 10 項：m5-control（含已關閉）只收合法 issue 號，以凍結 source_repo 正規化。
    assert_eq!(
        facts["control_issues"],
        json!([
            {"repo": source_repo, "issue": "43"},
            {"repo": source_repo, "issue": "44"}
        ])
    );
    assert_eq!(
        facts["profile_key_shape_ok"],
        json!({}),
        "沒有 typed 凍結輸入時不得要求 Vertex：{facts}"
    );
    assert!(facts.get("vertex_api_key").is_none(), "{facts}");
    let calls = fs::read_to_string(&call_log).unwrap();
    assert!(calls.contains(&format!(
        "gh|issue list --repo {source_repo} --label m5-cohort --state open --limit 100 --json number"
    )));
    assert!(calls.contains(&format!(
        "gh|issue list --repo {source_repo} --label m5-control --state all --limit 100 --json number"
    )));
    assert!(calls.contains(&format!(
        "gh|api repos/{source_repo}/commits/{trial_branch} --jq .sha"
    )));
    for branch in [trial_branch, inject_branch] {
        assert!(
            calls.contains(&format!(
                "docker|exec --user thala-core fixture-container git -C /git/repo rev-parse {branch}"
            )),
            "collector must inspect frozen branch {branch}"
        );
    }
    assert_eq!(
        fs::read_to_string(work.join("in/trial_branch_tip")).unwrap(),
        base_commit
    );
    assert_eq!(
        fs::read_to_string(work.join("in/inject_branch_tip")).unwrap(),
        base_commit
    );
    assert_eq!(
        fs::read_to_string(work.join("in/github_trial_tip")).unwrap(),
        base_commit
    );
    root
}

#[test]
fn m5_pre1_readiness_all_pass_ready_true() {
    use thala_domain::trial::{evaluate_readiness, ReadinessOutcomeKind, ReadinessView};
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    let (installed, rows) = attempt(&site, &bundle);
    assert_installed(&installed, rows, "preflight fixture freeze");
    record_egress_sample(&site, unix_ms());
    let host = preflight_host(&site);
    let output = run_preflight(&site, &host.to_string(), true);
    assert_eq!(output.status.code(), Some(0), "{:?}", output);
    let view: Value = serde_json::from_slice(&output.stdout).expect("ReadinessView JSON");
    assert_eq!(view["ready"], true);
    assert_eq!(view["checks"].as_array().unwrap().len(), 18);
    for kind in [
        "schema_version",
        "disk",
        "flaky_prerequisite",
        "issue_supply",
        "clock_skew",
        "judgment_provider",
        "quota_snapshot",
        "egress_sampler",
        "host_egress_capture",
        "rc_build_id",
        "trial_branch",
        "tier_coverage",
        "follow_up_policy",
        "credentials",
        "copilot_state",
        "harness_discovery",
        "credential_scope",
    ] {
        assert_eq!(preflight_check(&view, kind).0, "pass", "{kind}: {view}");
    }
    assert_eq!(preflight_check(&view, "load").0, "note");
    let checks = serde_json::from_value::<ReadinessView>(view)
        .unwrap()
        .checks;
    for (kind, _, detail) in &checks {
        assert_ne!(detail, "尚未實作", "{:?} 不得為尚未實作", kind);
    }
    assert!(evaluate_readiness(checks.clone()).ready);
    for index in 0..18 {
        let mut failed = checks.clone();
        failed[index].1 = ReadinessOutcomeKind::Fail;
        assert!(!evaluate_readiness(failed).ready, "第 {index} 項 Fail");
        let mut missing = checks.clone();
        missing.remove(index);
        assert!(!evaluate_readiness(missing).ready, "缺第 {index} 項");
    }
    let text = run_preflight(&site, &host.to_string(), false);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.starts_with("OK\n"), "{text}");
    assert!(text.contains("PASS disk "), "{text}");
    assert!(text.contains("NOTE load "), "{text}");
}

#[test]
fn m5_pre2_copilot_owner_disabled_fails_unless_waived_route() {
    use thala_domain::agent::UnavailableReasonKind;
    // 建立 site，copilot discovery 帶 owner_disabled
    let site = Site::new(false);
    let conn = site_connection(&site);
    let mut disabled_copilot = copilot_discovery();
    disabled_copilot.unavailable_reason = Some(UnavailableReasonKind::OwnerDisabled);
    thala_store::write::persist_discovery_batch(
        &conn,
        &SnapshotBody::AgentCapability {
            available: Vec::new(),
            discovered: vec![disabled_copilot],
        },
        None,
        1,
    )
    .expect("persist disabled copilot discovery");
    drop(conn);

    let bundle = FreezeBundle::valid(&site);
    // 1. Full 路由下：即使安裝了凍結，preflight 也必須 FAIL copilot=owner_disabled
    install_freeze_direct(&site, &bundle.freeze);
    record_egress_sample(&site, unix_ms());
    let host = preflight_host(&site);
    let output = run_preflight(&site, &host.to_string(), true);
    assert_eq!(output.status.code(), Some(3), "{:?}", output);
    let view: Value = serde_json::from_slice(&output.stdout).expect("ReadinessView JSON");
    assert_eq!(view["ready"], false);
    let (outcome, detail) = preflight_check(&view, "copilot_state");
    assert_eq!(outcome, "fail");
    assert!(detail.contains("owner_disabled"), "{detail}");

    // 2. NoCopilot 路由 ＋ 豁免簽註 → Note（停用仍 Pass，ready 為 true）
    let mut site = Site::new(false);
    let conn = site_connection(&site);
    let mut disabled_copilot = copilot_discovery();
    disabled_copilot.unavailable_reason = Some(UnavailableReasonKind::OwnerDisabled);
    thala_store::write::persist_discovery_batch(
        &conn,
        &SnapshotBody::AgentCapability {
            available: Vec::new(),
            discovered: vec![disabled_copilot],
        },
        None,
        1,
    )
    .expect("persist disabled copilot discovery");
    drop(conn);

    let mut bundle = FreezeBundle::valid(&site);
    fixture_route(&mut site, &mut bundle.freeze, RouteVersionKind::NoCopilot);
    for row in &mut bundle.freeze.envelope.per_harness {
        if row.harness == HarnessKind::Copilot {
            row.share_basis_points = Some(0);
        }
    }
    bundle.reseal();
    install_freeze_direct(&site, &bundle.freeze);
    record_egress_sample(&site, unix_ms());

    let mut host = preflight_host(&site);
    let mut signoffs = host["branch_protection_signoffs"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    signoffs.push(copilot_route_waiver());
    host["branch_protection_signoffs"] = json!(signoffs);

    let output = run_preflight(&site, &host.to_string(), true);
    assert_eq!(output.status.code(), Some(0), "{:?}", output);
    let view: Value = serde_json::from_slice(&output.stdout).expect("ReadinessView JSON");
    assert_eq!(view["ready"], true);
    let (outcome, detail) = preflight_check(&view, "copilot_state");
    assert_eq!(outcome, "note");
    assert!(detail.contains("owner_disabled"), "{detail}");
}

#[test]
fn m5_pre6_tier_coverage_every_builder_has_eligible_reviewer() {
    // m5-owner-63：haiku／mai-code 的 reviewer 是 argon 或 sonnet；argon 的 reviewer 是 sonnet。
    // 完整 roster 必須通過，也守住 sonnet 只當 reviewer（若誤列 builder，沒有更高 tier 可審）。
    let site = Site::new(true);
    let (installed, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&installed, rows, "Full 正式 roster");
    let view = preflight_view(&site, &preflight_host(&site));
    assert_eq!(
        preflight_check(&view, "tier_coverage").0,
        "pass",
        "Full 正式 roster 應無缺口：{view}"
    );

    // copilot 不可用時，sonnet 仍能審 argon；不得沿用舊表把 copilot 當唯一 Tier3 reviewer。
    let site = Site::new(false);
    let freeze = FreezeBundle::valid(&site).freeze;
    install_freeze_direct(&site, &freeze);
    let view = preflight_view(&site, &preflight_host(&site));
    assert_eq!(
        preflight_check(&view, "tier_coverage").0,
        "fail",
        "F10 必須逐一驗名單模型，缺 Copilot discovery 應 Fail：{view}"
    );

    // NoCopilot 仍可由 sonnet 審 argon；需 owner 豁免簽註才能安裝。
    let mut site = Site::new(false);
    let mut bundle = FreezeBundle::valid(&site);
    fixture_route(&mut site, &mut bundle.freeze, RouteVersionKind::NoCopilot);
    bundle.reseal();
    bundle.signoffs = Some(json!([
        copilot_route_waiver(),
        routes_signoff(&bundle.freeze)
    ]));
    let (installed, rows) = attempt(&site, &bundle);
    assert_installed(&installed, rows, "NoCopilot 含豁免簽註");
    let view = preflight_view(&site, &preflight_host(&site));
    assert_eq!(
        preflight_check(&view, "tier_coverage").0,
        "pass",
        "NoCopilot 無缺口應 Pass：{view}"
    );
}

#[test]
fn m5_pre6_missing_sonnet_reports_argon_builder_gap() {
    for route in [RouteVersionKind::Full, RouteVersionKind::NoCopilot] {
        let mut site = Site::new(true);
        let conn = site_connection(&site);
        thala_store::write::persist_discovery_batch(
            &conn,
            &SnapshotBody::AgentCapability {
                available: Vec::new(),
                discovered: vec![discovery(HarnessKind::Claude, &["claude-haiku-5-5"])],
            },
            None,
            2,
        )
        .expect("persist roster without sonnet");
        drop(conn);
        let mut bundle = FreezeBundle::valid(&site);
        fixture_route(&mut site, &mut bundle.freeze, route);
        bundle.reseal();
        install_freeze_direct(&site, &bundle.freeze);

        let view = preflight_view(&site, &preflight_host(&site));
        let (outcome, detail) = preflight_check(&view, "tier_coverage");
        assert_eq!(outcome, "fail", "{route:?} 缺 sonnet 應 FAIL：{view}");
        assert_eq!(detail, "discovery 缺少凍結模型");
    }
}

#[test]
fn m5_pre6_copilot_builder_requires_frozen_tier_except_waived_route() {
    for route in [RouteVersionKind::Full, RouteVersionKind::NoCopilot] {
        let mut site = Site::new(true);
        let mut bundle = FreezeBundle::valid(&site);
        fixture_route(&mut site, &mut bundle.freeze, route);
        if route == RouteVersionKind::Full {
            bundle
                .freeze
                .measurement_input
                .as_mut()
                .unwrap()
                .tier_set
                .entries
                .retain(|e| e.agent_model.harness != "copilot");
        }
        bundle.reseal();
        let mut host = preflight_host(&site);
        host["freeze_draft"] = serde_json::to_value(&bundle.freeze).unwrap();
        let view = preflight_view(&site, &host);
        assert_eq!(
            preflight_check(&view, "tier_coverage").0,
            if route == RouteVersionKind::Full {
                "fail"
            } else {
                "pass"
            },
            "{view}"
        );
    }
}

#[test]
fn m5_pre6_trial_branch_requires_tips_and_branch_protection_signoff() {
    let site = Site::new(true);
    let (installed, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&installed, rows, "trial 分支合格");
    let host = preflight_host(&site);
    let view = preflight_view(&site, &host);
    assert_eq!(preflight_check(&view, "trial_branch").0, "pass", "{view}");

    // D-9：簽註相關反例（無簽註、主題不符）移至 target＝main 的測試；專用 m5-trial 免簽註。
    let cases: [(&str, Value); 3] = [
        ("inject 分支 tip 不同", json!(OTHER_COMMIT)),
        ("GitHub m5-trial tip 不同", json!(OTHER_COMMIT)),
        ("trial tip 缺失", Value::Null),
    ];
    for (case, value) in cases {
        let mut invalid = host.clone();
        match case {
            "inject 分支 tip 不同" => invalid["inject_branch_tip"] = value,
            "GitHub m5-trial tip 不同" => invalid["github_trial_tip"] = value,
            "trial tip 缺失" => invalid["trial_branch_tip"] = value,
            _ => unreachable!(),
        }
        let view = preflight_view(&site, &invalid);
        assert_eq!(preflight_check(&view, "trial_branch").0, "fail", "{case}");
    }
}

#[test]
fn m5_pre6_trial_branch_newly_cut_needs_no_branch_protection_signoff() {
    // D-9：target＝專用 m5-trial 且三個 tip 皆＝base_commit → 免 BranchProtection 簽註（不靠額外 host 欄位）。
    let site = Site::new(true);
    let (installed, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&installed, rows, "trial 分支合格");
    let mut host = preflight_host(&site);
    host["branch_protection_signoffs"] = json!([]);
    let view = preflight_view(&site, &host);
    assert_eq!(preflight_check(&view, "trial_branch").0, "pass", "{view}");

    // 反例：m5-trial 但 tip≠base_commit → 仍 FAIL（第 13 項）。
    host["github_trial_tip"] = json!(OTHER_COMMIT);
    let view = preflight_view(&site, &host);
    assert_eq!(preflight_check(&view, "trial_branch").0, "fail", "{view}");
}

#[test]
fn m5_pre6_trial_branch_existing_target_still_needs_branch_protection_signoff() {
    // target＝main（既有分支）、無簽註 → FAIL。
    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze.trial_branch = "main".into();
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let mut host = preflight_host(&site);
    host["branch_protection_signoffs"] = json!([]);
    let view = preflight_view(&site, &host);
    let (status, detail) = preflight_check(&view, "trial_branch");
    assert_eq!(status, "fail", "{view}");
    assert!(detail.contains("既有分支"), "{detail}");

    // 主題不符的簽註仍 FAIL。
    host["branch_protection_signoffs"] = json!([{ "signoff_id": "so-x", "subject": "lane_open",
        "subject_ref": "main", "note": "錯誤主題", "signed_date": "2026-10-20" }]);
    let view = preflight_view(&site, &host);
    assert_eq!(preflight_check(&view, "trial_branch").0, "fail", "{view}");
}

#[test]
fn m5_pre6_trial_branch_existing_target_with_matching_signoff_passes() {
    // 修 astra#2 #2：target＝main（既有分支）、BranchProtection/main 簽註 → pass；
    // BranchProtection/m5-trial 簽註對 main 不適用 → fail。
    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze.trial_branch = "main".into();
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let mut host = preflight_host(&site);
    let mut main_signoff = branch_protection_signoff();
    main_signoff["subject_ref"] = json!("main");
    host["branch_protection_signoffs"] = json!([main_signoff]);
    let view = preflight_view(&site, &host);
    assert_eq!(preflight_check(&view, "trial_branch").0, "pass", "{view}");

    host["branch_protection_signoffs"] = json!([branch_protection_signoff()]);
    let view = preflight_view(&site, &host);
    assert_eq!(preflight_check(&view, "trial_branch").0, "fail", "{view}");

    // 專用 m5-trial：簽註有無（含 BranchProtection/main）皆不影響結果。
    let site = Site::new(true);
    let (installed, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&installed, rows, "trial 分支合格");
    let mut host = preflight_host(&site);
    let mut other = branch_protection_signoff();
    other["subject_ref"] = json!("main");
    for signoffs in [json!([]), json!([other])] {
        host["branch_protection_signoffs"] = signoffs;
        let view = preflight_view(&site, &host);
        assert_eq!(preflight_check(&view, "trial_branch").0, "pass", "{view}");
    }
}

#[test]
fn m5_pre7_preflight_follow_up_policy_needs_whitelist_and_issues_read() {
    let site = Site::new(true);
    let (installed, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&installed, rows, "follow-up 合格凍結");
    let host = preflight_host(&site);
    let view = preflight_view(&site, &host);
    assert_eq!(
        preflight_check(&view, "follow_up_policy").0,
        "pass",
        "{view}"
    );

    // token 缺 issues:read（403／404）或探測結果缺漏 → Fail。
    for status in [json!(403), json!(404), Value::Null] {
        let mut invalid = host.clone();
        invalid["follow_up_probe_status"] = status.clone();
        let view = preflight_view(&site, &invalid);
        assert_eq!(
            preflight_check(&view, "follow_up_policy").0,
            "fail",
            "probe={status}"
        );
    }

    // 反例：白名單留空（CLI 已拒絕，這裡直接寫入）→ 即使 token 可讀仍必須 Fail。
    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze.follow_up_issue_authors.clear();
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let view = preflight_view(&site, &preflight_host(&site));
    let (outcome, detail) = preflight_check(&view, "follow_up_policy");
    assert_eq!(outcome, "fail", "白名單留空不得 Pass：{view}");
    assert!(detail.contains("不可為空"), "{detail}");
}

#[test]
fn m5_pre7_preflight_reads_freeze_draft_before_install() {
    // J13 在 J14 之前：尚未安裝 active 凍結，凍結草稿完整即通過第 18 項，其後 J14 可安裝。
    // 草稿由 host 端放進 HostFacts（freeze_draft）；容器內不讀 docs/m5-exit。
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    let view = preflight_view(&site, &preflight_host(&site));
    let (outcome, detail) = preflight_check(&view, "follow_up_policy");
    assert_eq!(outcome, "fail", "無草稿且無 active 凍結必須 Fail：{detail}");

    // 反例：草稿只在容器可見的檔案系統上、host 未傳 → 仍 Fail（不讀檔案系統）。
    bundle.write(&site.runtime.root.path().join("docs/m5-exit"));
    let view = preflight_view(&site, &preflight_host(&site));
    assert_eq!(
        preflight_check(&view, "follow_up_policy").0,
        "fail",
        "未經 host 傳入的磁碟草稿不得被讀取：{view}"
    );

    let mut host = preflight_host(&site);
    host["freeze_draft"] = serde_json::to_value(&bundle.freeze).expect("草稿 JSON");
    let view = preflight_view(&site, &host);
    assert_eq!(
        preflight_check(&view, "follow_up_policy").0,
        "pass",
        "{view}"
    );
    assert_eq!(freeze_rows(&site.config), 0);
    let (installed, rows) = attempt(&site, &bundle);
    assert_installed(&installed, rows, "草稿通過 J13 後安裝");

    // 反例：草稿白名單留空 → Fail；草稿無法解析（非物件）→ Fail。
    let site = Site::new(true);
    let mut bad = FreezeBundle::valid(&site);
    bad.freeze.follow_up_issue_authors.clear();
    bad.reseal();
    let mut host = preflight_host(&site);
    host["freeze_draft"] = serde_json::to_value(&bad.freeze).expect("草稿 JSON");
    let view = preflight_view(&site, &host);
    let (outcome, detail) = preflight_check(&view, "follow_up_policy");
    assert_eq!(outcome, "fail", "{view}");
    assert!(detail.contains("不可為空"), "{detail}");
    host["freeze_draft"] = json!("{");
    let view = preflight_view(&site, &host);
    assert_eq!(
        preflight_check(&view, "follow_up_policy").0,
        "fail",
        "{view}"
    );
}

/// §1.7 第 4、5、6、13、15、16 項：無 active 凍結時改以凍結草稿判定（審查 #2b）。
const DRAFT_ROUTE_CHECKS: [&str; 6] = [
    "copilot_state",
    "harness_discovery",
    "quota_snapshot",
    "trial_branch",
    "tier_coverage",
    "credential_scope",
];

#[test]
fn m5_cdx5_preflight_full_with_codex_requires_matching_registration() {
    let mut site = Site::new(true);
    site.config.deployment = thala_daemon::config::DeploymentKind::Container;
    let table = site
        .config
        .harness_tables
        .iter_mut()
        .find(|t| t.harness == HarnessKind::Codex)
        .unwrap();
    table.dispatch_enabled = true;
    let mut freeze = FreezeBundle::valid(&site).freeze;
    let mut input = thala_testkit::m5_input::legacy_trial();
    let codex = thala_testkit::m5_input::model("codex", "gpt-6-luna");
    input.builders.push(codex.clone());
    input.required_routes.push(codex.clone());
    input.tier_set.revision = "fixture-codex".into();
    input.tier_set.entries.push(ModelCapabilityRecord {
        agent_model: codex,
        tier: CapabilityTierKind::Tier2,
        evidence_source: CapabilityEvidenceKind::OwnerAssignment,
        evidence_revision: "fixture-codex".into(),
    });
    site.config.capability_tiers = Some(input.tier_set.clone());
    thala_store::write::record_capability_tier_set(&site_connection(&site), &input.tier_set, 2)
        .unwrap();
    freeze.envelope.per_harness.push(HarnessEnvelopeRecord {
        harness: HarnessKind::Codex,
        model: Some("gpt-6-luna".into()),
        profile: None,
        limit: EnvelopeLimitKind::Requests(100_000),
        share_basis_points: None,
    });
    thala_testkit::m5_input::attach(&mut freeze, input);
    let draft = serde_json::to_value(&freeze).unwrap();
    let mut host = preflight_host(&site);
    host["freeze_draft"] = draft;
    let valid = json!({
        "rc_build_id": site.rc_build, "f_cdx4": "Pass", "uid_recheck": "Pass",
        "f_egr9": "Pass", "evidence_digest": "cd".repeat(32),
        "registered_by": "orchestrator", "registered_at": "2026-11-06T06:45:00+08:00"
    });
    let conn = site_connection(&site);
    thala_store::write::persist_discovery_batch(
        &conn,
        &SnapshotBody::AgentCapability {
            available: Vec::new(),
            discovered: vec![discovery(HarnessKind::Codex, &["gpt-6-luna"])],
        },
        None,
        2,
    )
    .unwrap();
    let mut cases = vec![
        ("missing file".to_owned(), None),
        ("invalid file".to_owned(), Some(json!("invalid"))),
    ];
    for key in valid.as_object().unwrap().keys() {
        let mut value = valid.clone();
        value.as_object_mut().unwrap().remove(key);
        cases.push((format!("missing {key}"), Some(value)));
    }
    for key in ["f_cdx4", "uid_recheck", "f_egr9"] {
        let mut value = valid.clone();
        value[key] = json!("Fail");
        cases.push((format!("failed {key}"), Some(value)));
    }
    let mut mismatch = valid.clone();
    mismatch["rc_build_id"] = json!("00".repeat(32));
    cases.push(("build mismatch".into(), Some(mismatch)));
    for (label, value) in cases {
        host.as_object_mut().unwrap().remove("codex_acceptance");
        if let Some(value) = value {
            host["codex_acceptance"] = value;
        }
        let view = preflight_view(&site, &host);
        let (outcome, detail) = preflight_check(&view, "harness_discovery");
        assert_eq!(outcome, "fail", "{label}: {view}");
        assert!(detail.contains("codex 驗收登記"), "{label}: {detail}");
    }
    host["codex_acceptance"] = valid;
    let view = preflight_view(&site, &host);
    assert_eq!(
        preflight_check(&view, "harness_discovery").0,
        "pass",
        "{view}"
    );
    record_egress_sample(&site, unix_ms());
    let view = preflight_view(&site, &host);
    assert_eq!(view["ready"], true, "{view}");

    // dispatch 本身仍須啟用；Full／NoCopilot 不因出現登記就擴張 roster。
    site.config
        .harness_tables
        .iter_mut()
        .find(|t| t.harness == HarnessKind::Codex)
        .unwrap()
        .dispatch_enabled = false;
    assert_eq!(
        preflight_check(&preflight_view(&site, &host), "harness_discovery").0,
        "fail"
    );
    // Full 標籤不能繞過名單中的 Codex admission。
    host["freeze_draft"]["route_version"] = json!("full");
    host["codex_acceptance"] = json!("invalid");
    let view = preflight_view(&site, &host);
    assert_eq!(
        preflight_check(&view, "harness_discovery").0,
        "fail",
        "{view}"
    );
    assert!(preflight_check(&view, "harness_discovery")
        .1
        .contains("未啟用派工"));
}

#[test]
fn m5_pre7_freeze_draft_alone_passes_route_checks_without_active_freeze() {
    // 只有草稿（無 active 凍結）：六項以草稿判定全 Pass；rc_build_id 仍只看 active 凍結（Note，不擋）。
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    record_egress_sample(&site, unix_ms());
    let mut host = preflight_host(&site);
    host["freeze_draft"] = serde_json::to_value(&bundle.freeze).expect("草稿 JSON");
    let view = preflight_view(&site, &host);
    for kind in DRAFT_ROUTE_CHECKS {
        assert_eq!(preflight_check(&view, kind).0, "pass", "{kind}: {view}");
    }
    assert_eq!(preflight_check(&view, "rc_build_id").0, "note", "{view}");
    assert_eq!(preflight_check(&view, "load").0, "note", "{view}");
    assert_eq!(view["ready"], true, "{view}");
    assert_eq!(freeze_rows(&site.config), 0);
}

#[test]
fn m5_pre7_no_copilot_draft_does_not_require_copilot_credentials() {
    // J13 發生在 J14 freeze install 前；Credentials 必須依 NoCopilot 草稿略過 Copilot login。
    let mut site = Site::new(false);
    let mut bundle = FreezeBundle::valid(&site);
    fixture_route(&mut site, &mut bundle.freeze, RouteVersionKind::NoCopilot);
    bundle.reseal();

    let mut host = preflight_host(&site);
    host["freeze_draft"] = serde_json::to_value(&bundle.freeze).expect("草稿 JSON");
    let mut signoffs = host["branch_protection_signoffs"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    signoffs.push(copilot_route_waiver());
    host["branch_protection_signoffs"] = json!(signoffs);

    let view = preflight_view(&site, &host);
    let (outcome, _) = preflight_check(&view, "credentials");
    assert_eq!(
        outcome, "pass",
        "NoCopilot 草稿不應要求 Copilot login：{view}"
    );
    assert_eq!(freeze_rows(&site.config), 0, "J13 不得安裝凍結");
}

#[test]
fn m5_pre7_route_checks_fail_without_active_freeze_or_valid_draft() {
    // 兩者皆無、或草稿無法解析：六項一律 Fail（路由未知，不得放行）。
    let site = Site::new(true);
    record_egress_sample(&site, unix_ms());
    let view = preflight_view(&site, &preflight_host(&site));
    for kind in DRAFT_ROUTE_CHECKS {
        assert_eq!(preflight_check(&view, kind).0, "fail", "{kind}: {view}");
    }
    let mut host = preflight_host(&site);
    host["freeze_draft"] = json!("{");
    let view = preflight_view(&site, &host);
    for kind in DRAFT_ROUTE_CHECKS {
        assert_eq!(preflight_check(&view, kind).0, "fail", "{kind}: {view}");
    }
    assert_eq!(view["ready"], false, "{view}");
}

#[test]
fn m5_pre6_credential_scope_rejects_false_green_on_missing_or_invalid_credentials() {
    let site = Site::new(true);
    record_egress_sample(&site, unix_ms());
    let (installed, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&installed, rows, "credential_scope baseline 合格");
    let host = preflight_host(&site);
    let view = preflight_view(&site, &host);
    assert_eq!(
        preflight_check(&view, "credential_scope").0,
        "pass",
        "基準情況應 Pass：{view}"
    );

    // 反例 1：簽註存在但 host 找不到 Vertex 憑證檔 → Fail
    let mut invalid = host.clone();
    invalid["profile_key_shape_ok"] = json!({});
    let view = preflight_view(&site, &invalid);
    let (outcome, detail) = preflight_check(&view, "credential_scope");
    assert_eq!(outcome, "fail", "Vertex 缺失應 FAIL：{view}");
    assert!(
        detail.contains("vertex") && detail.contains("不存在"),
        "{detail}"
    );

    // 反例 2：簽註存在但 Vertex 憑證未通過 host 的 sync-creds 離線形狀檢查 → Fail
    let mut invalid = host.clone();
    invalid["profile_key_shape_ok"] = json!({"vertex":false});
    let view = preflight_view(&site, &invalid);
    let (outcome, detail) = preflight_check(&view, "credential_scope");
    assert_eq!(outcome, "fail", "Vertex 形狀不符應 FAIL：{view}");
    assert!(
        detail.contains("vertex") && detail.contains("形狀"),
        "{detail}"
    );

    // 反例 3：簽註存在但 GitHub token 無法讀取既有 issue（例如 HTTP 403）→ Fail
    let mut invalid = host.clone();
    invalid["follow_up_probe_status"] = json!(403);
    let view = preflight_view(&site, &invalid);
    let (outcome, detail) = preflight_check(&view, "credential_scope");
    assert_eq!(
        outcome, "fail",
        "GitHub token 讀取 issue 失敗應 FAIL：{view}"
    );
    assert!(detail.contains("GitHub"), "{detail}");

    // 反例 4：簽註存在但 GitHub token 探測結果缺失 → Fail
    let mut invalid = host.clone();
    invalid["follow_up_probe_status"] = Value::Null;
    let view = preflight_view(&site, &invalid);
    let (outcome, detail) = preflight_check(&view, "credential_scope");
    assert_eq!(outcome, "fail", "缺少 GitHub 探測結果應 FAIL：{view}");
    assert!(
        detail.contains("GitHub") && detail.contains("缺少"),
        "{detail}"
    );

    // F-CRD1：缺少 CredentialScope 簽註仍可開跑，降為 Note；其他憑證檢查仍照常執行。
    let mut invalid = host.clone();
    invalid["branch_protection_signoffs"] = json!([branch_protection_signoff()]);
    let view = preflight_view(&site, &invalid);
    let (outcome, detail) = preflight_check(&view, "credential_scope");
    assert_eq!(
        outcome, "note",
        "缺少 CredentialScope 簽註應為 Note：{view}"
    );
    assert!(detail.contains("依 F-CRD1 缺紀錄仍開跑"), "{detail}");
    assert_eq!(
        view["ready"], true,
        "缺少 CredentialScope 簽註不得阻擋開跑：{view}"
    );

    // 反例 6：Full 路由下 copilot 缺失或非互動呼叫失敗 → Fail
    let site_no_copilot = Site::new(false);
    install_freeze_direct(
        &site_no_copilot,
        &FreezeBundle::valid(&site_no_copilot).freeze,
    );
    let host_no_copilot = preflight_host(&site_no_copilot);
    let view = preflight_view(&site_no_copilot, &host_no_copilot);
    let (outcome, detail) = preflight_check(&view, "credential_scope");
    assert_eq!(
        outcome, "fail",
        "Full 路由缺 copilot discovery 應 FAIL：{view}"
    );
    assert!(detail.contains("copilot"), "{detail}");

    // 補充：NoCopilot 路由且含 owner 豁免簽註時，免除 copilot 檢查 → Pass
    let mut site_waived = Site::new(false);
    let mut bundle_waived = FreezeBundle::valid(&site_waived);
    fixture_route(
        &mut site_waived,
        &mut bundle_waived.freeze,
        RouteVersionKind::NoCopilot,
    );
    bundle_waived.reseal();
    install_freeze_direct(&site_waived, &bundle_waived.freeze);
    let mut host_waived = preflight_host(&site_waived);
    let mut signoffs = host_waived["branch_protection_signoffs"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    signoffs.push(copilot_route_waiver());
    host_waived["branch_protection_signoffs"] = json!(signoffs);
    let view = preflight_view(&site_waived, &host_waived);
    assert_eq!(
        preflight_check(&view, "credential_scope").0,
        "pass",
        "NoCopilot 且含豁免時應 Pass：{view}"
    );
}

#[test]
fn m5_pre4_preflight_output_contains_no_credential_material() {
    let site = Site::new(true);
    let secrets = [
        format!("sk-{}", "fake".repeat(10)),
        format!("ghp_{}", "fake".repeat(10)),
        format!("github_pat_{}", "fake".repeat(10)),
        "-----BEGIN FAKE KEY-----".into(),
        "a1b2c3d4".repeat(4),
        "AbCdEf09+/".repeat(4),
        format!("sample\n{}", "a".repeat(31)),
    ];
    for secret in secrets {
        let mut host = preflight_host(&site);
        host["loadavg"] = json!(secret);
        for json_format in [false, true] {
            let output = run_preflight(&site, &host.to_string(), json_format);
            assert_eq!(output.status.code(), Some(3));
            let stdout = String::from_utf8(output.stdout).unwrap();
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(!stdout.contains(&secret) && !stderr.contains(&secret));
            assert!(stdout.contains("[REDACTED]"), "{stdout}");
            if json_format {
                let view: Value = serde_json::from_str(&stdout).unwrap();
                assert_eq!(view["ready"], false);
                assert_eq!(preflight_check(&view, "load").0, "fail");
                assert_eq!(preflight_check(&view, "load").1, "[REDACTED]");
            }
        }
    }
}

/// review7 #1：容器端不收 Vertex key 原值；HostFacts 帶 `vertex_api_key` 一律整份拒收，輸出不回顯原值。
#[test]
fn m5_pre4_host_facts_refuses_raw_vertex_key() {
    let site = Site::new(true);
    let secret = format!("AIza{}", "FakeVertexKeyForPreflightTest0001");
    let mut with_bool = preflight_host(&site);
    with_bool["vertex_api_key"] = json!(secret);
    let mut raw_only = preflight_host(&site);
    raw_only
        .as_object_mut()
        .unwrap()
        .remove("vertex_key_shape_ok");
    raw_only["vertex_api_key"] = json!(secret);
    for host in [with_bool, raw_only] {
        for json_format in [false, true] {
            let output = run_preflight(&site, &host.to_string(), json_format);
            assert_eq!(output.status.code(), Some(2), "{:?}", output);
            assert!(output.stdout.is_empty(), "{:?}", output);
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(!stderr.contains(&secret), "{stderr}");
        }
    }
}

#[test]
fn m5_pre1_empty_unknown_and_invalid_host_facts_fail_closed() {
    let site = Site::new(true);
    for input in ["", " \n", "{}"] {
        let output = run_preflight(&site, input, true);
        assert_eq!(output.status.code(), Some(3));
        let view: Value = serde_json::from_slice(&output.stdout).unwrap();
        for kind in [
            "rc_build_id",
            "disk",
            "load",
            "flaky_prerequisite",
            "issue_supply",
            "clock_skew",
            "judgment_provider",
            "quota_snapshot",
            "egress_sampler",
            "host_egress_capture",
        ] {
            let (outcome, detail) = preflight_check(&view, kind);
            assert_eq!(outcome, "fail");
            if matches!(kind, "egress_sampler" | "host_egress_capture") {
                assert!(detail.contains("最近 60 秒"), "{kind}: {detail}");
            } else {
                assert!(detail.contains("缺少"), "{kind}: {detail}");
            }
        }
    }
    for input in ["{", "null", r#"{"override":true}"#, r#"{"judgment":"yes"}"#] {
        let output = run_preflight(&site, input, true);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn m5_pre1_host_failures_and_frozen_rc_are_checked() {
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    let (installed, rows) = attempt(&site, &bundle);
    assert!(installed.status.success(), "{:?}", installed);
    assert_eq!(rows, 1);
    record_egress_sample(&site, unix_ms());
    let host = preflight_host(&site);
    let output = run_preflight(&site, &host.to_string(), true);
    let view: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(preflight_check(&view, "rc_build_id").0, "pass");
    let cases = [
        (
            "disk_available_bytes",
            json!(120_u64 * 1024 * 1024 * 1024 - 1),
            "disk",
        ),
        ("disk_guard_scheduled", json!(false), "disk"),
        (
            "flaky_prerequisite_merged",
            json!(false),
            "flaky_prerequisite",
        ),
        ("clock_skew_secs", json!(2.001), "clock_skew"),
        ("judgment", json!(false), "credentials"),
        (
            "judgment_endpoint_strict",
            json!(false),
            "judgment_provider",
        ),
        ("judgment_uid_present", json!(false), "judgment_provider"),
        (
            "judgment_proxy_uid_present",
            json!(false),
            "judgment_provider",
        ),
        ("judgment_proxy_running", json!(false), "judgment_provider"),
        (
            "judgment_upstream_addrs",
            json!(["198.51.100.1:443"]),
            "judgment_provider",
        ),
        ("source_tree", json!("different"), "rc_build_id"),
        (
            "build_id",
            json!(BuildId(Digest::of(&"other"))),
            "rc_build_id",
        ),
        ("open_cohort_issues", json!([]), "issue_supply"),
        ("issue_registry", json!([]), "issue_supply"),
    ];
    for (field, value, kind) in cases {
        let mut invalid = host.clone();
        invalid[field] = value;
        let output = run_preflight(&site, &invalid.to_string(), true);
        assert_eq!(output.status.code(), Some(3));
        let view: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(preflight_check(&view, kind).0, "fail", "{field}: {view}");
    }
}

/// HostFacts 的 issue 鍵（repo＝凍結 target）。
fn issue_keys(numbers: &[u32]) -> Value {
    json!(numbers
        .iter()
        .map(|number| json!({"repo": TARGET_REPO, "issue": number.to_string()}))
        .collect::<Vec<_>>())
}

/// §1.7 第 10 項（實作期修訂，m5-owner-43 連帶，WP4 review7）：m5-cohort open 集合＝issues.json 登記集合、
/// 數量 ≥ 凍結 min_cohort_items＋skip_cap、登記中不得有 m5-control issue。
#[test]
fn m5_pre1_issue_supply_owner43_registry_matches_cohort_and_excludes_control() {
    let site = Site::new(true);
    let (installed, rows) = attempt(&site, &FreezeBundle::owner43(&site));
    assert_installed(&installed, rows, "安裝 m5-owner-43 凍結");
    record_egress_sample(&site, unix_ms());
    let mut host = preflight_host(&site);
    host["open_cohort_issues"] = issue_keys(&OWNER43_COHORT);
    host["issue_registry"] = json!(registry_of(&site.base, &OWNER43_COHORT));
    host["control_issues"] = issue_keys(&OWNER43_CONTROL);

    // 正例：6 筆登記、6 個 m5-cohort open、對照臂 6 個只帶 m5-control → 第 10 項 PASS，整體可開跑。
    let output = run_preflight(&site, &host.to_string(), true);
    let view: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(preflight_check(&view, "issue_supply").0, "pass", "{view}");
    assert_eq!(output.status.code(), Some(0), "{view}");
    assert_eq!(view["ready"], true, "{view}");

    let five = &OWNER43_COHORT[..5];
    let mut with_control: Vec<u32> = OWNER43_COHORT.to_vec();
    with_control.push(10);
    let cases = [
        (
            "5 筆登記（低於 5＋1）",
            issue_keys(five),
            json!(registry_of(&site.base, five)),
            Some(issue_keys(&OWNER43_CONTROL)),
        ),
        (
            "登記含 m5-control issue（#10 同時帶兩個標籤）",
            issue_keys(&with_control),
            json!(registry_of(&site.base, &with_control)),
            Some(issue_keys(&OWNER43_CONTROL)),
        ),
        (
            "m5-cohort open 集合與登記不同",
            issue_keys(&[7, 8, 9, 13, 14, 21]),
            json!(registry_of(&site.base, &OWNER43_COHORT)),
            Some(issue_keys(&OWNER43_CONTROL)),
        ),
        (
            "缺少 m5-control 清單（fail-closed）",
            issue_keys(&OWNER43_COHORT),
            json!(registry_of(&site.base, &OWNER43_COHORT)),
            None,
        ),
        (
            "m5-control 清單含他 repo 的鍵",
            issue_keys(&OWNER43_COHORT),
            json!(registry_of(&site.base, &OWNER43_COHORT)),
            Some(json!([{"repo": "fixture-org/other", "issue": "10"}])),
        ),
    ];
    for (case, open, registry, control) in cases {
        let mut invalid = host.clone();
        invalid["open_cohort_issues"] = open;
        invalid["issue_registry"] = registry;
        match control {
            Some(control) => invalid["control_issues"] = control,
            None => {
                invalid
                    .as_object_mut()
                    .expect("HostFacts 物件")
                    .remove("control_issues");
            }
        }
        let output = run_preflight(&site, &invalid.to_string(), true);
        assert_eq!(output.status.code(), Some(3), "{case}");
        let view: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            preflight_check(&view, "issue_supply").0,
            "fail",
            "{case}: {view}"
        );
    }

    // 尚無 active 凍結也無草稿時無從判定登記下限 → fail-closed。
    let site = Site::new(true);
    let mut host = preflight_host(&site);
    host["open_cohort_issues"] = issue_keys(&OWNER43_COHORT);
    host["issue_registry"] = json!(registry_of(&site.base, &OWNER43_COHORT));
    host["control_issues"] = issue_keys(&OWNER43_CONTROL);
    let output = run_preflight(&site, &host.to_string(), true);
    let view: Value = serde_json::from_slice(&output.stdout).unwrap();
    let (outcome, detail) = preflight_check(&view, "issue_supply");
    assert_eq!(outcome, "fail", "{view}");
    assert!(detail.contains("缺少"), "{detail}");
}

/// F-PRE1 判斷提供者檢查的 DB 情境（finding #1：以正式 0001～0006 migration 建庫，欄位與 trigger 與 daemon 寫入相同）。
#[derive(Clone, Copy)]
enum JudgmentDb {
    /// 沒有任何呼叫列。
    NoAnswer,
    /// 24 小時內有一筆放行代理事件支撐的 answer，沒有拒絕列。
    Answer,
    /// 同上，另有 24 小時內的一筆代理拒絕列。
    AnswerWithRefusedProxy,
    /// 同上，拒絕列早於 24 小時窗口，不計入。
    AnswerWithOldRefusedProxy,
    /// 同上，但 judgment_proxy_events 表不存在（正式 schema 不會出現，必須關閉）。
    AnswerWithoutProxyTable,
}

fn seed_judgment_db(conn: &Connection, db: JudgmentDb) {
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    if matches!(db, JudgmentDb::NoAnswer) {
        return;
    }
    let now = unix_ms() as i64;
    // 放行的代理事件；judgment_provider_calls_proxy_allowed trigger 要求 refusal IS NULL、目標為 JEV 端點、
    // 有上游位址，且 peer_addr 與呼叫的 local_addr 相同。
    conn.execute(
        "INSERT INTO judgment_proxy_events (event_id, peer_addr, peer_uid, target, refusal, upstream_local_addr, \
         upstream_remote_addr, opened_unix_ms, closed_unix_ms, bytes_up, bytes_down, recorded_seq) \
         VALUES ('pe-allowed', '127.0.0.1:40000', 23013, 'api.typesafe.ai:443', NULL, '10.0.0.2:50000', \
         '203.0.113.5:443', ?1, ?1, 10, 20, 1)",
        [now],
    )
    .unwrap();
    // fixture 不建 shadow 輸入父列；FK 關閉只影響 shadow_id 的參照，CHECK 與 trigger 仍生效。
    conn.execute(
        "INSERT INTO judgment_provider_calls (call_id, provider_id, provider_kind, shadow_id, attempt, outcome, \
         http_status, started_unix_ms, finished_unix_ms, local_addr, proxy_event_id, endpoint_host, model, \
         input_tokens, output_tokens, cost_micros, cost_estimated, deferral, recorded_seq) \
         VALUES ('call-answer', 'jev', 'jev', 'shadow-1', 1, 'answer', 200, ?1, ?1, '127.0.0.1:40000', \
         'pe-allowed', 'api.typesafe.ai', 'jev-latest', 10, 20, 0, 0, NULL, 1)",
        [now],
    )
    .unwrap();
    let refused_at = match db {
        JudgmentDb::AnswerWithRefusedProxy => Some(now),
        JudgmentDb::AnswerWithOldRefusedProxy => Some(now - DAY_MS - 3_600_000),
        _ => None,
    };
    if let Some(at) = refused_at {
        conn.execute(
            "INSERT INTO judgment_proxy_events (event_id, peer_addr, peer_uid, target, refusal, upstream_local_addr, \
             upstream_remote_addr, opened_unix_ms, closed_unix_ms, bytes_up, bytes_down, recorded_seq) \
             VALUES ('pe-refused', '127.0.0.1:40001', 23099, NULL, 'peer_uid_not_allowed', NULL, NULL, ?1, ?1, 0, 0, 2)",
            [at],
        )
        .unwrap();
    }
    if matches!(db, JudgmentDb::AnswerWithoutProxyTable) {
        conn.execute_batch("DROP TABLE judgment_proxy_events;")
            .unwrap();
    }
}

/// F-PRE1 第 17 項：DB 部分由 daemon 以 store facts 判定（不接受 host bool）；逐情境反例。
#[test]
fn m5_pre1_judgment_provider_decided_from_store_facts() {
    for (db, expect) in [
        (JudgmentDb::Answer, "pass"),
        (JudgmentDb::AnswerWithOldRefusedProxy, "pass"),
        (JudgmentDb::NoAnswer, "note"),
        (JudgmentDb::AnswerWithRefusedProxy, "fail"),
        (JudgmentDb::AnswerWithoutProxyTable, "fail"),
    ] {
        let site = Site::new(true);
        record_egress_sample(&site, unix_ms());
        let conn = Connection::open(&site.config.paths.state_db).unwrap();
        conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
        seed_judgment_db(&conn, db);
        drop(conn);
        // 即使 host 宣稱 judgment 通過，第 17 項也只看 store facts。
        let mut host = preflight_host_facts(&site);
        host["judgment"] = json!(true);
        let output = run_preflight(&site, &host.to_string(), true);
        let view: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            preflight_check(&view, "judgment_provider").0,
            expect,
            "{view}"
        );
    }
}

#[test]
fn m5_pre1_judgment_provider_rejects_proxy_bypass_sample() {
    let site = Site::new(true);
    let host = preflight_host(&site);
    let connection = thala_store::connection::open_path(Path::new(&site.config.paths.state_db))
        .expect("open test store");
    thala_store::write::record_egress_samples(
        &connection,
        &[EgressSampleRecord {
            local_addr: None,
            job: None,
            proto: "tcp".into(),
            socket_state: "ESTABLISHED".into(),
            observed_unix_ms: unix_ms(),
            remote_addr: "192.0.2.9:443".into(),
            uid: Some(23_013),
        }],
    )
    .unwrap();
    let output = run_preflight(&site, &host.to_string(), true);
    let view: Value = serde_json::from_slice(&output.stdout).unwrap();
    let (outcome, detail) = preflight_check(&view, "judgment_provider");
    assert_eq!(outcome, "fail", "{detail}");
    assert!(detail.contains("繞過"), "{detail}");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "Linux host collector 使用 bash 與 POSIX 執行檔；Windows bash 可能指向 WSL"
)]
fn m5_pre1_collector_to_real_cli_success_and_failure() {
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    let (installed, rows) = attempt(&site, &bundle);
    assert!(installed.status.success(), "{:?}", installed);
    assert_eq!(rows, 1);
    record_egress_sample(&site, unix_ms());

    let ctl_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container");
    let repo_dir = &site.runtime.repo_dir;

    // A user-level hooksPath must not affect fixture checkout or merge operations.
    #[cfg(unix)]
    let external_hook_marker = {
        use std::os::unix::fs::PermissionsExt;
        let home = site.runtime.root.path().join("home");
        let hook_dir = site.runtime.root.path().join("external-hooks");
        let marker = site.runtime.root.path().join("external-hook-ran");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&hook_dir).unwrap();
        fs::write(
            home.join(".gitconfig"),
            format!("[core]\n\thooksPath = {}\n", hook_dir.display()),
        )
        .unwrap();
        let hook = hook_dir.join("post-checkout");
        fs::write(
            &hook,
            format!("#!/bin/sh\ntouch \"{}\"\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        marker
    };

    // 1. 在 repo_dir 下 commit WP-F
    let git = |args: &[&str]| {
        let out = git_command(&site.runtime, args).output().unwrap();
        assert!(out.status.success(), "git {args:?} failed: {:?}", out);
    };
    // 建立 side 分支並以 --no-ff 合併，產生真正的 merge commit（主旨符合 WP-F 樣式）。
    let base = git_command(&site.runtime, &["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .unwrap();
    let base = String::from_utf8_lossy(&base.stdout).trim().to_string();
    git(&["checkout", "-q", "-b", "wpf-side"]);
    git(&[
        "commit",
        "--allow-empty",
        "-q",
        "-m",
        "chore: wpf side work",
    ]);
    git(&["checkout", "-q", &base]);
    git(&[
        "merge",
        "--no-ff",
        "-q",
        "-m",
        "merge: wt/m5-core/m5-flaky-carryover（WP-F 不穩定測試定根因）",
        "wpf-side",
    ]);
    #[cfg(unix)]
    assert!(
        !external_hook_marker.exists(),
        "checkout/merge 不得執行 HOME 全域 hooksPath 的 hook"
    );

    // 2. 建立 JEV key (32 字元合格 shape)
    let host_dir = repo_dir.join("host");
    let jev_key = host_dir.join("creds/jev/key");
    fs::create_dir_all(jev_key.parent().unwrap()).unwrap();
    fs::write(&jev_key, "0123456789abcdef0123456789abcdef\n").unwrap();

    // 呼叫 host collector 腳本取得 HostFacts
    let run_collector_cap =
        |work_repo: &Path, jev_dir: Option<&Path>, db: JudgmentDb, cap: Value| -> Value {
            let work_tmp = tempfile::tempdir().unwrap();
            let in_dir = work_tmp.path().join("in");
            fs::create_dir_all(&in_dir).unwrap();

            // 只在 tempdir 準備容器路徑；執行真正的 Python 檢查，不固定回覆 ok。
            let container_root = work_tmp.path().join("container");
            let config_dir = container_root.join("etc/thala");
            let state_dir = container_root.join("state");
            fs::create_dir_all(&config_dir).unwrap();
            fs::create_dir_all(&state_dir).unwrap();
            fs::write(
                config_dir.join("daemon.json"),
                json!({
                    "judgment_providers": [{"monthly_cost_cap_micros": cap}],
                    "shadow_routes": {
                        "agent_model_selection": "jev", "sizing_and_usage_forecast": "jev",
                        "cost_control_option_evaluation": "jev", "model_capability_evidence": "jev"
                    }
                })
                .to_string(),
            )
            .unwrap();
            let mut conn = Connection::open(state_dir.join("state.db")).unwrap();
            thala_store::migrate::migrate(&mut conn).unwrap();
            conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
            seed_judgment_db(&conn, db);
            drop(conn);

            let bin_dir = work_tmp.path().join("bin");
            fs::create_dir_all(&bin_dir).unwrap();
            let docker_stub = bin_dir.join("docker");
            fs::write(
                &docker_stub,
                r#"#!/usr/bin/env python3
import os, pathlib, sys

args = sys.argv[1:]
if not args or args.pop(0) != "exec":
    sys.exit(1)
interactive = False
while args and args[0].startswith("-"):
    option = args.pop(0)
    if option == "-i":
        interactive = True
    elif option == "--user" and args:
        args.pop(0)
    else:
        sys.exit(1)
if not args:
    sys.exit(1)
args.pop(0)  # container name
if args != ["python3", "-"]:
    sys.exit(1)  # fixture 沒有容器內的 WP-F commit 或備援金鑰

# docker exec 沒有 -i 時，容器的 stdin 是 EOF；有 -i 才轉送 heredoc。
program = sys.stdin.read() if interactive else ""
root = pathlib.Path(os.environ["THALA_TEST_JUDGMENT_ROOT"])
for path in ("/etc/thala/daemon.json", "/opt/thala/daemon.default.json", "/state/state.db"):
    program = program.replace(path, str(root / path.lstrip("/")))
exec(compile(program, "<container judgment check>", "exec"))
"#,
            )
            .unwrap();
            #[cfg(unix)]
            fs::set_permissions(
                &docker_stub,
                std::os::unix::fs::PermissionsExt::from_mode(0o755),
            )
            .unwrap();

            let host_root_str = jev_dir.map(|p| p.display().to_string()).unwrap_or_default();

            let script = format!(
                r#"
            export PATH="{}:$PATH"
            source "{}/thala-ctl.d/common.sh" 2>/dev/null || true
            source "{}/thala-ctl.d/m5.sh"
            work="{}"
            export THALA_HOST_ROOT="{}"
            cd "{}"
            thala_ctl_m5_check_flaky > "$work/in/flaky_prerequisite_merged"
            thala_ctl_m5_check_judgment > "$work/in/judgment"
            thala_ctl_m5_write_facts "$work"
            "#,
                bin_dir.display(),
                ctl_root.display(),
                ctl_root.display(),
                work_tmp.path().display(),
                host_root_str,
                work_repo.display()
            );
            let out = Command::new("bash")
                .arg("-c")
                .arg(&script)
                .env("HOME", work_tmp.path())
                .env("THALA_TEST_JUDGMENT_ROOT", &container_root)
                .current_dir(work_repo)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "collector stderr={}",
                String::from_utf8_lossy(&out.stderr)
            );
            serde_json::from_slice(&out.stdout).unwrap()
        };

    let run_collector = |work_repo: &Path, jev_dir: Option<&Path>, db: JudgmentDb| -> Value {
        run_collector_cap(work_repo, jev_dir, db, json!(1))
    };
    // m5-owner-58：cap 接受正整數或字串 "unlimited"；0、負數、其他字串一律關閉。
    for (cap, expect) in [
        (json!("unlimited"), true),
        (json!(5_000_000), true),
        (json!(0), false),
        (json!(-1), false),
        (json!("Unlimited"), false),
        (json!(""), false),
        (json!("1"), false),
        (json!(true), false),
    ] {
        let facts = run_collector_cap(repo_dir, Some(&host_dir), JudgmentDb::Answer, cap.clone());
        assert_eq!(
            facts.get("judgment"),
            Some(&json!(expect)),
            "cap={cap}: {facts}"
        );
    }
    let collector_facts = run_collector(repo_dir, Some(&host_dir), JudgmentDb::Answer);
    assert_eq!(
        collector_facts.get("flaky_prerequisite_merged"),
        Some(&json!(true)),
        "WP-F commit 存在時 collector 應產出 true"
    );
    assert_eq!(
        collector_facts.get("judgment"),
        Some(&json!(true)),
        "JEV 金鑰合格、設定與近期 answer 合格時 collector 應產出 true"
    );
    let old_refusal_facts = run_collector(
        repo_dir,
        Some(&host_dir),
        JudgmentDb::AnswerWithOldRefusedProxy,
    );
    assert_eq!(
        old_refusal_facts.get("judgment"),
        Some(&json!(true)),
        "24 小時窗口外的代理拒絕列不得阻擋 judgment: {old_refusal_facts}"
    );

    // Fresh sample belongs to this readiness observation, after the bounded collector cases.
    record_egress_sample(&site, unix_ms());
    // 成功鏈路：由 collector 採集的事實傳入真 CLI
    let mut host = preflight_host(&site);
    host["flaky_prerequisite_merged"] = collector_facts["flaky_prerequisite_merged"].clone();
    host["judgment"] = collector_facts["judgment"].clone();

    let output = run_preflight(&site, &host.to_string(), true);
    assert_eq!(
        output.status.code(),
        Some(0),
        "真 CLI 應判定成功: stdout={}",
        String::from_utf8_lossy(&output.stdout)
    );
    let view: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(view["ready"], true, "{view}");
    assert_eq!(preflight_check(&view, "flaky_prerequisite").0, "pass");
    assert_eq!(preflight_check(&view, "judgment_provider").0, "pass");

    // 失敗鏈路 A：無 WP-F commit 時退化為 fail
    let clean_repo = tempfile::tempdir().unwrap();
    let clean_repo_path = clean_repo.path().to_str().unwrap();
    #[cfg(unix)]
    let external_pre_commit_marker = {
        use std::os::unix::fs::PermissionsExt;
        let home = site.runtime.root.path().join("home");
        let hook_dir = site.runtime.root.path().join("negative-fixture-hooks");
        let marker = site.runtime.root.path().join("negative-fixture-hook-ran");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&hook_dir).unwrap();
        fs::write(
            home.join(".gitconfig"),
            format!("[core]\n\thooksPath = {}\n", hook_dir.display()),
        )
        .unwrap();
        let hook = hook_dir.join("pre-commit");
        fs::write(
            &hook,
            format!("#!/bin/sh\ntouch \"{}\"\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        marker
    };
    for args in [
        vec!["-C", clean_repo_path, "init"],
        vec![
            "-C",
            clean_repo_path,
            "config",
            "user.email",
            "test@example.com",
        ],
        vec!["-C", clean_repo_path, "config", "user.name", "test"],
        vec![
            "-C",
            clean_repo_path,
            "commit",
            "--allow-empty",
            "-m",
            "chore: ordinary commit",
        ],
    ] {
        let output = git_command(&site.runtime, &args).output().unwrap();
        assert!(
            output.status.success(),
            "isolated git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    #[cfg(unix)]
    assert!(
        !external_pre_commit_marker.exists(),
        "negative fixture init/config/commit must not run HOME core.hooksPath"
    );

    let fail_facts_a = run_collector(clean_repo.path(), Some(&host_dir), JudgmentDb::Answer);
    assert_eq!(
        fail_facts_a.get("flaky_prerequisite_merged"),
        Some(&json!(false)),
        "無 WP-F commit 時 collector 應產出 false: {fail_facts_a}"
    );
    let mut host_fail_a = host.clone();
    host_fail_a["flaky_prerequisite_merged"] = json!(false);
    let output = run_preflight(&site, &host_fail_a.to_string(), true);
    assert_eq!(output.status.code(), Some(3));
    let view: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(view["ready"], false);
    assert_eq!(preflight_check(&view, "flaky_prerequisite").0, "fail");

    // 失敗鏈路 B：無 JEV 金鑰時退化為 fail
    let fail_facts_b = run_collector(repo_dir, None, JudgmentDb::Answer);
    assert_eq!(
        fail_facts_b.get("judgment"),
        Some(&json!(false)),
        "無 JEV 金鑰時 collector 應產出 false: {fail_facts_b}"
    );
    let mut host_fail_b = host.clone();
    host_fail_b["judgment"] = json!(false);
    let output = run_preflight(&site, &host_fail_b.to_string(), true);
    assert_eq!(output.status.code(), Some(3));
    let view: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(view["ready"], false);
    assert_eq!(preflight_check(&view, "credentials").0, "fail");

    // G8：JEV 憑證／設定只餵第 3 項；active freeze 後近期 answer 由第 17 項拒絕。
    let fail_facts_c = run_collector(repo_dir, Some(&host_dir), JudgmentDb::NoAnswer);
    assert_eq!(
        fail_facts_c.get("judgment"),
        Some(&json!(true)),
        "有 JEV 金鑰與設定時 collector 不應要求先有 answer: {fail_facts_c}"
    );
    // Use a separate installed-freeze store without an answer; `preflight_host` seeds an answer
    // for its normal ready-path fixture, so use the raw HostFacts builder here.
    let site_without_answer = Site::new(true);
    let bundle_without_answer = FreezeBundle::valid(&site_without_answer);
    let (installed, rows) = attempt(&site_without_answer, &bundle_without_answer);
    assert_installed(&installed, rows, "G8 active freeze without JEV answer");
    record_egress_sample(&site_without_answer, unix_ms());
    let mut host_fail_c = preflight_host_facts(&site_without_answer);
    host_fail_c["flaky_prerequisite_merged"] = collector_facts["flaky_prerequisite_merged"].clone();
    host_fail_c["judgment"] = fail_facts_c["judgment"].clone();
    let output = run_preflight(&site_without_answer, &host_fail_c.to_string(), true);
    assert_eq!(output.status.code(), Some(3));
    let view: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(view["ready"], false);
    assert_eq!(preflight_check(&view, "credentials").0, "pass", "{view}");
    assert_eq!(
        preflight_check(&view, "judgment_provider").0,
        "fail",
        "{view}"
    );

    // G8：DB answer、拒絕列與表缺席均不改變第 3 項的金鑰／設定檢查結果。
    for (db, label) in [
        (JudgmentDb::AnswerWithRefusedProxy, "窗口內的代理拒絕列"),
        (
            JudgmentDb::AnswerWithoutProxyTable,
            "缺少 judgment_proxy_events 表",
        ),
    ] {
        let facts = run_collector(repo_dir, Some(&host_dir), db);
        assert_eq!(
            facts.get("judgment"),
            Some(&json!(true)),
            "{label}: {facts}"
        );
    }
}

fn complete_route_envelope_rows(
    route: RouteVersionKind,
    mut rows: Vec<HarnessEnvelopeRecord>,
) -> Vec<HarnessEnvelopeRecord> {
    let mut roster = vec![
        (
            HarnessKind::Claude,
            "claude-haiku-5-5",
            EnvelopeLimitKind::WeeklyQuotaBasisPoints(10_000),
            None,
        ),
        (
            HarnessKind::Pi,
            "gemini-4-argon",
            EnvelopeLimitKind::KiloTokens(10_000),
            Some("vertex"),
        ),
        (
            HarnessKind::Claude,
            "claude-sonnet-5-5",
            EnvelopeLimitKind::WeeklyQuotaBasisPoints(10_000),
            None,
        ),
    ];
    if route == RouteVersionKind::Full {
        roster.push((
            HarnessKind::Copilot,
            "mai-code-1.1-flash",
            EnvelopeLimitKind::Requests(100_000),
            None,
        ));
    }
    for (harness, model, limit, profile) in roster {
        let covered = rows.iter().any(|row| {
            row.harness == harness
                && row
                    .model
                    .as_deref()
                    .map_or(true, |row_model| row_model == model)
        });
        if !covered {
            rows.push(HarnessEnvelopeRecord {
                harness,
                model: Some(model.into()),
                profile: profile.map(str::to_owned),
                limit,
                share_basis_points: None,
            });
        }
    }
    rows
}

#[test]
fn m5_pre3_quota_feasibility_gate_fails_when_envelope_short() {
    fn check(
        per_harness: Vec<HarnessEnvelopeRecord>,
        route_version: RouteVersionKind,
        signoffs: Option<Value>,
    ) -> (String, String) {
        let mut site = Site::new(true);
        let mut bundle = FreezeBundle::valid(&site);
        bundle.freeze.envelope.per_harness =
            complete_route_envelope_rows(route_version, per_harness);
        fixture_route(&mut site, &mut bundle.freeze, route_version);
        if let Some(mut rows) = signoffs {
            rows.as_array_mut()
                .unwrap()
                .push(routes_signoff(&bundle.freeze));
            bundle.signoffs = Some(rows);
        }
        bundle.reseal();
        let (installed, rows) = attempt(&site, &bundle);
        assert_installed(&installed, rows, "quota fixture freeze");
        record_egress_sample(&site, unix_ms());
        let host = preflight_host(&site);
        let view = preflight_view(&site, &host);
        preflight_check(&view, "quota_snapshot")
    }

    let pi_envelope = |limit| HarnessEnvelopeRecord {
        harness: HarnessKind::Pi,
        model: Some("gemini-4-argon".into()),
        profile: Some("vertex".into()),
        limit,
        share_basis_points: None,
    };
    // (8 + 4) * 125 jobs * 80 tokens * 2 arms * 1.3 = 312,000 tokens.
    let (outcome, detail) = check(
        vec![pi_envelope(EnvelopeLimitKind::KiloTokens(311))],
        RouteVersionKind::Full,
        None,
    );
    assert_eq!(outcome, "fail");
    assert!(detail.contains("envelope"), "{detail}");

    let (outcome, _) = check(
        vec![pi_envelope(EnvelopeLimitKind::KiloTokens(313))],
        RouteVersionKind::Full,
        None,
    );
    assert_eq!(outcome, "pass");
    let (outcome, _) = check(
        vec![pi_envelope(EnvelopeLimitKind::KiloTokens(312))],
        RouteVersionKind::Full,
        None,
    );
    assert_eq!(outcome, "pass", "邊界相等應通過");

    let copilot_envelope = |limit| HarnessEnvelopeRecord {
        harness: HarnessKind::Copilot,
        model: Some("mai-code-1.1-flash".into()),
        profile: None,
        limit,
        share_basis_points: None,
    };
    let (outcome, _) = check(
        vec![copilot_envelope(EnvelopeLimitKind::Requests(3_899))],
        RouteVersionKind::Full,
        None,
    );
    assert_eq!(outcome, "fail", "requests 以 job 數估計");
    let (outcome, _) = check(
        vec![copilot_envelope(EnvelopeLimitKind::Requests(3_900))],
        RouteVersionKind::Full,
        None,
    );
    assert_eq!(outcome, "pass", "Requests 邊界相等應通過");

    let mut no_copilot_row = copilot_envelope(EnvelopeLimitKind::Requests(0));
    no_copilot_row.share_basis_points = Some(0);
    let (outcome, _) = check(
        vec![
            pi_envelope(EnvelopeLimitKind::KiloTokens(312)),
            no_copilot_row,
        ],
        RouteVersionKind::NoCopilot,
        Some(json!([copilot_route_waiver()])),
    );
    assert_eq!(outcome, "pass", "NoCopilot 路由的 Copilot 不計入");

    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze.envelope.claude_kilo_tokens_per_basis_point.clear();
    let (outcome, detail) = quota_readiness_for_freeze(freeze, json!({}));
    assert_eq!(outcome, "fail", "未定義轉換必須 fail-closed");
    assert!(detail.contains("WeeklyQuotaBasisPoints"), "{detail}");

    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze.envelope.per_harness.retain(|row| {
        !(row.harness == HarnessKind::Claude && row.model.as_deref() == Some("claude-sonnet-5-5"))
    });
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let view = preflight_view(&site, &preflight_host(&site));
    let (outcome, detail) = preflight_check(&view, "quota_snapshot");
    assert_eq!(
        outcome, "fail",
        "缺少 Sonnet reviewer 包絡列應使 preflight 失敗：{view}"
    );
    assert!(detail.contains("claude-sonnet-5-5"), "{detail}");
}

#[test]
fn m5_pre3_no_copilot_rejects_default_share_on_copilot_envelope_row() {
    let mut site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    fixture_route(&mut site, &mut freeze, RouteVersionKind::NoCopilot);
    freeze.envelope.per_harness.push(HarnessEnvelopeRecord {
        harness: HarnessKind::Copilot,
        model: Some("mai-code-1.1-flash".into()),
        profile: None,
        limit: EnvelopeLimitKind::Requests(100),
        share_basis_points: None,
    });
    let (outcome, detail) = quota_readiness_for_freeze(
        freeze,
        json!({"branch_protection_signoffs": [copilot_route_waiver()]}),
    );
    assert_eq!(
        outcome, "fail",
        "NoCopilot 不可隱藏正份量外名單列：{detail}"
    );
}

fn quota_readiness_for_freeze(
    mut freeze: MeasurementFreezeRecord,
    host_overrides: Value,
) -> (String, String) {
    let site = Site::new(true);
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    record_egress_sample(&site, unix_ms());
    let mut host = preflight_host(&site);
    if let (Some(dst), Some(src)) = (host.as_object_mut(), host_overrides.as_object()) {
        dst.extend(src.clone());
    }
    let view = preflight_view(&site, &host);
    preflight_check(&view, "quota_snapshot")
}

fn no_copilot_two_share_freeze(pi_share: u16, claude_share: u16) -> MeasurementFreezeRecord {
    let mut site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    fixture_route(&mut site, &mut freeze, RouteVersionKind::NoCopilot);
    freeze.envelope.per_harness.retain(|row| {
        row.harness != HarnessKind::Copilot
            && !(row.harness == HarnessKind::Claude
                && row.model.as_deref() == Some("claude-sonnet-5-5"))
    });
    for row in &mut freeze.envelope.per_harness {
        if row.harness == HarnessKind::Claude {
            // A shared Claude row covers the frozen Haiku and Sonnet routes.
            let mut row_wire = serde_json::to_value(&*row).unwrap();
            row_wire["model"] = Value::Null;
            *row = serde_json::from_value(row_wire).unwrap();
        }
    }
    for rate in freeze
        .envelope
        .claude_kilo_tokens_per_basis_point
        .values_mut()
    {
        *rate = 100;
    }
    let mut wire = serde_json::to_value(&freeze).unwrap();
    let rows = wire["envelope"]["per_harness"].as_array_mut().unwrap();
    for row in rows {
        let share = if row["harness"] == "pi" {
            pi_share
        } else {
            claude_share
        };
        row["share_basis_points"] = json!(share);
    }
    let mut freeze: MeasurementFreezeRecord = serde_json::from_value(wire).unwrap();
    freeze.envelope.per_harness.iter_mut().for_each(|row| {
        if row.harness == HarnessKind::Pi {
            row.limit = EnvelopeLimitKind::KiloTokens(156);
        } else {
            row.limit = EnvelopeLimitKind::WeeklyQuotaBasisPoints(2);
        }
    });
    freeze.freeze_digest = freeze_digest(&freeze);
    freeze
}

#[test]
fn m5_wp18_envelope_share_per_row_pass_and_fail() {
    let pass = no_copilot_two_share_freeze(5_000, 5_000);
    let (outcome, detail) = quota_readiness_for_freeze(pass, json!({}));
    assert_eq!(outcome, "pass", "各列只比較自己一半需求：{detail}");
    assert!(detail.contains("5000"), "需列明份量：{detail}");

    let fail = no_copilot_two_share_freeze(8_000, 2_000);
    let (outcome, detail) = quota_readiness_for_freeze(fail, json!({}));
    assert_eq!(outcome, "fail", "80% 的 Pi 需求超過該列上限：{detail}");
    assert!(detail.contains("pi"), "需指出失敗列：{detail}");
    assert!(detail.contains("8000"), "需列明份量：{detail}");

    let mut weekly_quota = no_copilot_two_share_freeze(2_000, 8_000);
    weekly_quota
        .envelope
        .per_harness
        .iter_mut()
        .find(|row| row.harness == HarnessKind::Claude)
        .unwrap()
        .limit = EnvelopeLimitKind::WeeklyQuotaBasisPoints(3);
    weekly_quota.freeze_digest = freeze_digest(&weekly_quota);
    let (outcome, detail) = quota_readiness_for_freeze(weekly_quota, json!({}));
    assert_eq!(outcome, "pass", "312000 tokens × 80% 應需求 3 bp：{detail}");
    assert!(
        detail.contains("claude:<shared> share_basis_points=8000 demand=3 weekly_quota_basis_points limit=3 weekly_quota_basis_points"),
        "Claude 週額度必須先縮放千 token 需求，再換算週額度：{detail}"
    );

    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    for row in &mut freeze.envelope.per_harness {
        row.limit = match row.limit {
            EnvelopeLimitKind::KiloTokens(_) => EnvelopeLimitKind::KiloTokens(156),
            EnvelopeLimitKind::Requests(_) => EnvelopeLimitKind::Requests(1_000),
            EnvelopeLimitKind::WeeklyQuotaBasisPoints(_) => {
                EnvelopeLimitKind::WeeklyQuotaBasisPoints(2)
            }
        };
    }
    let mut wire = serde_json::to_value(&freeze).unwrap();
    for row in wire["envelope"]["per_harness"].as_array_mut().unwrap() {
        row["share_basis_points"] = json!(2_500);
    }
    let freeze = serde_json::from_value(wire).unwrap();
    let (outcome, detail) = quota_readiness_for_freeze(freeze, json!({}));
    assert_eq!(
        outcome, "pass",
        "copilot Requests 應依 25% 份量計算：{detail}"
    );
    assert!(
        detail.contains("copilot:mai-code-1.1-flash share_basis_points=2500 demand=975 requests limit=1000 requests"),
        "Requests 須列份量、需求和上限：{detail}"
    );
}

#[test]
fn m5_wp18_envelope_share_sum_below_10000_fails() {
    let freeze = no_copilot_two_share_freeze(4_000, 4_000);
    let (outcome, detail) = quota_readiness_for_freeze(freeze, json!({}));
    assert_eq!(outcome, "fail", "份量總和不足必須阻擋：{detail}");
    assert!(detail.contains("2000"), "訊息需明示缺少份量：{detail}");
}

#[test]
fn m5_wp18_envelope_route_token_p90_overrides_global() {
    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze
        .envelope
        .per_harness
        .iter_mut()
        .find(|row| row.harness == HarnessKind::Pi)
        .unwrap()
        .limit = EnvelopeLimitKind::KiloTokens(500);
    let freeze = freeze;
    let (outcome, detail) = quota_readiness_for_freeze(
        freeze,
        json!({"tokens_per_job_p90_by_route":{"pi:gemini-4-argon":200}}),
    );
    assert_eq!(outcome, "fail", "route p90=200 應覆蓋全域 80：{detail}");
    assert!(
        detail.contains("demand=780 kilo_tokens"),
        "應列出 route p90 對應需求：{detail}"
    );

    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze
        .envelope
        .per_harness
        .iter_mut()
        .find(|row| row.harness == HarnessKind::Pi)
        .unwrap()
        .limit = EnvelopeLimitKind::KiloTokens(312);
    let (outcome, detail) = quota_readiness_for_freeze(
        freeze,
        json!({"tokens_per_job_p90_by_route":{"pi:gemini-4-argon":0}}),
    );
    assert_eq!(outcome, "pass", "無效 route p90 應回退有效全域值：{detail}");
    assert!(
        detail.contains("pi:gemini-4-argon") && detail.contains("回退全域值"),
        "需記錄無效 route p90 鍵並指出回退：{detail}"
    );
    assert!(
        detail.contains("demand=312 kilo_tokens") && detail.contains("limit=312 kilo_tokens"),
        "有效全域 p90=80 應形成 312 kt 需求並通過：{detail}"
    );

    let site = Site::new(true);
    let freeze = FreezeBundle::valid(&site).freeze;
    let (outcome, detail) = quota_readiness_for_freeze(
        freeze,
        json!({
            "tokens_per_job_p90": 0,
            "tokens_per_job_p90_by_route":{"pi:gemini-4-argon":80}
        }),
    );
    assert_eq!(
        outcome, "fail",
        "全域 token p90=0 必須 fail-closed：{detail}"
    );
    assert!(
        detail.contains("tokens_per_job_p90=0"),
        "需指出全域零值：{detail}"
    );

    let site = Site::new(true);
    let freeze = FreezeBundle::valid(&site).freeze;
    let (outcome, detail) = quota_readiness_for_freeze(
        freeze,
        json!({
            "tokens_per_job_p90": 0,
            "tokens_per_job_p90_by_route":{"pi:gemini-4-argon":"invalid"}
        }),
    );
    assert_eq!(
        outcome, "fail",
        "無效 route override 且全域回退 p90=0 必須 fail-closed：{detail}"
    );
    assert!(
        detail.contains("tokens_per_job_p90=0") && detail.contains("pi:gemini-4-argon"),
        "需列出零回退值與無效 route 鍵：{detail}"
    );

    let site = Site::new(true);
    let freeze = FreezeBundle::valid(&site).freeze;
    let (outcome, detail) = quota_readiness_for_freeze(freeze, json!({"jobs_per_item_p90":0}));
    assert_eq!(
        outcome, "fail",
        "全域 jobs p90=0 必須 fail-closed：{detail}"
    );
    assert!(
        detail.contains("jobs_per_item_p90=0"),
        "需指出全域零值：{detail}"
    );
}

#[test]
fn m5_wp18_envelope_rejects_share_outside_frozen_roster() {
    let mut freeze = no_copilot_two_share_freeze(5_000, 5_000);
    freeze.envelope.per_harness.push(HarnessEnvelopeRecord {
        harness: HarnessKind::Agy,
        model: Some("outside-roster".into()),
        profile: None,
        limit: EnvelopeLimitKind::KiloTokens(100_000),
        share_basis_points: Some(10_000),
    });
    let (outcome, detail) = quota_readiness_for_freeze(freeze, json!({}));
    assert_eq!(
        outcome, "fail",
        "roster 外份量不得補足凍結路由需求：{detail}"
    );
    assert!(
        detail.contains("agy:outside-roster"),
        "需列出 roster 外列：{detail}"
    );
}

#[test]
fn m5_wp18_envelope_legacy_freeze_without_share_unchanged() {
    let site = Site::new(true);
    let freeze = FreezeBundle::valid(&site).freeze;
    let legacy_wire = serde_json::to_value(&freeze).unwrap();
    assert!(legacy_wire["envelope"]["per_harness"][0]
        .get("share_basis_points")
        .is_none());
    let legacy_freeze: MeasurementFreezeRecord =
        serde_json::from_value(legacy_wire).expect("舊凍結缺少 share 欄仍可載入");
    assert!(legacy_freeze
        .envelope
        .per_harness
        .iter()
        .all(|row| row.share_basis_points.is_none()));
    let (outcome, detail) = quota_readiness_for_freeze(legacy_freeze, json!({}));
    assert_eq!(outcome, "pass", "舊凍結未帶欄位應沿用 10000：{detail}");
    assert!(detail.contains("10000"), "需明示 legacy 份量：{detail}");
}

#[test]
fn m5_pre5_egress_sampler_nosamples_fails_preflight() {
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    let (installed, rows) = attempt(&site, &bundle);
    assert_installed(&installed, rows, "egress fixture freeze");

    let host = preflight_host(&site);
    let output = run_preflight(&site, &host.to_string(), true);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let view: Value = serde_json::from_slice(&output.stdout).expect("ReadinessView JSON");
    assert_eq!(preflight_check(&view, "egress_sampler").0, "fail");
    assert_eq!(preflight_check(&view, "host_egress_capture").0, "pass");

    record_egress_sample(&site, unix_ms().saturating_sub(60_001));
    let output = run_preflight(&site, &host.to_string(), true);
    let view: Value = serde_json::from_slice(&output.stdout).expect("ReadinessView JSON");
    assert_eq!(preflight_check(&view, "egress_sampler").0, "fail");

    record_egress_sample(&site, unix_ms());
    let output = run_preflight(&site, &host.to_string(), true);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let view: Value = serde_json::from_slice(&output.stdout).expect("ReadinessView JSON");
    assert_eq!(preflight_check(&view, "egress_sampler").0, "pass");

    let mut stale_capture = host;
    stale_capture["egress_capture_conntrack_observed_unix_ms"] =
        json!(unix_ms().saturating_sub(61_000));
    let output = run_preflight(&site, &stale_capture.to_string(), true);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let view: Value = serde_json::from_slice(&output.stdout).expect("ReadinessView JSON");
    assert_eq!(preflight_check(&view, "host_egress_capture").0, "fail");
}

// ---- WP4-10：試跑額度包絡觀測 tick（規格 §9.6 第 4 點、I-ENV；F-ENV2、F-ENV5～F-ENV7）----

use rusqlite::params;
use thala_daemon::cli_m5::trial_envelope::envelope_observe_tick;
use thala_domain::release::DispatchGateReason;
use thala_domain::trial::{EnvelopeCondition, SuspensionCauseKind};

/// 包絡測試站：in-memory state、active 凍結（pi／gemini-4-argon／vertex，KiloTokens(10_000)，
/// 即 1,000 萬 token 為 100%）與一張已提交的 coverage claim（job 外鍵用）。
fn envelope_site() -> (Connection, MeasurementFreezeRecord, ClaimId) {
    let conn = open_in_memory().unwrap();
    let repo = ClaimFactsBuilder::new("cov-root")
        .build()
        .claim
        .repo
        .to_string();
    let template = open_in_memory().unwrap();
    let mut freeze = lane_freeze(&template, &repo);
    let mut input = thala_testkit::m5_input::claim_builder();
    input.builders.retain(|m| m.harness == "pi");
    thala_testkit::m5_input::attach(&mut freeze, input);
    thala_store::write::install_measurement_freeze(&conn, &freeze, 500).unwrap();
    let workflow =
        include_str!("../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json");
    let workflow: Workflow =
        serde_json::from_str(workflow).expect("multi_producer_integrate workflow");
    let lane = thala_store::write::open_measurement_lane(
        &conn,
        LaneKind::Coverage,
        "envelope fixture",
        None,
        "so-1",
        1_000,
    )
    .expect("開 coverage lane");
    let claim = submit_coverage(&conn, &freeze, &workflow, &lane.lane_id, 1)
        .expect("coverage claim 應可提交");
    (conn, freeze, claim)
}

/// 凍結安裝之後建立的試跑 job（`created_seq` 在安裝之後）：`input_tokens` 記入 `job_usage`，
/// `profile` 為 Some 時寫 `job_api_reservations`（pi 的 API profile）。
fn trial_job(
    conn: &Connection,
    claim: &ClaimId,
    name: &str,
    route: (&str, &str, Option<&str>),
    input_tokens: i64,
    state: &str,
) {
    trial_job_with_usage_source(
        conn,
        claim,
        name,
        route,
        input_tokens,
        state,
        "harness_events",
    );
}

fn trial_job_with_usage_source(
    conn: &Connection,
    claim: &ClaimId,
    name: &str,
    route: (&str, &str, Option<&str>),
    input_tokens: i64,
    state: &str,
    source: &str,
) {
    let (harness, model, profile) = route;
    let installed_seq: i64 = conn
        .query_row(
            "SELECT installed_seq FROM measurement_freezes WHERE active = 1",
            [],
            |row| row.get(0),
        )
        .expect("active 凍結的安裝序號");
    let stage_digest = Digest::of("stage");
    let skill_digest = Digest::of("skills");
    let input = thala_domain::job::InputManifest {
        child_inputs: Default::default(),
        skill_list_digest: skill_digest,
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
    };
    let input_json = serde_json::to_string(&input).expect("input manifest json");
    let input_digest = input.digest().to_string();
    let (runtime_id, pid, start, group, nonce) = if state == "launched" {
        (
            Some("rt-trial"),
            Some(1_000_i64),
            Some(1_i64),
            Some(1_000_i64),
            Some("nonce-trial"),
        )
    } else {
        (None, None, None, None, None)
    };
    conn.execute(
        "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                          stage_contract_digest, input_manifest_digest, input_manifest_json,
                          skill_list_digest, reservation_id, generation, state, is_current,
                          terminal_collected, runtime_instance_id, pid, process_start_time,
                          process_group_id, nonce, created_seq)
         VALUES (?1, 1, ?2, ?3, 'builder', ?4, ?5, 'bash', ?6, ?7, ?8,
                 ?9, ?10, 0, ?11, 1, 0, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            name,
            claim.as_ref(),
            format!("stage-{name}"),
            harness,
            model,
            stage_digest.to_string(),
            input_digest,
            input_json,
            skill_digest.to_string(),
            format!("res-{name}"),
            state,
            runtime_id,
            pid,
            start,
            group,
            nonce,
            installed_seq + 1
        ],
    )
    .expect("插入試跑 job");
    if let Some(profile) = profile {
        conn.execute(
            "INSERT INTO job_api_reservations(job_id, attempt, budget_id, reservation_id, profile)
             VALUES (?1, 1, 'budget-cov-1', ?2, ?3)",
            params![name, format!("api-{name}"), profile],
        )
        .expect("插入 API 預留");
    }
    // source 為 "none" 表示尚未 harvest：不寫 job_usage。
    if source == "none" {
        return;
    }
    conn.execute(
        "INSERT INTO job_usage(job_id, attempt, agent_harness, agent_model, source, input_tokens,
           output_tokens, cache_read_tokens, cache_write_tokens, settled_units, cost_micros, recorded_seq)
         VALUES (?1, 1, ?2, ?3, ?6, ?4, 0, 0, 0, 1, NULL, ?5)",
        params![name, harness, model, input_tokens, installed_seq + 2, source],
    )
    .expect("插入 job_usage");
}

/// 全部 Full 路由 builder 的帳號耗盡（F-ENV6／F-ENV7 的硬停止正例）。
fn builder_accounts_exhausted() -> Vec<(HarnessKind, Option<String>)> {
    vec![
        (HarnessKind::Pi, Some("vertex".to_owned())),
        (HarnessKind::Claude, None),
        (HarnessKind::Copilot, None),
    ]
}

/// 目前 IntakeClosed 閘門是否開啟（intake 關閉）。
fn intake_closed(conn: &Connection) -> bool {
    thala_store::facts::load_dispatch_gates(conn)
        .expect("讀 dispatch gate")
        .iter()
        .any(|gate| gate.reason == DispatchGateReason::IntakeClosed && gate.closed_seq.is_none())
}

#[test]
fn m5_env2_suspended_closes_intake_and_launch_in_flight_finish() {
    let (conn, freeze, claim) = envelope_site();
    // 試跑自身用量共 100%（9,999 + 1 kilo tokens）；其中一筆已派出、仍在跑。
    trial_job(
        &conn,
        &claim,
        "job-exhausted",
        ("pi", "gemini-4-argon", Some("vertex")),
        9_999_000,
        "terminal",
    );
    trial_job(
        &conn,
        &claim,
        "job-running",
        ("pi", "gemini-4-argon", None),
        1_000,
        "launched",
    );
    // Pi 的已啟動 job 必須有真實 API budget 與已綁定預留，才能由正式 harvest 結算。
    conn.execute_batch(
        "INSERT INTO budgets(budget_id, scope, provider, unit_kind, limit_units)
         VALUES ('api:pi:vertex:v1', 'api', 'pi:vertex', 'kilo_tokens', 100);
         INSERT INTO job_api_reservations(job_id, attempt, budget_id, reservation_id, profile)
         VALUES ('job-running', 1, 'api:pi:vertex:v1', 'api:job-running:1', 'vertex');
         INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, job_id, attempt, seq)
         VALUES ('api-running-reserve', 'api:pi:vertex:v1', 'api:job-running:1', 'reserve', 1, NULL, NULL, 10),
                ('api-running-bind', 'api:pi:vertex:v1', 'api:job-running:1', 'bind', 1, 'job-running', 1, 11);",
    )
    .expect("已啟動 Pi job 的 vertex 預留");
    thala_store::write::insert_ledger_entry(
        &conn,
        &thala_domain::budget::LedgerEntry {
            id: thala_domain::ids::LedgerEntryId::from("entry-job-running-reserve"),
            budget: thala_domain::ids::BudgetId::from("budget-cov-1"),
            reservation: thala_domain::ids::ReservationId::from("res-job-running"),
            kind: thala_domain::budget::LedgerKind::Reserve,
            amount: thala_domain::budget::Units(1),
            job: None,
            settlement_key: None,
            seq: thala_domain::ids::Seq(10),
        },
    )
    .expect("reserve for job-running");
    trial_job(
        &conn,
        &claim,
        "job-next-ready",
        ("pi", "gemini-4-argon", Some("vertex")),
        0,
        "ready",
    );

    let views = envelope_observe_tick(&conn, 20_000, &[], 0, &[]).expect("tick");
    assert_eq!(views.len(), 1, "{views:?}");
    assert_eq!(views[0].condition, EnvelopeCondition::Suspended);
    assert_eq!(views[0].trial_used_basis_points, 10_000);

    // intake 關閉；暫停時段以 envelope_trial_usage 開啟且未結束。
    assert!(intake_closed(&conn), "Suspended 應關閉 intake");
    let spans =
        thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest).expect("spans");
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].1, SuspensionCauseKind::EnvelopeTrialUsage);
    assert_eq!(spans[0].3, None);

    // 關閉後新 claim 提交被 intake 擋下（store 層 IntakeClosed）。
    let workflow =
        include_str!("../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json");
    let workflow: Workflow = serde_json::from_str(workflow).expect("workflow");
    let lane = thala_store::facts::load_measurement_lanes(&conn)
        .expect("lanes")
        .into_iter()
        .next()
        .expect("coverage lane")
        .0;
    let refused = submit_coverage(&conn, &freeze, &workflow, &lane.lane_id, 2);
    assert!(
        matches!(
            refused,
            Err(thala_store::connection::StoreError::IntakeClosed)
        ),
        "{refused:?}"
    );

    // 重複 tick 不重開 span；已在跑的 job 不被取消（無 job_cancel_requests），仍為 launched。
    envelope_observe_tick(&conn, 20_400, &[], 0, &[]).expect("tick 2");
    let spans =
        thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest).expect("spans");
    assert_eq!(spans.len(), 1, "已有未結束 span 不應重複開：{spans:?}");
    let cancels: i64 = conn
        .query_row("SELECT COUNT(*) FROM job_cancel_requests", [], |row| {
            row.get(0)
        })
        .expect("計算取消請求");
    assert_eq!(cancels, 0);
    let state: String = conn
        .query_row(
            "SELECT state FROM jobs WHERE job_id = 'job-running'",
            [],
            |row| row.get(0),
        )
        .expect("job 狀態");
    assert_eq!(state, "launched");

    // 派工阻擋（審查 #2、I-ENV、§9.6(4)）：暫停中 launch_allowed 應為 false；既有 claim 的下一個 ready job 被拒。
    let gates = thala_store::facts::load_dispatch_gates(&conn).expect("讀 dispatch gate");
    assert!(
        !thala_domain::release::launch_allowed(&gates),
        "暫停期間派工閘門應阻擋 launch"
    );
    let next_job = JobRef {
        job: JobId::from("job-next-ready"),
        attempt: 1,
    };
    let launched = thala_store::write::begin_launch(
        &conn,
        &next_job,
        thala_domain::job::JobIsolation::UidSeparated,
    )
    .expect("begin_launch");
    assert!(!launched, "暫停期間既有 claim 的下一個 job launch 應被拒");

    // 已啟動的 job 可透過正式 store harvest 流程完成並轉為 terminal。
    let running_job = thala_store::facts::load_jobs(&conn, &claim)
        .expect("load_jobs")
        .into_iter()
        .find(|job| job.r#ref.job == JobId::from("job-running"))
        .expect("job-running 應存在");
    let harvest = thala_store::write::HarvestRecord {
        job: running_job.r#ref.clone(),
        result: thala_domain::job::JobResult {
            binding: thala_domain::job::JobResultBinding {
                job: running_job.r#ref.clone(),
                stage_contract_digest: running_job.stage_contract_digest,
                input_manifest_digest: running_job.input.digest(),
                runtime_instance_id: "rt-trial".to_owned(),
                resolved_agent_model: running_job.agent_model.clone(),
                actual_build: None,
            },
            outcome: thala_domain::job::JobOutcome::Completed {
                payload: serde_json::json!({"ok": true}),
            },
            used_skills: Vec::new(),
            result_seq: thala_domain::ids::Seq(1),
            terminal_exit: Some(0),
        },
        isolation: thala_domain::job::JobIsolation::UidSeparated,
        candidate: None,
        evidence: None,
        settle: None,
        release: None,
        quota: None,
        quality: None,
    };
    let harvest_outcome =
        thala_store::write::harvest_job_result(&conn, &harvest, 20_500).expect("harvest in-flight");
    assert_eq!(
        harvest_outcome,
        thala_store::write::HarvestOutcome::Collected(thala_domain::job::ResultAcceptance::Applied),
        "已在跑的 job 應可順利 harvest 完成：{harvest_outcome:?}"
    );
    let finished_job = thala_store::facts::load_jobs(&conn, &claim)
        .expect("load_jobs")
        .into_iter()
        .find(|job| job.r#ref == running_job.r#ref)
        .expect("job-running");
    assert_eq!(
        finished_job.state,
        thala_domain::job::JobState::Terminal { collected: true }
    );
}

#[test]
fn m5_env5_observation_rows_every_5_min_not_per_tick() {
    let (conn, _freeze, _claim) = envelope_site();
    // 1 小時，每 10 秒一 tick（無用量，恆為 Within）。
    let start = 10_000_u64;
    for tick in 0..360_u64 {
        envelope_observe_tick(&conn, start + tick * 10, &[], 0, &[]).expect("tick");
    }
    let rows = thala_store::facts::load_envelope_observations(&conn).expect("觀測列");
    assert_eq!(
        rows.len(),
        12,
        "1 小時應約 12 列（每 5 分鐘一列），不是每 tick 一列"
    );
    assert!(rows
        .iter()
        .all(|row| row.condition == EnvelopeCondition::Within));
    assert_eq!(rows.first().map(|row| row.observed_unix), Some(start));
    assert_eq!(
        rows.last().map(|row| row.observed_unix),
        Some(start + 3_300)
    );
}

/// 審查 #3：非空對照臂且每 tick 用量增加時，仍只每 300 秒寫一列（§9.6(4)、F-ENV5）。
/// 既有 F-ENV5 用空對照臂且用量不變，抓不到 `pooled_increased` 每 tick 寫列。
/// 累計用量保護與寫列分開：回傳值跟已寫入高水位不得下降，增量本身不另開列。
#[test]
fn m5_env5_increasing_control_arm_still_observes_every_5_min() {
    let (conn, _freeze, _claim) = envelope_site();
    let start = 10_000_u64;
    let mut last_view_bp = 0_u32;
    for tick in 0..360_u64 {
        // 每 tick 多 1,000 token（1 kilo token → 1 bp）。上限 10,000 kilo token，全程低於 Warn。
        let sample = control_sample(ArmKind::DirectSubagent, (tick + 1) * 1_000);
        let views =
            envelope_observe_tick(&conn, start + tick * 10, &[], 0, &[sample]).expect("tick");
        let bp = views[0].trial_used_basis_points;
        assert!(
            bp >= last_view_bp,
            "tick {tick} 累計用量不得下降：{bp} < {last_view_bp}"
        );
        last_view_bp = bp;
    }
    let rows = thala_store::facts::load_envelope_observations(&conn).expect("觀測列");
    assert_eq!(
        rows.len(),
        12,
        "非空對照臂且用量每 tick 增加時，1 小時仍應約 12 列，不是每 tick 一列"
    );
    assert!(
        rows.windows(2).all(|pair| {
            pair[1].trial_used_basis_points >= pair[0].trial_used_basis_points
                && pair[1].observed_unix.saturating_sub(pair[0].observed_unix) >= 300
        }),
        "觀測列必須單調且間隔至少 300 秒：{rows:?}"
    );
    assert_eq!(rows.first().map(|row| row.observed_unix), Some(start));
    assert_eq!(
        rows.last().map(|row| row.observed_unix),
        Some(start + 3_300)
    );
    // tick 330（t = start+3300）寫列時為 331 kilo token → 331 bp。其後增量只留在回傳值。
    assert_eq!(
        rows.last().map(|row| row.trial_used_basis_points),
        Some(331)
    );
    assert!(
        last_view_bp > 331,
        "未到下一列的增量仍須反映在回傳觀測，實際 {last_view_bp}"
    );

    // 對照臂消失時，回傳值停在已寫入高水位，且 300 秒內不補列。
    let held = envelope_observe_tick(&conn, start + 3_310, &[], 0, &[]).expect("floor");
    assert_eq!(held[0].trial_used_basis_points, 331);
    assert_eq!(held[0].condition, EnvelopeCondition::Within);
    assert_eq!(
        thala_store::facts::load_envelope_observations(&conn)
            .expect("觀測列")
            .len(),
        12
    );
}

#[test]
fn m5_env6_harness_quota_exhausted_triggers_suspend() {
    let (conn, freeze, claim) = envelope_site();
    // 試跑自身僅 10%，但帳號層級額度來源回報 pi／vertex 耗盡。
    trial_job(
        &conn,
        &claim,
        "job-small",
        ("pi", "gemini-4-argon", Some("vertex")),
        1_000_000,
        "terminal",
    );
    let views =
        envelope_observe_tick(&conn, 20_000, &builder_accounts_exhausted(), 0, &[]).expect("tick");
    assert_eq!(views[0].trial_used_basis_points, 1_000);
    assert!(views[0].account_exhausted);
    assert_eq!(views[0].condition, EnvelopeCondition::Suspended);
    assert!(intake_closed(&conn), "耗盡應關閉 intake（不得繼續派工）");
    let spans =
        thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest).expect("spans");
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].1, SuspensionCauseKind::ExternalExhaustion);
}

#[test]
fn m5_env7_envelope_from_trial_job_usage_account_signal_hard_stop() {
    let (conn, freeze, claim) = envelope_site();
    // 試跑自身 50%（5,000 kilo tokens＝500 萬 token）。帳號層級 95% 尚未耗盡 → 只是訊號未觸發，不得判 Warn／Suspended。
    trial_job(
        &conn,
        &claim,
        "job-half",
        ("pi", "gemini-4-argon", Some("vertex")),
        5_000_000,
        "terminal",
    );
    let views = envelope_observe_tick(&conn, 20_000, &[], 0, &[]).expect("tick");
    assert_eq!(views[0].trial_used_basis_points, 5_000);
    assert_eq!(views[0].condition, EnvelopeCondition::Within);
    assert!(!views[0].account_exhausted);
    let spans =
        thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest).expect("spans");
    assert!(spans.is_empty(), "{spans:?}");
    assert!(!intake_closed(&conn));

    // 同一試跑用量、帳號回報耗盡 → 硬停止：Suspended，cause＝external_exhaustion（不是 envelope_trial_usage）。
    let views =
        envelope_observe_tick(&conn, 20_400, &builder_accounts_exhausted(), 0, &[]).expect("tick");
    assert_eq!(views[0].condition, EnvelopeCondition::Suspended);
    assert_eq!(views[0].trial_used_basis_points, 5_000);
    let spans =
        thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest).expect("spans");
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].1, SuspensionCauseKind::ExternalExhaustion);
    assert!(intake_closed(&conn));
}

/// F-ENV7／m5-owner-39：保留任一凍結 builder 的額度，就不能關閉全域派工。
#[test]
fn m5_env7_one_available_builder_prevents_account_hard_stop() {
    for survivor in [HarnessKind::Claude, HarnessKind::Pi, HarnessKind::Copilot] {
        let site = Site::new(true);
        let mut freeze = FreezeBundle::valid(&site).freeze;
        freeze.envelope.per_harness = account_envelope_rows();
        freeze.freeze_digest = freeze_digest(&freeze);
        install_freeze_direct(&site, &freeze);
        let conn = site_connection(&site);
        let exhausted: Vec<_> = [
            (HarnessKind::Claude, None),
            (HarnessKind::Pi, Some("vertex".into())),
            (HarnessKind::Copilot, None),
        ]
        .into_iter()
        .filter(|(harness, _)| *harness != survivor)
        .collect();
        let views = envelope_observe_tick(&conn, unix_now(), &exhausted, 0, &[]).unwrap();
        assert!(
            views.iter().all(|view| !view.account_exhausted),
            "{survivor:?}: {views:?}"
        );
        assert!(views
            .iter()
            .all(|view| view.condition == EnvelopeCondition::Within));
        assert!(!intake_closed(&conn));
        assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
        assert!(
            thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest)
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn m5_env7_sparse_envelope_cannot_erase_available_route_builders() {
    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze.envelope.per_harness = vec![account_envelope_rows().pop().unwrap()];
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);
    let views =
        envelope_observe_tick(&conn, unix_now(), &[(HarnessKind::Copilot, None)], 0, &[]).unwrap();
    assert!(!views[0].account_exhausted);
    assert!(!intake_closed(&conn));
    assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
}

#[test]
fn m5_env7_unfrozen_pi_profile_cannot_prove_all_route_builders_exhausted() {
    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze.envelope.per_harness = account_envelope_rows();
    freeze
        .envelope
        .per_harness
        .retain(|row| row.harness != HarnessKind::Pi);
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);
    let views = envelope_observe_tick(
        &conn,
        unix_now(),
        &[
            (HarnessKind::Claude, None),
            (HarnessKind::Copilot, None),
            (HarnessKind::Pi, Some("unfrozen-profile".into())),
        ],
        0,
        &[],
    )
    .unwrap();
    assert!(views.iter().all(|view| !view.account_exhausted));
    assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
}

fn account_envelope_rows() -> Vec<HarnessEnvelopeRecord> {
    [
        (HarnessKind::Claude, "claude-haiku-5-5", None),
        (HarnessKind::Pi, "gemini-4-argon", Some("vertex")),
        (HarnessKind::Copilot, "mai-code-1.1-flash", None),
    ]
    .into_iter()
    .map(|(harness, model, profile)| HarnessEnvelopeRecord {
        harness,
        model: Some(model.into()),
        profile: profile.map(str::to_owned),
        limit: EnvelopeLimitKind::Requests(100),
        share_basis_points: None,
    })
    .collect()
}

/// 真實 store 的 weekly_quota_exhausted 結果必須走完 daemon 觀測與 CLI resume，
/// 不能只在測試入口濾掉 Copilot 訊號。選模仍能從原始 job result 辨識不可用模型。
#[test]
fn m5_env7_copilot_quota_exhausted_keeps_dispatch_and_resume_open() {
    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze.target_repo = ClaimFactsBuilder::new("cov-root")
        .build()
        .claim
        .repo
        .to_string();
    freeze.envelope.per_harness = account_envelope_rows();
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);
    let workflow: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
    ))
    .unwrap();
    let lane = thala_store::write::open_measurement_lane(
        &conn,
        LaneKind::Coverage,
        "Copilot quota regression",
        None,
        "so-1",
        unix_now(),
    )
    .unwrap();
    let claim = submit_coverage(&conn, &freeze, &workflow, &lane.lane_id, 1).unwrap();
    trial_job(
        &conn,
        &claim,
        "copilot-empty",
        ("copilot", "mai-code-1.1-flash", None),
        0,
        "terminal",
    );
    let job = thala_store::facts::load_jobs(&conn, &claim)
        .unwrap()
        .pop()
        .unwrap();
    let binding = thala_domain::job::JobResultBinding {
        job: job.r#ref,
        stage_contract_digest: job.stage_contract_digest,
        input_manifest_digest: job.input.digest(),
        runtime_instance_id: "rt-copilot-quota".into(),
        resolved_agent_model: job.agent_model,
        actual_build: None,
    };
    conn.execute(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome,
                                 failure_class, acceptance, terminal_exit)
         VALUES ('copilot-empty', 1, 1, ?1, 'failed', 'weekly_quota_exhausted', 'applied', 1)",
        [serde_json::to_string(&binding).unwrap()],
    )
    .unwrap();
    use thala_daemon::cli_m5::trial_envelope::{daemon_envelope_tick, detect_account_exhausted};
    assert!(detect_account_exhausted(&conn, &site.config)
        .unwrap()
        .contains(&(HarnessKind::Copilot, None)));
    for elapsed in [0, freeze.envelope.throttle_suspend_secs + 1] {
        seed_control_report(&site, unix_now() + elapsed);
        let views = daemon_envelope_tick(&conn, &site.config, unix_now() + elapsed).unwrap();
        assert!(
            views.iter().all(|view| !view.account_exhausted),
            "{views:?}"
        );
        assert!(!intake_closed(&conn));
        assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
        assert!(
            thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest)
                .unwrap()
                .is_empty()
        );
    }
    let out = run_lane(
        &site.runtime,
        &site.config,
        &["envelope", "suspend", "--reason", "manual"],
    );
    assert!(out.status.success(), "{out:?}");
    let out = run_envelope_report(
        &site,
        &["envelope", "resume", "--note", "other builders available"],
        &[],
    );
    assert!(out.status.success(), "{out:?}");
    assert!(!intake_closed(&conn));
    assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
}

/// 審查 #11（§9.6）：copilot `Requests` 以凍結後的 copilot job 數計（每 job 1 request），
/// 已派出但尚未收取、沒有 `job_usage` 的 job 也要計入，與 preflight 估算同口徑。
#[test]
fn m5_env_copilot_requests_count_frozen_jobs_including_unharvested() {
    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze.target_repo = ClaimFactsBuilder::new("cov-root")
        .build()
        .claim
        .repo
        .to_string();
    freeze.envelope.per_harness = account_envelope_rows();
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);
    let workflow: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
    ))
    .unwrap();
    let lane = thala_store::write::open_measurement_lane(
        &conn,
        LaneKind::Coverage,
        "Copilot request count",
        None,
        "so-1",
        unix_now(),
    )
    .unwrap();
    let claim = submit_coverage(&conn, &freeze, &workflow, &lane.lane_id, 1).unwrap();
    let route = ("copilot", "mai-code-1.1-flash", None);
    trial_job(&conn, &claim, "copilot-harvested", route, 0, "terminal");
    trial_job_with_usage_source(
        &conn,
        &claim,
        "copilot-inflight",
        route,
        0,
        "launched",
        "none",
    );
    seed_control_report(&site, unix_now());
    let views =
        thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(&conn, &site.config, unix_now())
            .unwrap();
    let copilot = views
        .iter()
        .find(|view| view.harness == HarnessKind::Copilot)
        .expect("copilot 包絡列");
    // 2 個 job ÷ 上限 100 requests = 200 basis points（舊行為只數 harvested 的 1 筆＝100）。
    assert_eq!(copilot.trial_used_basis_points, 200, "{views:?}");
}

/// NoCopilot 的 Copilot 帳號仍可用，也不能掩蓋路由 builder 全數耗盡。
#[test]
fn m5_env7_all_route_builders_exhausted_honors_no_copilot() {
    for route in [RouteVersionKind::Full, RouteVersionKind::NoCopilot] {
        let mut site = Site::new(true);
        let mut freeze = FreezeBundle::valid(&site).freeze;
        fixture_route(&mut site, &mut freeze, route);
        freeze.envelope.per_harness = account_envelope_rows();
        freeze.freeze_digest = freeze_digest(&freeze);
        install_freeze_direct(&site, &freeze);
        let conn = site_connection(&site);
        let mut exhausted = builder_accounts_exhausted();
        if route == RouteVersionKind::NoCopilot {
            exhausted.retain(|(harness, _)| *harness != HarnessKind::Copilot);
        }
        let views = envelope_observe_tick(&conn, unix_now(), &exhausted, 0, &[]).unwrap();
        assert!(views.iter().any(|view| view.account_exhausted));
        assert!(intake_closed(&conn));
        assert!(!thala_daemon::gates::dispatch_open(&conn).unwrap());
        let spans =
            thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest).unwrap();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].1, SuspensionCauseKind::ExternalExhaustion);
    }
}

/// 審查 #3b：NoCopilot 凍結（builder 只有 claude 與 pi/argon），daemon tick 與 CLI resume 走正式入口。
fn no_copilot_exhaustion_site() -> Site {
    let mut site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    fixture_route(&mut site, &mut freeze, RouteVersionKind::NoCopilot);
    freeze.envelope.per_harness = copilot_zero_limit_rows();
    if freeze.route_version == RouteVersionKind::NoCopilot {
        freeze
            .envelope
            .per_harness
            .retain(|r| r.harness != HarnessKind::Copilot);
    }
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    site
}

/// 寫入 claude 週額度快照（`rate_limit_event` 的正規化結果）；`Some(0)` 即耗盡，`Some(50)` 即已恢復。
fn insert_claude_quota(conn: &Connection, weekly_remaining_pct: Option<u8>, observed_unix: u64) {
    let quota = thala_domain::resource::SubscriptionAvailability {
        subscription: "claude-sub-1".into(),
        agent_model: AgentModel {
            harness: "claude".into(),
            model: "claude-haiku-5-5".into(),
        },
        weekly_remaining_pct,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(observed_unix),
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    thala_store::write::insert_snapshot_if_changed(
        conn,
        thala_domain::snapshot::SnapshotKind::Quota,
        SnapshotBody::Quota(quota),
        observed_unix,
    )
    .expect("insert claude quota snapshot");
}

/// Vertex（pi／profile vertex）的 job 結果。`failure` 為 None 即成功完成，會成為最新一筆並解除耗盡訊號。
fn vertex_job_result(conn: &Connection, claim: &ClaimId, name: &str, failure: Option<&str>) {
    trial_job(
        conn,
        claim,
        name,
        ("pi", "gemini-4-argon", None),
        0,
        "terminal",
    );
    // trial_job 的 profile 預留寫死 budget-cov-1；cohort 的 budget 是 budget-cohort-1（見 bind_vertex_profile）。
    bind_vertex_profile(conn, name, "budget-cohort-1");
    let job = thala_store::facts::load_jobs(conn, claim)
        .unwrap()
        .into_iter()
        .find(|job| job.r#ref.job.as_ref() == name)
        .unwrap();
    let binding = thala_domain::job::JobResultBinding {
        job: job.r#ref,
        stage_contract_digest: job.stage_contract_digest,
        input_manifest_digest: job.input.digest(),
        runtime_instance_id: format!("rt-{name}"),
        resolved_agent_model: job.agent_model,
        actual_build: None,
    };
    let outcome = if failure.is_some() {
        "failed"
    } else {
        "completed"
    };
    conn.execute(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome,
                                 failure_class, acceptance, terminal_exit)
         VALUES (?1, 1, 1, ?2, ?3, ?4, 'applied', 1)",
        params![
            name,
            serde_json::to_string(&binding).unwrap(),
            outcome,
            failure
        ],
    )
    .unwrap();
}

/// 審查 #3b：claude 與 Vertex 同時耗盡 → daemon tick 以 external_exhaustion 暫停；兩邊都恢復後 resume 成功、
/// 結束原暫停、不再開新 span，intake 與派工重新開放。
#[test]
fn m5_env3_claude_and_vertex_exhaustion_resume_after_recovery_without_new_span() {
    use thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick;
    let site = no_copilot_exhaustion_site();
    let claim = submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
    let conn = site_connection(&site);
    insert_claude_quota(&conn, Some(0), 1_000);
    vertex_job_result(
        &conn,
        &claim,
        "vertex-exhausted",
        Some("weekly_quota_exhausted"),
    );

    seed_control_report(&site, unix_now());
    let views = daemon_envelope_tick(&conn, &site.config, unix_now()).expect("exhaustion tick");
    assert!(views.iter().any(|view| view.account_exhausted), "{views:?}");
    assert!(intake_closed(&conn), "耗盡應關閉 intake");
    let spans = suspension_rows(&conn);
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].1, "external_exhaustion", "{spans:?}");
    assert!(spans[0].3.is_none(), "{spans:?}");

    insert_claude_quota(&conn, Some(50), 2_000);
    vertex_job_result(&conn, &claim, "vertex-recovered", None);
    let resumed = run_envelope_report(&site, &["envelope", "resume", "--note", "額度已恢復"], &[]);
    assert_eq!(
        resumed.status.code(),
        Some(0),
        "resume: {}",
        envelope_stderr(&resumed)
    );
    assert!(
        envelope_stdout(&resumed).contains("intake=open"),
        "{}",
        envelope_stdout(&resumed)
    );
    assert!(!intake_closed(&conn));
    assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
    let spans = suspension_rows(&conn);
    assert_eq!(spans.len(), 1, "恢復後不得再開新 span：{spans:?}");
    assert!(spans[0].3.is_some(), "原暫停必須結束：{spans:?}");
}

/// 審查 #3b：快照仍耗盡時 resume 不放行。目前實作（`resume_suspension`）會以 OK 結束原暫停，
/// 再依仍耗盡的來源續開 external_exhaustion，intake 與派工保持關閉；本測試釘住此行為（非 REFUSED，見回覆說明）。
#[test]
fn m5_env3_resume_while_both_still_exhausted_reopens_external_suspension() {
    use thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick;
    let site = no_copilot_exhaustion_site();
    let claim = submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
    let conn = site_connection(&site);
    insert_claude_quota(&conn, Some(0), 1_000);
    vertex_job_result(
        &conn,
        &claim,
        "vertex-exhausted",
        Some("weekly_quota_exhausted"),
    );
    seed_control_report(&site, unix_now());
    daemon_envelope_tick(&conn, &site.config, unix_now()).expect("exhaustion tick");
    assert!(intake_closed(&conn));

    let resumed = run_envelope_report(&site, &["envelope", "resume", "--note", "嘗試恢復"], &[]);
    assert_eq!(
        resumed.status.code(),
        Some(0),
        "resume: {}",
        envelope_stderr(&resumed)
    );
    assert!(
        envelope_stdout(&resumed).contains("intake=closed"),
        "仍耗盡時 intake 必須保持關閉：{}",
        envelope_stdout(&resumed)
    );
    assert!(intake_closed(&conn));
    assert!(!thala_daemon::gates::dispatch_open(&conn).unwrap());
    let spans = suspension_rows(&conn);
    assert_eq!(spans.len(), 2, "{spans:?}");
    let open: Vec<_> = spans.iter().filter(|row| row.3.is_none()).collect();
    assert_eq!(open.len(), 1, "{spans:?}");
    assert_eq!(open[0].1, "external_exhaustion", "{spans:?}");
}

/// 審查 #3b：只剩一邊仍耗盡時，另一個凍結 builder 仍可用，不得因 resume 而續關全域派工（m5-owner-39）。
#[test]
fn m5_env3_resume_with_one_builder_still_available_reopens_intake() {
    // true：claude 仍耗盡、Vertex 已恢復；false：Vertex 仍耗盡、claude 已恢復。
    for claude_still_exhausted in [true, false] {
        let site = no_copilot_exhaustion_site();
        let claim = submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
        let conn = site_connection(&site);
        insert_claude_quota(&conn, Some(0), 1_000);
        vertex_job_result(
            &conn,
            &claim,
            "vertex-exhausted",
            Some("weekly_quota_exhausted"),
        );
        seed_control_report(&site, unix_now());
        thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(&conn, &site.config, unix_now())
            .expect("exhaustion tick");
        assert!(intake_closed(&conn));

        if claude_still_exhausted {
            vertex_job_result(&conn, &claim, "vertex-recovered", None);
        } else {
            insert_claude_quota(&conn, Some(50), 2_000);
        }
        let resumed =
            run_envelope_report(&site, &["envelope", "resume", "--note", "另一邊可用"], &[]);
        assert_eq!(
            resumed.status.code(),
            Some(0),
            "claude_still_exhausted={claude_still_exhausted}: {}",
            envelope_stderr(&resumed)
        );
        assert!(
            envelope_stdout(&resumed).contains("intake=open"),
            "claude_still_exhausted={claude_still_exhausted}: {}",
            envelope_stdout(&resumed)
        );
        assert!(!intake_closed(&conn));
        assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
        let spans = suspension_rows(&conn);
        assert_eq!(
            spans.len(),
            1,
            "claude_still_exhausted={claude_still_exhausted}: {spans:?}"
        );
        assert!(
            spans[0].3.is_some(),
            "claude_still_exhausted={claude_still_exhausted}: {spans:?}"
        );
    }
}

/// 帳號層級耗盡的 job 結果；所有資料仍寫在隔離的測試 state。
fn account_quota_exhaustion(conn: &Connection, claim: &ClaimId, harness: &str, model: &str) {
    let name = format!("external-{harness}-quota");
    trial_job(conn, claim, &name, (harness, model, None), 0, "terminal");
    let job = thala_store::facts::load_jobs(conn, claim)
        .unwrap()
        .into_iter()
        .find(|job| job.r#ref.job.as_ref() == name)
        .unwrap();
    let binding = thala_domain::job::JobResultBinding {
        job: job.r#ref,
        stage_contract_digest: job.stage_contract_digest,
        input_manifest_digest: job.input.digest(),
        runtime_instance_id: "rt-external-quota".into(),
        resolved_agent_model: job.agent_model,
        actual_build: None,
    };
    conn.execute(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome,
                                 failure_class, acceptance, terminal_exit)
         VALUES (?1, 1, 1, ?2, 'failed', 'weekly_quota_exhausted', 'applied', 1)",
        params![name, serde_json::to_string(&binding).unwrap()],
    )
    .unwrap();
}

/// 審查 #3a：Claude 的 `weekly_quota_exhausted` 標記只採最近一次 quota 快照之後的事件。
/// `snapshot` 為 `(weekly_remaining_pct, observed_unix)`；`marker_unix` 為失敗 job 的終止時間。
fn claude_marker_exhausted(snapshot: Option<(Option<u8>, Option<u64>)>, marker_unix: i64) -> bool {
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.freeze.envelope.per_harness = vec![HarnessEnvelopeRecord {
        harness: HarnessKind::Claude,
        model: Some("claude-haiku-5-5".into()),
        profile: None,
        limit: EnvelopeLimitKind::Requests(100),
        share_basis_points: None,
    }];
    bundle.reseal();
    install_freeze_direct(&site, &bundle.freeze);
    let claim = submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
    let conn = site_connection(&site);
    if let Some((weekly_remaining_pct, observed_unix)) = snapshot {
        let quota = thala_domain::resource::SubscriptionAvailability {
            subscription: "claude-sub-1".into(),
            agent_model: AgentModel {
                harness: "claude".into(),
                model: "claude-haiku-5-5".into(),
            },
            weekly_remaining_pct,
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        };
        thala_store::write::insert_snapshot_if_changed(
            &conn,
            thala_domain::snapshot::SnapshotKind::Quota,
            thala_domain::snapshot::SnapshotBody::Quota(quota),
            1000,
        )
        .expect("insert claude quota snapshot");
    }
    account_quota_exhaustion(&conn, &claim, "claude", "claude-haiku-5-5");
    conn.execute(
        "INSERT INTO job_result_clock(job_id, attempt, terminal_unix) VALUES ('external-claude-quota', 1, ?1)",
        params![marker_unix],
    )
    .unwrap();
    thala_daemon::cli_m5::trial_envelope::detect_account_exhausted(&conn, &site.config)
        .unwrap()
        .contains(&(HarnessKind::Claude, None))
}

/// 審查 #3a：快照已顯示恢復時，較早的失敗標記以快照為準，不判耗盡。
#[test]
fn m5_env6_claude_recovered_snapshot_overrides_earlier_quota_marker() {
    assert!(!claude_marker_exhausted(Some((Some(50), Some(200))), 100));
}

/// 審查 #3a：快照之後才出現的 `weekly_quota_exhausted` 仍判耗盡。
#[test]
fn m5_env6_claude_marker_after_recovered_snapshot_still_exhausts() {
    assert!(claude_marker_exhausted(Some((Some(50), Some(200))), 300));
}

/// 審查 #3a：快照沒有觀測時間無法排序，維持既有判定（失敗標記仍計入）。
#[test]
fn m5_env6_claude_untimed_recovered_snapshot_keeps_marker_exhausting() {
    assert!(claude_marker_exhausted(Some((Some(50), None)), 100));
}

/// 審查 #1a：NoCopilot 路由下 copilot 列（上限 0）視為不適用——略過，不呼叫 `basis_points(used, 0)`
///（上限 0 會 fail-closed 錯誤）、也不關閘。Full 路由上限 0 仍為錯誤（另由本檔 / 審查處理）。
#[test]
fn m5_env_copilot_zero_limit_rejected_under_no_copilot() {
    let mut site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    fixture_route(&mut site, &mut freeze, RouteVersionKind::NoCopilot);
    // copilot 列上限 0（不適用）；加一列正常 pi 列以免整張凍結無可用觀測列。
    freeze.envelope.per_harness = vec![
        HarnessEnvelopeRecord {
            harness: HarnessKind::Pi,
            model: Some("gemini-4-argon".into()),
            profile: Some("vertex".into()),
            limit: EnvelopeLimitKind::Requests(100),
            share_basis_points: None,
        },
        HarnessEnvelopeRecord {
            harness: HarnessKind::Copilot,
            model: Some("mai-code-1.1-flash".into()),
            profile: None,
            limit: EnvelopeLimitKind::Requests(0),
            share_basis_points: None,
        },
    ];
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);
    // 未觸計帳號耗盡；copilot 上限 0 在 NoCopilot 下須被略過，observe 不得崩潰或關閘。
    assert!(envelope_observe_tick(&conn, unix_now(), &[], 0, &[]).is_err());
    assert!(intake_closed(&conn));
}

/// 凍結包絡列：與 `account_envelope_rows` 相同，但 copilot 列上限為 0。
fn copilot_zero_limit_rows() -> Vec<HarnessEnvelopeRecord> {
    let mut rows = account_envelope_rows();
    for row in &mut rows {
        if row.harness == HarnessKind::Copilot {
            row.limit = EnvelopeLimitKind::Requests(0);
        }
    }
    rows
}

/// 審查 #1b：NoCopilot 凍結（copilot 上限 0）經正式入口——daemon tick、CLI status、suspend→resume——都不得關閘，resume 必須成功。
#[test]
fn m5_env_no_copilot_zero_copilot_limit_keeps_gates_open_end_to_end() {
    use thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick;
    let mut site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    fixture_route(&mut site, &mut freeze, RouteVersionKind::NoCopilot);
    freeze.envelope.per_harness = copilot_zero_limit_rows();
    if freeze.route_version == RouteVersionKind::NoCopilot {
        freeze
            .envelope
            .per_harness
            .retain(|r| r.harness != HarnessKind::Copilot);
    }
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);

    seed_control_report(&site, unix_now());
    let views = daemon_envelope_tick(&conn, &site.config, unix_now()).expect("NoCopilot tick");
    assert!(
        views.iter().all(|view| !view.account_exhausted),
        "{views:?}"
    );
    assert!(!intake_closed(&conn));
    assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());

    let status = run_envelope_report(&site, &["envelope", "status"], &[]);
    assert_eq!(
        status.status.code(),
        Some(0),
        "status: {}",
        envelope_stderr(&status)
    );
    assert!(
        !envelope_stdout(&status).contains("condition=suspended"),
        "NoCopilot 的 copilot 上限 0 不得使 status 顯示暫停：{}",
        envelope_stdout(&status)
    );
    assert!(!intake_closed(&conn));

    let suspended = run_envelope(
        &site,
        &["envelope", "suspend", "--reason", "NoCopilot 端到端檢查"],
    );
    assert_eq!(
        suspended.status.code(),
        Some(0),
        "suspend: {}",
        envelope_stderr(&suspended)
    );
    assert!(intake_closed(&conn));

    let resumed = run_envelope_report(
        &site,
        &["envelope", "resume", "--note", "NoCopilot 恢復"],
        &[],
    );
    assert_eq!(
        resumed.status.code(),
        Some(0),
        "resume: {}",
        envelope_stderr(&resumed)
    );
    assert!(
        envelope_stdout(&resumed).contains("intake=open"),
        "NoCopilot 下 resume 應重新開放 intake：{}",
        envelope_stdout(&resumed)
    );
    assert!(!intake_closed(&conn));
    assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
}

/// 審查 #6a：NoCopilot 不得靜默丟棄 Copilot job 用量，不論凍結是否含 Copilot 列。
#[test]
fn m5_env_no_copilot_job_usage_refuses_and_closes_gates_with_or_without_row() {
    for has_copilot_row in [true, false] {
        let template = open_in_memory().unwrap();
        let repo = ClaimFactsBuilder::new("cov-root")
            .build()
            .claim
            .repo
            .to_string();
        let mut freeze = lane_freeze(&template, &repo);
        freeze.route_version = RouteVersionKind::NoCopilot;
        let conn = open_in_memory().unwrap();
        if has_copilot_row {
            freeze.envelope.per_harness.push(HarnessEnvelopeRecord {
                harness: HarnessKind::Copilot,
                model: Some("mai-code-1.1-flash".into()),
                profile: None,
                limit: EnvelopeLimitKind::Requests(0),
                share_basis_points: None,
            });
        }
        freeze.freeze_digest = freeze_digest(&freeze);
        thala_store::write::install_measurement_freeze(&conn, &freeze, 2_000).unwrap();
        let workflow = research_workflow();
        let lane = thala_store::write::open_measurement_lane(
            &conn,
            LaneKind::Coverage,
            "outside usage",
            None,
            "so-fixture",
            2001,
        )
        .unwrap();
        let claim = submit_coverage(&conn, &freeze, &workflow, &lane.lane_id, 1).unwrap();
        // 即使沒有 token，已記錄的 Copilot job 用量也不能因路由略過而消失。
        trial_job(
            &conn,
            &claim,
            "unexpected-copilot",
            ("copilot", "mai-code-1.1-flash", None),
            0,
            "terminal",
        );

        let result = envelope_observe_tick(&conn, 20_000, &[], 0, &[]);
        assert!(
            matches!(result, Err(thala_store::connection::StoreError::InvalidData(ref message)) if message.starts_with("REFUSED")),
            "has_copilot_row={has_copilot_row}: {result:?}"
        );
        assert!(intake_closed(&conn));
        assert!(!thala_daemon::gates::dispatch_open(&conn).unwrap());
        assert!(harness_observations(&conn).unwrap().is_empty());
    }
}

/// 審查 #1b 反例：Full 路由下 copilot 上限 0 仍不可觀測，daemon tick 必須關閘，不得因 NoCopilot 的略過規則外溢。
#[test]
fn m5_env_full_route_zero_copilot_limit_still_closes_gates() {
    use thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick;
    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze.route_version = RouteVersionKind::Full;
    freeze.envelope.per_harness = copilot_zero_limit_rows();
    if freeze.route_version == RouteVersionKind::NoCopilot {
        freeze
            .envelope
            .per_harness
            .retain(|r| r.harness != HarnessKind::Copilot);
    }
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);

    let result = daemon_envelope_tick(&conn, &site.config, unix_now());
    assert!(result.is_err(), "Full 路由上限 0 應判錯：{result:?}");
    assert!(intake_closed(&conn));
    assert!(!thala_daemon::gates::dispatch_open(&conn).unwrap());
}

/// F-ENV7 反例（審查 #8）：略過任一不可觀測的試跑 token 用量會假報 Within。
#[test]
fn m5_env7_unobservable_trial_token_usage_refuses_and_closes_gates() {
    for metering in ["pi", "claude-model", "claude-shared"] {
        let site = Site::new(true);
        let mut freeze = FreezeBundle::valid(&site).freeze;
        let route = if metering == "pi" {
            ("pi", "gemini-4-argon", None)
        } else {
            freeze = claude_weekly_freeze(freeze, 6_000, Some(4));
            if metering == "claude-shared" {
                freeze.envelope.per_harness[0].model = None;
                freeze.freeze_digest = freeze_digest(&freeze);
            }
            ("claude", "claude-haiku-5-5", None)
        };
        freeze.envelope.tokens_per_job_p90 = Some(0);
        freeze.envelope.tokens_per_job_p90_by_route = Some(BTreeMap::from([(
            format!("{}:{}", route.0, route.1),
            json!(0),
        )]));
        freeze.freeze_digest = freeze_digest(&freeze);
        install_freeze_direct(&site, &freeze);
        let claim = submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
        let conn = site_connection(&site);
        // 可觀測的零用量仍有效；此 job 保持在跑，關閉派工不得取消它。
        trial_job(&conn, &claim, "known", route, 0, "launched");
        if metering == "pi" {
            bind_vertex_profile(&conn, "known", "budget-cohort-1");
        }
        let views = envelope_observe_tick(&conn, 20_000, &[], 0, &[]).unwrap();
        assert_eq!(views[0].condition, EnvelopeCondition::Within);
        assert_eq!(views[0].trial_used_basis_points, 0);
        assert!(!intake_closed(&conn));
        let before = harness_observations(&conn).unwrap();

        trial_job_with_usage_source(
            &conn,
            &claim,
            "unknown",
            route,
            0,
            "terminal",
            "unobservable",
        );
        if metering == "pi" {
            bind_vertex_profile(&conn, "unknown", "budget-cohort-1");
        }
        for now in [20_100, 20_400] {
            let result = envelope_observe_tick(&conn, now, &[], 0, &[]);
            assert!(
                matches!(&result, Err(thala_store::connection::StoreError::InvalidData(message))
                    if message.starts_with("REFUSED") && message.contains("不可觀測")),
                "{metering} 不得把未知用量當成零：{result:?}"
            );
            assert!(intake_closed(&conn), "{metering} 必須關閉 intake");
            let gates = thala_store::facts::load_dispatch_gates(&conn).unwrap();
            assert!(!thala_domain::release::launch_allowed(&gates));
            assert_eq!(
                harness_observations(&conn).unwrap(),
                before,
                "{metering} 拒絕時不得寫入低估的觀測列"
            );
        }
        let cancelled: i64 = conn
            .query_row("SELECT COUNT(*) FROM job_cancel_requests", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(cancelled, 0, "{metering} 不得取消已派出的 job");
    }
}

/// WP18 B-3 反例（§9.6(4)(c)）：凍結包即使有有效的 route p90 或全域 p90，
/// 試跑臂不可觀測用量仍須拒絕並關閉 IntakeClosed／Drain，不得以 p90 估算放行，也不寫低估觀測列。
#[test]
fn m5_env7_unobservable_trial_usage_refuses_even_with_valid_p90() {
    for (route_t, global_t) in [(2_001_u64, Some(80)), (0, Some(1_001))] {
        let site = Site::new(true);
        let mut freeze = FreezeBundle::valid(&site).freeze;
        freeze.envelope.tokens_per_job_p90 = global_t;
        freeze.envelope.tokens_per_job_p90_by_route = Some(BTreeMap::from([(
            "pi:gemini-4-argon".into(),
            json!(route_t),
        )]));
        freeze.freeze_digest = freeze_digest(&freeze);
        install_freeze_direct(&site, &freeze);
        let claim = submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
        let conn = site_connection(&site);
        let before = harness_observations(&conn).unwrap();
        trial_job_with_usage_source(
            &conn,
            &claim,
            "unknown",
            ("pi", "gemini-4-argon", None),
            0,
            "terminal",
            "unobservable",
        );
        bind_vertex_profile(&conn, "unknown", "budget-cohort-1");

        let result = envelope_observe_tick(&conn, 20_100, &[], 0, &[]);
        assert!(
            matches!(&result, Err(thala_store::connection::StoreError::InvalidData(message))
                if message.starts_with("REFUSED") && message.contains("不可觀測")),
            "route_t={route_t} 有效 p90 不得放行不可觀測用量：{result:?}"
        );
        assert!(intake_closed(&conn), "route_t={route_t} 必須關閉 intake");
        let gates = thala_store::facts::load_dispatch_gates(&conn).unwrap();
        assert!(!thala_domain::release::launch_allowed(&gates));
        assert_eq!(
            harness_observations(&conn).unwrap(),
            before,
            "route_t={route_t} 拒絕時不得寫入低估的觀測列"
        );
    }
}

/// F-ENV3／F-ENV7 反例（審查 #8）：resume 不得以未知用量結束暫停、重開閘門。
#[test]
fn m5_env3_resume_refuses_unobservable_trial_usage_and_keeps_suspension() {
    let site = Site::new(true);
    install_freeze_direct(&site, &FreezeBundle::valid(&site).freeze);
    let claim = submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
    {
        let conn = site_connection(&site);
        trial_job_with_usage_source(
            &conn,
            &claim,
            "unknown",
            ("pi", "gemini-4-argon", None),
            0,
            "terminal",
            "unobservable",
        );
        bind_vertex_profile(&conn, "unknown", "budget-cohort-1");
    }
    let suspended = run_envelope(&site, &["envelope", "suspend", "--reason", "檢查未知用量"]);
    assert_eq!(suspended.status.code(), Some(0), "{suspended:?}");
    let before = suspension_rows(&site_connection(&site));

    for _ in 0..2 {
        let resumed =
            run_envelope_report(&site, &["envelope", "resume", "--note", "嘗試恢復"], &[]);
        assert_eq!(
            resumed.status.code(),
            Some(3),
            "不可觀測用量必須 REFUSED：{resumed:?}"
        );
        assert!(
            envelope_stderr(&resumed).contains("不可觀測"),
            "{resumed:?}"
        );
        let conn = site_connection(&site);
        assert!(intake_closed(&conn));
        let gates = thala_store::facts::load_dispatch_gates(&conn).unwrap();
        assert!(!thala_domain::release::launch_allowed(&gates));
        assert_eq!(suspension_rows(&conn), before, "拒絕時原暫停必須保持未結束");
        assert!(harness_observations(&conn).unwrap().is_empty());
    }
}

/// 審查 #2 反例：開放狀態（intake 與派工皆開）下，對照臂樣本不可觀測或無法對到唯一列，
/// 必須先關閉 intake 與派工才回錯誤；不得在無法核算共池用量時繼續派工（I-ENV、§9.6 第 4 點）。
#[test]
fn m5_env2_open_control_sample_unobservable_or_unattributable_closes_gates() {
    let mut unobservable = control_sample(ArmKind::DirectSubagent, 1_000);
    unobservable.usage_source = UsageSourceKind::Unobservable;
    let mut unattributable = control_sample(ArmKind::DirectSubagent, 1_000);
    unattributable.agent_model = AgentModel {
        harness: "copilot".into(),
        model: "mai-code-1.1-flash".into(),
    };
    for (case, sample) in [
        ("unobservable", unobservable),
        ("unattributable", unattributable),
    ] {
        let (conn, _freeze, _claim) = envelope_site();
        assert!(!intake_closed(&conn), "{case}：前置條件為開放");
        assert!(
            thala_daemon::gates::dispatch_open(&conn).unwrap(),
            "{case}：前置條件為開放"
        );
        let result = envelope_observe_tick(&conn, 20_000, &[], 0, &[sample]);
        assert!(result.is_err(), "{case} 必須拒絕：{result:?}");
        assert!(intake_closed(&conn), "{case} 必須關閉 intake");
        assert!(
            !thala_daemon::gates::dispatch_open(&conn).unwrap(),
            "{case} 必須關閉派工"
        );
        assert!(
            harness_observations(&conn).unwrap().is_empty(),
            "{case} 拒絕時不得寫觀測列"
        );
    }
}

/// 審查 #2 反例：壞的 host 樣本由 `envelope status --control-group` 拒絕；
/// daemon 本身不讀取 host 目錄，未收到回報時只在安裝寬限結束後 fail-closed。
/// 既有損毀測試只覆蓋暫停中的 resume；這裡補開放狀態。
#[cfg(unix)]
#[test]
fn m5_env2_open_control_group_read_or_parse_failure_closes_gates() {
    use thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick;
    for fault in ["corrupt", "unobservable", "dangling"] {
        let site = Site::new(true);
        install_freeze_direct(&site, &FreezeBundle::valid(&site).freeze);
        let dir = site.runtime.root.path().join("control-group");
        write_control_group_fault(&dir, fault);
        {
            let conn = site_connection(&site);
            assert!(!intake_closed(&conn), "{fault}：前置條件為開放");
            let (_, installed_unix) = thala_store::facts::load_active_measurement_freeze(&conn)
                .unwrap()
                .expect("測試凍結已安裝");
            let result = daemon_envelope_tick(&conn, &site.config, installed_unix + 1_201);
            assert!(
                result.is_err(),
                "{fault} 無回報逾期後 daemon 必須拒絕：{result:?}"
            );
            assert!(intake_closed(&conn), "{fault} daemon tick 必須關閉 intake");
            assert!(
                !thala_daemon::gates::dispatch_open(&conn).unwrap(),
                "{fault} daemon tick 必須關閉派工"
            );
        }

        let site = Site::new(true);
        install_freeze_direct(&site, &FreezeBundle::valid(&site).freeze);
        let dir = site.runtime.root.path().join("control-group");
        write_control_group_fault(&dir, fault);
        let output = run_envelope(
            &site,
            &[
                "envelope",
                "status",
                "--control-group",
                dir.to_str().expect("utf-8 control dir"),
            ],
        );
        assert_eq!(
            output.status.code(),
            Some(3),
            "{fault} status 必須 REFUSED：{}",
            envelope_stderr(&output)
        );
        let conn = site_connection(&site);
        assert!(intake_closed(&conn), "{fault} status 必須關閉 intake");
        assert!(
            !thala_daemon::gates::dispatch_open(&conn).unwrap(),
            "{fault} status 必須關閉派工"
        );
    }
}

#[cfg(unix)]
fn write_control_group_fault(dir: &Path, fault: &str) {
    fs::create_dir_all(dir).expect("control-group dir");
    match fault {
        "corrupt" => fs::write(dir.join("corrupt.json"), b"{bad json").expect("write corrupt"),
        "unobservable" => {
            let mut sample = control_sample(ArmKind::DirectSubagent, 5_000_000);
            sample.usage_source = UsageSourceKind::Unobservable;
            write_control_sample(dir, "unobservable.json", &sample);
        }
        "dangling" => {
            std::os::unix::fs::symlink(dir.join("missing-target.json"), dir.join("dangling.json"))
                .expect("symlink dangling sample")
        }
        other => panic!("unknown fault {other}"),
    }
}

// ---- WP4-11：envelope status／suspend／resume、對照臂共池、wall time 簽註（§9.6、§5.6、§4.14）----

/// `trial envelope …`（`args` 不含 `trial`）。連線須已釋放，避免與 CLI 搶寫鎖。
fn run_envelope(site: &Site, args: &[&str]) -> Output {
    let mut full = vec!["trial"];
    full.extend_from_slice(args);
    common::cli::run(&site.runtime, &site.config, &full).expect("run thala trial envelope")
}

fn envelope_stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn envelope_stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// 真 CLI 的 stdin 回報；不讀測試目錄或使用者設定。
fn run_envelope_stdin(site: &Site, args: &[&str], input: &str) -> Output {
    let config_path = common::cli::write_config(&site.runtime, &site.config).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
    command
        .arg("--config")
        .arg(config_path)
        .arg("trial")
        .args(args)
        .env_clear()
        .envs(&site.config.inherited_env)
        .env("HOME", &site.config.paths.credential_source_home)
        .env("USERPROFILE", &site.config.paths.credential_source_home)
        .current_dir(site.runtime.root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let written = child.stdin.take().unwrap().write_all(input.as_bytes());
    if let Err(error) = written {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    child.wait_with_output().unwrap()
}

fn seed_control_report(site: &Site, now: u64) {
    let mut conn = site_connection(site);
    thala_store::write::record_control_group_report(&mut conn, 0, EnvelopeCondition::Within, now)
        .unwrap();
}

fn run_envelope_report(site: &Site, args: &[&str], samples: &[ControlSampleRecord]) -> Output {
    let mut args = args.to_vec();
    args.push("--control-group-stdin");
    run_envelope_stdin(site, &args, &serde_json::to_string(samples).unwrap())
}

/// 只替代 Docker 傳輸，stdin 仍由真實 host watch 交給候選 CLI 與隔離 state。
#[cfg(unix)]
fn run_host_watch_sample(site: &Site) -> Output {
    use std::os::unix::fs::PermissionsExt;

    let root = site.runtime.root.path();
    let bin = root.join("watch-bin");
    fs::create_dir_all(&bin).unwrap();
    let docker = bin.join("docker");
    fs::write(
        &docker,
        r#"#!/usr/bin/env bash
if [[ "$1" != exec ]]; then exit 0; fi
while (($#)) && [[ "$1" != thala ]]; do shift; done
[[ "${1:-}" == thala ]] || exit 1
shift
"${THALA_BIN:?}" --config "${THALA_WATCH_CONFIG:?}" "$@"
status=$?
exit $((100 + status))
"#,
    )
    .unwrap();
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
    let config = common::cli::write_config(&site.runtime, &site.config).unwrap();
    Command::new("bash")
        .args([
            "-c",
            r#"set -euo pipefail
source "$1"
thala_ctl_exec() { :; }
thala_ctl_m5_min_disk() { printf '%s\n' 214748364800; }
thala_ctl_m5_watch_sample
"#,
            "watch-test",
        ])
        .arg(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../scripts/container/thala-ctl.d/m5.sh"),
        )
        .current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("THALA_HOST_ROOT", root)
        .env("THALA_BIN", env!("CARGO_BIN_EXE_thala"))
        .env("THALA_WATCH_CONFIG", config)
        .output()
        .unwrap()
}

/// F-ENV4／審查 #7b：每輪重讀 host 樣本，越線即使未到觀測寫列間隔也必須暫停。
#[cfg(unix)]
#[test]
fn m5_env4_host_watch_control_usage_triggers_suspend() {
    let site = Site::new(true);
    install_freeze_direct(&site, &pi_only_freeze(&site));
    let dir = site.runtime.root.path().join("docs/m5-exit/control-group");
    fs::create_dir_all(&dir).unwrap();
    let sample_path = dir.join("pair.json");
    for tokens in [8_000_000, 10_000_000] {
        fs::write(
            &sample_path,
            serde_json::to_vec(&control_sample(ArmKind::DirectSubagent, tokens)).unwrap(),
        )
        .unwrap();
        let output = run_host_watch_sample(&site);
        assert!(output.status.success(), "{output:?}");
        let conn = site_connection(&site);
        let reports: Vec<(u32, String)> = conn
            .prepare("SELECT trial_used_basis_points, condition FROM envelope_observations WHERE harness='control_group' ORDER BY rowid")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        if tokens == 8_000_000 {
            assert_eq!(reports, [(8_000, "warn".into())]);
            assert!(!intake_closed(&conn));
            assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
        } else {
            assert_eq!(
                reports,
                [(8_000, "warn".into()), (10_000, "suspended".into())]
            );
            assert!(intake_closed(&conn));
            assert!(!thala_daemon::gates::dispatch_open(&conn).unwrap());
            let spans = suspension_rows(&conn);
            assert_eq!(spans.len(), 1, "{spans:?}");
            assert_eq!(spans[0].1, "envelope_trial_usage");
            assert!(spans[0].3.is_none());
        }
    }
}

/// F-ENV5／審查 #7b：host 停止回報後，daemon 的包絡列不能延後 1200 秒期限。
#[cfg(unix)]
#[test]
fn m5_env5_host_watch_report_expires_after_1200_seconds() {
    let site = Site::new(true);
    install_freeze_direct(&site, &pi_only_freeze(&site));
    fs::create_dir_all(site.runtime.root.path().join("docs/m5-exit/control-group")).unwrap();
    let output = run_host_watch_sample(&site);
    assert!(output.status.success(), "{output:?}");
    let conn = site_connection(&site);
    let reported = thala_store::facts::latest_control_group_report_unix(&conn)
        .unwrap()
        .expect("watch 必須成功回報，即使尚無對照臂樣本");
    let tick =
        |now| thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(&conn, &site.config, now);
    for elapsed in [300, 600, 900, 1_200] {
        tick(reported + elapsed).unwrap();
        assert!(!intake_closed(&conn));
        assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
    }
    assert!(tick(reported + 1_201).is_err());
    assert!(intake_closed(&conn));
    assert!(!thala_daemon::gates::dispatch_open(&conn).unwrap());
    assert_eq!(
        thala_store::facts::latest_control_group_report_unix(&conn).unwrap(),
        Some(reported)
    );
}

/// G5：安裝後第一個 daemon tick 尚未收到 host 對照臂回報時，1200 秒寬限不可關閘。
#[test]
fn m5_g5_first_daemon_tick_after_install_allows_control_report_grace() {
    let site = Site::new(true);
    let freeze = pi_only_freeze(&site);
    let installed_unix = 1_800_000_000;
    let conn = site_connection(&site);
    thala_store::write::install_measurement_freeze(&conn, &freeze, installed_unix).unwrap();

    thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(&conn, &site.config, installed_unix)
        .expect("install 後第一個 tick 應在對照臂回報寬限內");

    assert_eq!(
        thala_store::facts::latest_control_group_report_unix(&conn).unwrap(),
        None,
        "daemon tick 不得偽造或刷新 host 對照臂回報"
    );
    assert!(!intake_closed(&conn));
    assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
}

/// G5：缺少對照臂回報至 1200 秒仍維持開閘；超過寬限才 fail-closed。
#[test]
fn m5_g5_missing_control_report_within_grace_then_expires() {
    let site = Site::new(true);
    let freeze = pi_only_freeze(&site);
    let installed_unix = 1_800_000_100;
    let conn = site_connection(&site);
    thala_store::write::install_measurement_freeze(&conn, &freeze, installed_unix).unwrap();

    for elapsed in [1, 600, 1_200] {
        thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(
            &conn,
            &site.config,
            installed_unix + elapsed,
        )
        .expect("1200 秒寬限內沒有對照回報不應 fail-closed");
        assert!(!intake_closed(&conn), "elapsed={elapsed}");
        assert!(
            thala_daemon::gates::dispatch_open(&conn).unwrap(),
            "elapsed={elapsed}"
        );
    }

    assert!(thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(
        &conn,
        &site.config,
        installed_unix + 1_201,
    )
    .is_err());
    assert!(intake_closed(&conn));
    assert!(!thala_daemon::gates::dispatch_open(&conn).unwrap());
}

/// G5：寬限過期後即使收到回報，daemon tick 也不能自動重開 fail-closed 閘門。
#[test]
fn m5_g5_late_control_report_does_not_automatically_reopen_gates() {
    let site = Site::new(true);
    let freeze = pi_only_freeze(&site);
    let installed_unix = 1_800_000_200;
    let mut conn = site_connection(&site);
    thala_store::write::install_measurement_freeze(&conn, &freeze, installed_unix).unwrap();

    assert!(thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(
        &conn,
        &site.config,
        installed_unix + 1_201,
    )
    .is_err());
    assert!(intake_closed(&conn));
    assert!(!thala_daemon::gates::dispatch_open(&conn).unwrap());

    thala_store::write::record_control_group_report(
        &mut conn,
        0,
        EnvelopeCondition::Within,
        installed_unix + 1_202,
    )
    .unwrap();
    thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(
        &conn,
        &site.config,
        installed_unix + 1_202,
    )
    .expect("收到新回報後觀測可恢復，但閘門需人工 resume 才能重開");

    assert!(intake_closed(&conn));
    assert!(!thala_daemon::gates::dispatch_open(&conn).unwrap());
}

/// harness 觀測的讀取端先略過保留列，才還原 HarnessKind。
fn harness_observations(
    conn: &Connection,
) -> Result<Vec<thala_domain::trial::EnvelopeUsageView>, thala_store::connection::StoreError> {
    let mut stmt = conn.prepare(
        "SELECT harness, profile, model, trial_used_basis_points, account_exhausted, condition, observed_unix
         FROM envelope_observations WHERE harness <> 'control_group' ORDER BY observed_unix, observation_id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(json!({
            "harness": row.get::<_, String>(0)?,
            "profile": row.get::<_, Option<String>>(1)?,
            "model": row.get::<_, Option<String>>(2)?,
            "trial_used_basis_points": row.get::<_, u32>(3)?,
            "account_exhausted": row.get::<_, bool>(4)?,
            "condition": row.get::<_, String>(5)?,
            "observed_unix": row.get::<_, u64>(6)?,
        }))
    })?;
    rows.map(|row| Ok(serde_json::from_value(row?)?)).collect()
}

#[test]
fn m5_env5_control_group_1200_second_deadline_is_not_refreshed_by_daemon_rows() {
    let site = Site::new(true);
    install_freeze_direct(&site, &FreezeBundle::valid(&site).freeze);
    let reported = run_envelope_report(&site, &["envelope", "status"], &[]);
    assert!(reported.status.success(), "{reported:?}");
    let conn = site_connection(&site);
    let t0: u64 = conn
        .query_row(
            "SELECT observed_unix FROM envelope_observations WHERE harness='control_group'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    for elapsed in [300, 600, 900, 1_200] {
        thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(
            &conn,
            &site.config,
            t0 + elapsed,
        )
        .expect("1200 秒邊界仍有效，daemon 每 300 秒寫列");
    }
    assert_eq!(harness_observations(&conn).unwrap().len(), 20);
    let expired =
        thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(&conn, &site.config, t0 + 1_201);
    assert!(expired.is_err(), "daemon 列不能掩蓋逾期：{expired:?}");
    assert!(intake_closed(&conn));
    assert!(!thala_daemon::gates::dispatch_open(&conn).unwrap());
    assert_eq!(
        thala_store::facts::latest_control_group_report_unix(&conn).unwrap(),
        Some(t0)
    );
}

#[test]
fn m5_env4_control_group_report_persists_usage_condition_and_witness() {
    let site = Site::new(true);
    install_freeze_direct(&site, &FreezeBundle::valid(&site).freeze);
    let output = run_envelope_report(
        &site,
        &["envelope", "status"],
        &[control_sample(ArmKind::DirectSubagent, 8_000_000)],
    );
    assert!(output.status.success(), "{output:?}");
    let conn = site_connection(&site);
    let (bp, condition): (u32, String) = conn.query_row(
        "SELECT trial_used_basis_points, condition FROM envelope_observations WHERE harness='control_group'",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!((bp, condition.as_str()), (8_000, "warn"));
    let witness = thala_store::facts::load_state_witness(&conn)
        .unwrap()
        .into_iter()
        .find(|witness| witness.table == "envelope_observations")
        .unwrap();
    let count: u64 = conn
        .query_row("SELECT count(*) FROM envelope_observations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(witness.expected_rows, count);
}

/// WP6-20：只用既有 dispatch API 建立配對臂的持久預留，不以設定或樣本自述代替。
fn wp6_pair_reservation(site: &Site, claim: &ClaimId, harness: &str, amount: u64) {
    use thala_domain::budget::{LedgerEntry, LedgerKind};
    use thala_domain::ids::{LedgerEntryId, ReservationId, StageId};
    use thala_domain::job::{InputManifest, Job, JobState, Shell};
    use thala_domain::persona::Persona;
    let conn = site_connection(site);
    let (freeze, _) = thala_store::facts::load_active_measurement_freeze(&conn)
        .unwrap()
        .unwrap();
    thala_store::write::insert_snapshot(
        &conn,
        &thala_domain::snapshot::Snapshot::new(
            thala_domain::snapshot::SnapshotKind::GitTargetTip,
            thala_domain::ids::Seq(0),
            SnapshotBody::GitTargetTip(thala_domain::ship_candidate::TargetTip {
                repo: freeze.target_repo.into(),
                branch: freeze.trial_branch.into(),
                commit: CommitId::from(freeze.base_commit),
            }),
        )
        .unwrap(),
    )
    .unwrap();
    let skills = thala_domain::skill::SkillListSnapshot {
        entries: Vec::new(),
        scanned_seq: thala_domain::ids::Seq(0),
        source: None,
    };
    thala_store::write::insert_snapshot(
        &conn,
        &thala_domain::snapshot::Snapshot::new(
            thala_domain::snapshot::SnapshotKind::SkillList,
            thala_domain::ids::Seq(0),
            SnapshotBody::SkillList(skills.clone()),
        )
        .unwrap(),
    )
    .unwrap();
    let model = AgentModel {
        harness: harness.into(),
        model: match harness {
            "pi" => "gemini-4-argon",
            "copilot" => "mai-code-1.1-flash",
            _ => "claude-haiku-5-5",
        }
        .into(),
    };
    let job = Job {
        r#ref: JobRef {
            job: JobId::from(format!("wp6-{claim}")),
            attempt: 1,
        },
        claim: claim.clone(),
        stage: StageId::from("build"),
        persona: Persona::Builder,
        agent_model: model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: Digest::of("wp6-stage"),
        input: InputManifest {
            child_inputs: Default::default(),
            skill_list_digest: skills.list_digest(),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
        },
        reservation: ReservationId::from(format!("wp6-res-{claim}")),
        generation: 0,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let entry = |kind, suffix| LedgerEntry {
        id: LedgerEntryId::from(format!("wp6-{claim}-{suffix}")),
        budget: BudgetId::from(format!("budget-{claim}")),
        reservation: job.reservation.clone(),
        kind,
        amount: Units(1),
        job: None,
        settlement_key: None,
        seq: thala_domain::ids::Seq(0),
    };
    if harness == "pi" {
        thala_store::write::insert_budget(
            &conn,
            &Budget::new(
                BudgetId::from("api:pi:vertex:v1"),
                BudgetScope::Api,
                BudgetOwner::Api {
                    provider: "pi:vertex".into(),
                },
                Units(20_000),
            )
            .unwrap(),
        )
        .unwrap();
    }
    let record = thala_store::write::DispatchRecord {
        estimate: entry(LedgerKind::Estimate, "estimate"),
        reserve: entry(LedgerKind::Reserve, "reserve"),
        job,
    };
    let outcome = thala_store::write::dispatch_job_with_reservations_and_trace(
        &conn,
        &record,
        8,
        unix_now(),
        (harness == "pi").then_some("vertex"),
        (harness == "pi").then_some(Units(amount)),
        None,
        &BTreeMap::from([(Persona::Builder, u8::try_from(amount.min(100)).unwrap())]),
        None,
        None,
        &BTreeMap::from([(
            model,
            thala_domain::measurement::ProviderClassKind::Classified(match harness {
                "pi" => thala_domain::trial::ProviderKind::GoogleVertex,
                "copilot" => thala_domain::trial::ProviderKind::Copilot,
                _ => thala_domain::trial::ProviderKind::Anthropic,
            }),
        )]),
    )
    .unwrap();
    assert_eq!(outcome, thala_store::write::DispatchOutcome::Dispatched);
}

/// F-BM3／F-BM8／F-ENV4：Unobservable 的自述 token 不可信；配對 issue 的預留上限進同一池。
#[test]
fn m5_bm3_bm8_env4_unobservable_control_uses_paired_reservation() {
    let site = Site::new(true);
    let freeze = pi_only_freeze(&site);
    install_freeze_direct(&site, &freeze);
    let claim = submit_cohort(&site, 1, &full_registry(&site)).unwrap();
    wp6_pair_reservation(&site, &claim, "pi", 5_000);
    let mut sample = control_sample(ArmKind::DirectSubagent, u64::MAX);
    sample.usage_source = UsageSourceKind::Unobservable;
    let output = run_envelope_report(&site, &["envelope", "status"], &[sample.clone()]);
    assert!(output.status.success(), "{output:?}");
    let stdout = envelope_stdout(&output);
    assert!(stdout.contains("arm=control used=5000"), "{stdout}");
    assert!(stdout.contains("estimated_jobs=1"), "{stdout}");
    #[cfg(unix)]
    {
        // owner 置於 host 的樣本由既有 watch stdin 入口送入同一池。
        write_control_sample(
            &site.runtime.root.path().join("docs/m5-exit/control-group"),
            "pair.json",
            &sample,
        );
        let watched = run_host_watch_sample(&site);
        assert!(watched.status.success(), "{watched:?}");
    }
    // 6,000 + 5,000 > 10,000；另開池的退化版本只會看到 60%／50%。
    let conn = site_connection(&site);
    let views =
        envelope_observe_tick(&conn, unix_now() + 1, &[], 6_000, &[sample.clone()]).unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].trial_used_basis_points, 11_000);
    assert_eq!(views[0].condition, EnvelopeCondition::Suspended);
    // 配對 issue 不同，不能借用同模型其他 issue 的預留。
    sample.pair.issue = "2".into();
    assert!(envelope_observe_tick(&conn, unix_now() + 2, &[], 0, &[sample]).is_err());
}

/// F-BM3：Claude 的持久週額度預留，配合該模型凍結換算值；不得取 claim 的 job_units 當 token。
#[test]
fn m5_bm3_unobservable_claude_control_uses_subscription_reservation() {
    let site = Site::new(true);
    let mut freeze = pi_only_freeze(&site);
    freeze.envelope.per_harness = vec![HarnessEnvelopeRecord {
        harness: HarnessKind::Claude,
        model: None,
        profile: None,
        limit: EnvelopeLimitKind::WeeklyQuotaBasisPoints(1_000),
        share_basis_points: None,
    }];
    let model = AgentModel {
        harness: "claude".into(),
        model: "claude-haiku-5-5".into(),
    };
    freeze
        .envelope
        .claude_kilo_tokens_per_basis_point
        .insert(model.clone(), 7);
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let claim = submit_cohort(&site, 1, &full_registry(&site)).unwrap();
    wp6_pair_reservation(&site, &claim, "claude", 5);
    let mut sample = control_sample(ArmKind::DirectSubagent, 0);
    sample.agent_model = model;
    sample.usage_source = UsageSourceKind::Unobservable;
    let output = run_envelope_report(&site, &["envelope", "status"], &[sample]);
    assert!(output.status.success(), "{output:?}");
    let stdout = envelope_stdout(&output);
    assert!(stdout.contains("used_bp=5000"), "{stdout}");
    assert!(stdout.contains("arm=control used=500"), "{stdout}");
    assert!(stdout.contains("estimated_jobs=1"), "{stdout}");
}

#[test]
fn m5_bm3_unobservable_copilot_control_uses_reserved_request_not_sample_counter() {
    let site = Site::new(true);
    let mut freeze = pi_only_freeze(&site);
    freeze.envelope.per_harness = vec![HarnessEnvelopeRecord {
        harness: HarnessKind::Copilot,
        model: None,
        profile: None,
        limit: EnvelopeLimitKind::Requests(10),
        share_basis_points: None,
    }];
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let claim = submit_cohort(&site, 1, &full_registry(&site)).unwrap();
    wp6_pair_reservation(&site, &claim, "copilot", 5);
    let mut sample = control_sample(ArmKind::DirectSubagent, 0);
    sample.agent_model = AgentModel {
        harness: "copilot".into(),
        model: "mai-code-1.1-flash".into(),
    };
    sample.usage_source = UsageSourceKind::Unobservable;
    sample.requests = u64::MAX;
    let output = run_envelope_report(&site, &["envelope", "status"], &[sample]);
    assert!(output.status.success(), "{output:?}");
    let stdout = envelope_stdout(&output);
    assert!(stdout.contains("used_bp=2000"), "{stdout}");
    assert!(stdout.contains("arm=thala used=1"), "{stdout}");
    assert!(stdout.contains("arm=control used=1"), "{stdout}");
    assert!(stdout.contains("estimated_jobs=1"), "{stdout}");
}

#[test]
fn m5_env2_control_group_invalid_stdin_does_not_refresh_report() {
    for input in ["{bad", "{}", "null"] {
        let site = Site::new(true);
        install_freeze_direct(&site, &FreezeBundle::valid(&site).freeze);
        let output = run_envelope_stdin(
            &site,
            &["envelope", "status", "--control-group-stdin"],
            input,
        );
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let conn = site_connection(&site);
        assert_eq!(
            thala_store::facts::latest_control_group_report_unix(&conn).unwrap(),
            None
        );
        assert!(intake_closed(&conn));
    }
    let site = Site::new(true);
    install_freeze_direct(&site, &FreezeBundle::valid(&site).freeze);
    let mut sample = control_sample(ArmKind::DirectSubagent, 1_000);
    sample.usage_source = UsageSourceKind::Unobservable;
    let output = run_envelope_report(&site, &["envelope", "status"], &[sample]);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(
        thala_store::facts::latest_control_group_report_unix(&site_connection(&site)).unwrap(),
        None
    );
}

#[test]
fn m5_env5_control_group_store_report_is_atomic_and_scoped_to_active_freeze() {
    let site = Site::new(true);
    let mut conn = site_connection(&site);
    thala_store::write::record_control_group_report(
        &mut conn,
        100,
        EnvelopeCondition::Within,
        20_000,
    )
    .unwrap();
    assert_eq!(
        thala_store::facts::latest_control_group_report_unix(&conn).unwrap(),
        None
    );
    drop(conn);
    install_freeze_direct(&site, &FreezeBundle::valid(&site).freeze);
    let mut conn = site_connection(&site);
    assert_eq!(
        thala_store::facts::latest_control_group_report_unix(&conn).unwrap(),
        None,
        "舊凍結前的回報不能沿用"
    );
    let before = resume_seq(&conn);
    conn.execute_batch("CREATE TRIGGER report_fault BEFORE INSERT ON envelope_observations WHEN NEW.harness='control_group' BEGIN SELECT RAISE(ABORT, 'fault'); END;").unwrap();
    assert!(thala_store::write::record_control_group_report(
        &mut conn,
        100,
        EnvelopeCondition::Within,
        20_001
    )
    .is_err());
    assert_eq!(resume_seq(&conn), before);
    assert_eq!(
        thala_store::facts::latest_control_group_report_unix(&conn).unwrap(),
        None
    );
    conn.execute_batch("DROP TRIGGER report_fault").unwrap();
    thala_store::write::record_control_group_report(
        &mut conn,
        100,
        EnvelopeCondition::Within,
        20_002,
    )
    .unwrap();
    assert_eq!(
        thala_store::facts::latest_control_group_report_unix(&conn).unwrap(),
        Some(20_002)
    );
}

#[test]
fn m5_env2_control_group_stdin_required_and_resume_reopens_gates() {
    let site = Site::new(true);
    install_freeze_direct(&site, &FreezeBundle::valid(&site).freeze);
    // 預設目錄存在也不能代替 stdin 回報。
    write_control_sample(
        &site.runtime.root.path().join("control-group"),
        "direct.json",
        &control_sample(ArmKind::DirectSubagent, 11_000_000),
    );
    let missing = run_envelope(&site, &["envelope", "status"]);
    assert!(
        missing.status.success(),
        "安裝寬限內 status 無需等待首報：{missing:?}"
    );
    assert!(!intake_closed(&site_connection(&site)));

    assert!(
        run_envelope(&site, &["envelope", "suspend", "--reason", "回報中斷"])
            .status
            .success()
    );
    let missing = run_envelope(&site, &["envelope", "resume", "--note", "缺 stdin"]);
    assert_eq!(missing.status.code(), Some(3), "{missing:?}");
    let reported = run_envelope_stdin(
        &site,
        &[
            "envelope",
            "resume",
            "--note",
            "已回報",
            "--control-group-stdin",
        ],
        "[]",
    );
    assert!(reported.status.success(), "{reported:?}");
    assert!(!intake_closed(&site_connection(&site)));
    let conn = site_connection(&site);
    let reports: i64 = conn.query_row(
        "SELECT count(*) FROM envelope_observations WHERE harness='control_group' AND profile IS NULL AND model IS NULL",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(reports, 1);
    assert_eq!(
        harness_observations(&conn).unwrap().len(),
        4,
        "resume 寫列間隔必須略過剛寫的回報"
    );
    let views =
        thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(&conn, &site.config, unix_now())
            .expect("daemon 不讀預設目錄且排除 control_group 保留列");
    assert!(views
        .iter()
        .all(|view| view.condition == EnvelopeCondition::Within));
    drop(conn);
    assert!(
        run_envelope(&site, &["envelope", "suspend", "--reason", "再次暫停"])
            .status
            .success()
    );
    let missing = run_envelope(&site, &["envelope", "resume", "--note", "舊回報仍新鮮"]);
    assert_eq!(
        missing.status.code(),
        Some(3),
        "恢復必須在同次呼叫提供 stdin：{missing:?}"
    );
    assert!(intake_closed(&site_connection(&site)));
}

#[test]
fn m5_env2_control_group_missing_report_fails_closed_only_with_active_freeze() {
    let site = Site::new(true);
    let conn = site_connection(&site);
    assert!(thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(
        &conn,
        &site.config,
        20_000,
    )
    .unwrap()
    .is_empty());
    assert!(!intake_closed(&conn));
    drop(conn);
    let freeze = FreezeBundle::valid(&site).freeze;
    let installed_unix = 18_799;
    thala_store::write::install_measurement_freeze(
        &site_connection(&site),
        &freeze,
        installed_unix,
    )
    .unwrap();
    let conn = site_connection(&site);
    let result =
        thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick(&conn, &site.config, 20_000);
    assert!(result.is_err(), "缺少回報應讀取失敗：{result:?}");
    assert!(intake_closed(&conn));
    assert!(!thala_daemon::gates::dispatch_open(&conn).unwrap());
}

/// 暫停列：(span_id, cause, signoff, ended_unix)。
fn suspension_rows(conn: &Connection) -> Vec<(String, String, Option<String>, Option<i64>)> {
    let mut statement = conn
        .prepare(
            "SELECT span_id, cause, signoff, ended_unix FROM suspension_spans ORDER BY started_unix, span_id",
        )
        .expect("prepare suspension query");
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })
        .expect("query suspensions");
    rows.map(|row| row.expect("suspension row")).collect()
}

/// 對照臂一筆（`DirectSubagent` 或 `Thala`）。token 為四欄合計前的 input。
fn control_sample(arm: ArmKind, input_tokens: u64) -> ControlSampleRecord {
    let model = |harness: &str, name: &str| AgentModel {
        harness: harness.into(),
        model: name.into(),
    };
    ControlSampleRecord {
        review: None,
        control_issue: None,
        pair: CohortItemKey {
            repo: TARGET_REPO.into(),
            issue: "1".into(),
        },
        arm,
        agent_model: model("pi", "gemini-4-argon"),
        reviewer: model("claude", "claude-haiku-5-5"),
        usage_source: UsageSourceKind::HarnessEvents,
        raw_usage_digest: "ab".repeat(32),
        size_bucket: "s".into(),
        harness_version: "1".into(),
        image_id: "img".into(),
        base_commit: "a".repeat(40),
        started_unix: 1,
        finished_unix: 2,
        input_tokens,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        requests: 0,
        first_review_passed: true,
        mergeable: true,
        integration_gate_passed: true,
        scratch_merged: true,
        regression_found: None,
        rework_rounds: 0,
        interventions: 0,
        load_avg_start_milli: 0,
        notes: String::new(),
    }
}

/// `trial_job` 的 profile 預留寫死 `budget-cov-1`；cohort 提交的 budget 是 `budget-cohort-N`。
/// 這裡在 job 建立後補上 vertex profile，讓包絡列對得上 api profile。
fn bind_vertex_profile(conn: &Connection, job: &str, budget: &str) {
    conn.execute(
        "INSERT INTO job_api_reservations(job_id, attempt, budget_id, reservation_id, profile)
         VALUES (?1, 1, ?2, ?3, 'vertex')",
        params![job, budget, format!("api-{job}")],
    )
    .expect("vertex profile");
}

fn write_control_sample(dir: &Path, name: &str, sample: &ControlSampleRecord) {
    fs::create_dir_all(dir).expect("control-group dir");
    fs::write(
        dir.join(name),
        serde_json::to_vec(sample).expect("ControlSampleRecord JSON"),
    )
    .expect("write control sample");
}

/// F-ENV2／F-ENV3：任何恢復寫入失敗都必須保留原 span、觀測與兩個閘門；重啟 CLI 可重試。
/// 退化：把結束 span 或任一閘門改回獨立 commit，任一故障點都會留下部分寫入。
#[test]
fn m5_env3_resume_failure_rolls_back_span_observations_and_gates_after_restart() {
    for fault in ["observation", "drain", "intake", "replacement"] {
        let site = Site::new(true);
        let bundle = FreezeBundle::valid(&site);
        install_freeze_direct(&site, &bundle.freeze);
        let output = run_envelope(&site, &["envelope", "suspend", "--reason", "atomic resume"]);
        assert!(output.status.success(), "{output:?}");
        if fault == "replacement" {
            write_control_sample(
                &site.runtime.root.path().join("control-group"),
                "over.json",
                &control_sample(ArmKind::DirectSubagent, 11_000_000),
            );
        }
        let before = {
            let conn = site_connection(&site);
            let clause = match fault {
                "observation" => "BEFORE INSERT ON envelope_observations WHEN NEW.harness <> 'control_group'",
                "replacement" => "BEFORE INSERT ON suspension_spans",
                "drain" => "BEFORE UPDATE ON dispatch_gates WHEN OLD.reason = 'drain' AND NEW.closed_seq IS NOT NULL",
                "intake" => "BEFORE UPDATE ON dispatch_gates WHEN OLD.reason = 'intake_closed' AND NEW.closed_seq IS NOT NULL",
                _ => unreachable!(),
            };
            conn.execute_batch(&format!(
                "CREATE TRIGGER resume_fault {clause} BEGIN SELECT RAISE(ABORT, 'resume fault'); END;"
            )).unwrap();
            (suspension_rows(&conn), harness_observations(&conn).unwrap())
        };
        let samples = if fault == "replacement" {
            vec![control_sample(ArmKind::DirectSubagent, 11_000_000)]
        } else {
            vec![]
        };
        let failed = run_envelope_report(
            &site,
            &["envelope", "resume", "--note", "retry after fault"],
            &samples,
        );
        assert!(!failed.status.success(), "{fault}: {failed:?}");
        {
            let conn = site_connection(&site);
            assert_eq!(
                suspension_rows(&conn),
                before.0,
                "{fault}: span must roll back"
            );
            assert_eq!(
                harness_observations(&conn).unwrap(),
                before.1,
                "{fault}: observations must roll back"
            );
            assert!(intake_closed(&conn), "{fault}: intake must remain closed");
            assert!(
                thala_store::facts::load_dispatch_gates(&conn)
                    .unwrap()
                    .iter()
                    .any(|gate| gate.reason == DispatchGateReason::Drain
                        && gate.closed_seq.is_none()),
                "{fault}: dispatch must remain blocked"
            );
            conn.execute_batch("DROP TRIGGER resume_fault").unwrap();
        }
        let restarted = run_envelope_report(
            &site,
            &["envelope", "resume", "--note", "restart retry"],
            &samples,
        );
        assert!(restarted.status.success(), "{fault}: {restarted:?}");
        let conn = site_connection(&site);
        assert!(suspension_rows(&conn)
            .iter()
            .find(|row| row.0 == before.0[0].0)
            .unwrap()
            .3
            .is_some());
        assert_eq!(intake_closed(&conn), fault == "replacement");
        assert_eq!(
            thala_store::facts::load_dispatch_gates(&conn)
                .unwrap()
                .iter()
                .any(|gate| gate.reason == DispatchGateReason::Drain && gate.closed_seq.is_none()),
            fault == "replacement"
        );
    }
}

// F-ENV2／F-ENV3：store 交易的測量輸入；CLI 的真實共池重算由上方及既有 fixtures 驗證。
fn resume_within_view(now: u64) -> Vec<thala_domain::trial::EnvelopeUsageView> {
    vec![thala_domain::trial::EnvelopeUsageView {
        harness: HarnessKind::Pi,
        profile: Some("vertex".into()),
        model: Some("gemini-4-argon".into()),
        trial_used_basis_points: 0,
        account_exhausted: false,
        condition: EnvelopeCondition::Within,
        observed_unix: now,
    }]
}

fn resume_seq(conn: &Connection) -> thala_domain::ids::Seq {
    thala_domain::ids::Seq(
        conn.query_row(
            "SELECT next - 1 FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap(),
    )
}

#[test]
fn m5_iso12_cli_resume_refuses_incident_before_report_or_gate_writes() {
    for provide_control_group_report in [false, true] {
        let site = Site::new(true);
        let bundle = FreezeBundle::valid(&site);
        install_freeze_direct(&site, &bundle.freeze);
        let conn = site_connection(&site);
        let incident_span = thala_store::write::start_suspension(
            &conn,
            SuspensionCauseKind::IsolationIncident,
            "fixture isolation incident",
            unix_now(),
        )
        .expect("open isolation incident suspension span");
        let before_spans = suspension_rows(&conn);
        let before_observations: i64 = conn
            .query_row("SELECT count(*) FROM envelope_observations", [], |row| {
                row.get(0)
            })
            .unwrap();
        let before_gates = serde_json::to_value(
            thala_store::facts::load_dispatch_gates(&conn).expect("load gates"),
        )
        .unwrap();
        let before_seq = resume_seq(&conn);
        drop(conn);

        let output = if provide_control_group_report {
            run_envelope_report(
                &site,
                &["envelope", "resume", "--note", "retry after incident"],
                &[],
            )
        } else {
            run_envelope(
                &site,
                &["envelope", "resume", "--note", "retry after incident"],
            )
        };
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(3), "{stderr}");
        assert!(stderr.contains("REFUSED"), "{stderr}");
        assert!(stderr.contains("isolation_incident"), "{stderr}");
        assert!(stderr.contains("trial isolation resolve"), "{stderr}");

        let conn = site_connection(&site);
        assert_eq!(suspension_rows(&conn), before_spans);
        assert_eq!(
            suspension_rows(&conn)
                .iter()
                .filter(|(span, _, _, ended)| span == &incident_span && ended.is_none())
                .count(),
            1,
            "incident span must remain open"
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM envelope_observations", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            before_observations,
            "resume must not write envelope observations or a control group report"
        );
        assert_eq!(
            serde_json::to_value(
                thala_store::facts::load_dispatch_gates(&conn).expect("reload gates"),
            )
            .unwrap(),
            before_gates,
            "resume must not change either trial_envelope gate"
        );
        assert_eq!(
            resume_seq(&conn),
            before_seq,
            "resume must not bump facts seq"
        );
    }
}

/// 退化：省略版本／freeze／span 任一覆核，過期 resume 便可結束別人的手動暫停。
#[test]
fn m5_env3_resume_rejects_stale_version_freeze_and_replaced_manual_span() {
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    install_freeze_direct(&site, &bundle.freeze);
    assert!(
        run_envelope(&site, &["envelope", "suspend", "--reason", "first"])
            .status
            .success()
    );
    let conn = site_connection(&site);
    let old_span = suspension_rows(&conn)[0].0.clone();
    let old_seq = resume_seq(&conn);
    // 另一程序恢復舊 span 後又手動暫停。此操作在本次 resume 的準備期間完成。
    let other = site_connection(&site);
    thala_store::write::end_suspension(&other, &old_span, "other resume", None, unix_now())
        .unwrap();
    let new_span = thala_store::write::start_suspension(
        &other,
        SuspensionCauseKind::Manual,
        "other suspend",
        unix_now(),
    )
    .unwrap();
    let before = suspension_rows(&other);
    let current_seq = resume_seq(&other);
    for (freeze, span, seq, reason) in [
        (
            bundle.freeze.freeze_digest,
            old_span.as_str(),
            old_seq,
            "版本",
        ),
        (Digest([42; 32]), new_span.as_str(), current_seq, "凍結"),
        (
            bundle.freeze.freeze_digest,
            old_span.as_str(),
            current_seq,
            "時段",
        ),
    ] {
        let error = thala_store::write::resume_suspension(
            &conn,
            (&freeze, span, seq),
            "stale",
            None,
            unix_now(),
            |_, _| panic!("{reason} 不符時不得重算或寫入"),
        )
        .unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(suspension_rows(&conn), before);
        assert!(intake_closed(&conn));
    }
}

/// 退化：把測量移出寫鎖、或把解除閘門獨立提交，並行 suspend 可在中間提交而被覆蓋。
#[test]
fn m5_env2_resume_serializes_concurrent_manual_suspension() {
    use std::sync::mpsc;
    use std::time::Duration;

    let site = Site::new(true);
    let freeze = pi_only_freeze(&site);
    install_freeze_direct(&site, &freeze);
    assert!(
        run_envelope(&site, &["envelope", "suspend", "--reason", "first"])
            .status
            .success()
    );
    let conn = site_connection(&site);
    let other = site_connection(&site);
    let span = suspension_rows(&conn)[0].0.clone();
    let expected_seq = resume_seq(&conn);
    let (start_tx, start_rx) = mpsc::channel();
    let (trying_tx, trying_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        start_rx.recv().unwrap();
        trying_tx.send(()).unwrap();
        for gate in [DispatchGateReason::IntakeClosed, DispatchGateReason::Drain] {
            thala_store::write::set_dispatch_gate_checked(
                &other,
                gate,
                "trial_envelope",
                "concurrent",
                true,
            )
            .unwrap();
        }
        let span = thala_store::write::start_suspension(
            &other,
            SuspensionCauseKind::Manual,
            "concurrent",
            unix_now(),
        )
        .unwrap();
        done_tx.send(span).unwrap();
    });
    let now = unix_now();
    thala_store::write::resume_suspension(
        &conn,
        (&freeze.freeze_digest, &span, expected_seq),
        "resume",
        None,
        now,
        |_, _| {
            start_tx.send(()).unwrap();
            trying_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(
                matches!(
                    done_rx.recv_timeout(Duration::from_millis(100)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ),
                "重算期間的 suspend 不得提交"
            );
            Ok(resume_within_view(now))
        },
    )
    .unwrap();
    let new_span = done_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    writer.join().unwrap();
    assert!(intake_closed(&conn));
    let gates = thala_store::facts::load_dispatch_gates(&conn).unwrap();
    assert!(gates
        .iter()
        .any(|gate| gate.reason == DispatchGateReason::Drain && gate.closed_seq.is_none()));
    let spans = suspension_rows(&conn);
    assert!(spans.iter().find(|row| row.0 == span).unwrap().3.is_some());
    assert!(spans
        .iter()
        .find(|row| row.0 == new_span)
        .unwrap()
        .3
        .is_none());
}

/// 真子程序在 COMMIT 等待讀鎖時被 kill：此時所有 UPDATE 已完成但尚未提交。
/// 退化：任一中間 commit 會讓重啟後原 span 結束或任一閘門開啟。
#[test]
fn m5_env3_resume_process_crash_before_commit_recovers_and_can_retry() {
    const CHILD_DB: &str = "THALA_TEST_RESUME_CRASH_DB";
    if let Some(path) = std::env::var_os(CHILD_DB) {
        let conn = thala_store::connection::open_path(&PathBuf::from(path)).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "delete");
        println!("resume ready");
        std::io::stdout().flush().unwrap();
        std::io::stdin().read_line(&mut String::new()).unwrap();
        let (freeze, _) = thala_store::facts::load_active_measurement_freeze(&conn)
            .unwrap()
            .unwrap();
        let span = suspension_rows(&conn)[0].0.clone();
        let now = unix_now();
        thala_store::write::resume_suspension(
            &conn,
            (&freeze.freeze_digest, &span, resume_seq(&conn)),
            "crash",
            None,
            now,
            |tx, _| {
                tx.busy_handler(Some(|_| {
                    println!("resume commit blocked");
                    std::io::stdout().flush().unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    true
                }))?;
                Ok(resume_within_view(now))
            },
        )
        .unwrap();
        panic!("parent must kill the process before commit");
    }
    let site = Site::new(true);
    let freeze = pi_only_freeze(&site);
    install_freeze_direct(&site, &freeze);
    assert!(run_envelope(
        &site,
        &["envelope", "suspend", "--reason", "crash recovery"]
    )
    .status
    .success());
    let conn = site_connection(&site);
    let before = suspension_rows(&conn);
    // DELETE journal permits a deterministic commit barrier without root, sockets, or test hooks in production.
    let mode: String = conn
        .query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "m5_env3_resume_process_crash_before_commit_recovers_and_can_retry",
            "--nocapture",
        ])
        .env(CHILD_DB, &site.config.paths.state_db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        use std::io::BufRead;
        let mut blocked_reported = false;
        for line in std::io::BufReader::new(stdout).lines() {
            let line = line.unwrap();
            if line.contains("resume ready") {
                let _ = ready_tx.send(false);
            } else if !blocked_reported && line.contains("resume commit blocked") {
                let _ = ready_tx.send(true);
                blocked_reported = true;
            }
        }
    });
    let initialized = ready_rx.recv_timeout(std::time::Duration::from_secs(15));
    if initialized == Ok(false) {
        conn.execute_batch("BEGIN; SELECT * FROM suspension_spans;")
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "go").unwrap();
    }
    let ready = ready_rx.recv_timeout(std::time::Duration::from_secs(15));
    let _ = child.kill();
    let output = child.wait_with_output().unwrap();
    reader.join().unwrap();
    assert_eq!(
        initialized,
        Ok(false),
        "child initialization failed: {output:?}"
    );
    assert_eq!(
        ready,
        Ok(true),
        "child did not reach commit barrier: {output:?}"
    );
    assert!(!output.status.success());
    assert_eq!(suspension_rows(&conn), before);
    conn.execute_batch("ROLLBACK").unwrap();
    drop(conn);
    {
        let recovered = site_connection(&site);
        assert_eq!(suspension_rows(&recovered), before);
        assert!(intake_closed(&recovered));
        assert!(harness_observations(&recovered).unwrap().is_empty());
        assert!(thala_store::facts::load_dispatch_gates(&recovered)
            .unwrap()
            .iter()
            .any(|gate| gate.reason == DispatchGateReason::Drain && gate.closed_seq.is_none()));
    }
    let retry = run_envelope_report(&site, &["envelope", "resume", "--note", "restart"], &[]);
    assert!(retry.status.success(), "{retry:?}");
    assert!(!intake_closed(&site_connection(&site)));
}

#[test]
fn m5_env3_resume_requires_note_and_cannot_relax_envelope() {
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    let limit = bundle.freeze.envelope.per_harness[0].limit;
    let digest = bundle.freeze.freeze_digest;
    install_freeze_direct(&site, &bundle.freeze);

    let missing = run_envelope_report(&site, &["envelope", "resume", "--signoff", "so-1"], &[]);
    assert_eq!(
        missing.status.code(),
        Some(2),
        "缺 --note 是用法錯：{}",
        envelope_stderr(&missing)
    );

    for note in ["", "   "] {
        let output = run_envelope_report(&site, &["envelope", "resume", "--note", note], &[]);
        assert_eq!(
            output.status.code(),
            Some(3),
            "空 note 應 REFUSED：{}",
            envelope_stderr(&output)
        );
        assert!(
            envelope_stderr(&output).contains("REFUSED"),
            "空 note 應印 REFUSED：{}",
            envelope_stderr(&output)
        );
    }

    let suspended = run_envelope(&site, &["envelope", "suspend", "--reason", "手動暫停"]);
    assert_eq!(
        suspended.status.code(),
        Some(0),
        "suspend：{}",
        envelope_stderr(&suspended)
    );
    assert!(
        envelope_stdout(&suspended).contains("cause=manual"),
        "{}",
        envelope_stdout(&suspended)
    );
    {
        let conn = site_connection(&site);
        assert!(intake_closed(&conn), "手動 suspend 應關閉 intake");
        let gates = thala_store::facts::load_dispatch_gates(&conn).expect("gates");
        assert!(
            !thala_domain::release::launch_allowed(&gates),
            "手動 suspend 應阻擋派工"
        );
        let rows = suspension_rows(&conn);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].1, "manual");
        assert_eq!(rows[0].2, None, "尚未 resume，signoff 應為 NULL");
        assert_eq!(rows[0].3, None, "span 尚未結束");
    }

    let relax_flag = run_envelope_report(
        &site,
        &["envelope", "resume", "--note", "back", "--limit", "999999"],
        &[],
    );
    assert_eq!(
        relax_flag.status.code(),
        Some(2),
        "resume 沒有放寬包絡的參數：{}",
        envelope_stderr(&relax_flag)
    );
    {
        let (freeze, _) = site_active_freeze(&site);
        assert_eq!(freeze.freeze_digest, digest);
        assert_eq!(freeze.envelope.per_harness[0].limit, limit);
        let conn = site_connection(&site);
        assert_eq!(suspension_rows(&conn).len(), 1, "未知參數不得結束 span");
        assert!(intake_closed(&conn));
    }

    let resumed = run_envelope_report(
        &site,
        &[
            "envelope",
            "resume",
            "--note",
            "補額度後恢復",
            "--signoff",
            "so-manual",
        ],
        &[],
    );
    assert_eq!(
        resumed.status.code(),
        Some(0),
        "resume：{}",
        envelope_stderr(&resumed)
    );
    assert!(
        envelope_stdout(&resumed).contains("signoff=so-manual"),
        "{}",
        envelope_stdout(&resumed)
    );
    assert!(
        envelope_stdout(&resumed).contains("intake=open"),
        "用量未越線時 resume 應重開 intake：{}",
        envelope_stdout(&resumed)
    );
    {
        let (freeze, _) = site_active_freeze(&site);
        assert_eq!(freeze.freeze_digest, digest, "resume 不得改凍結");
        assert_eq!(freeze.envelope.per_harness[0].limit, limit);
        let conn = site_connection(&site);
        assert!(!intake_closed(&conn));
        let gates = thala_store::facts::load_dispatch_gates(&conn).expect("gates");
        assert!(
            thala_domain::release::launch_allowed(&gates),
            "恢復後派工應重開"
        );
        let rows = suspension_rows(&conn);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].2.as_deref(), Some("so-manual"));
        assert!(rows[0].3.is_some(), "span 應已結束");
    }

    // 反例（放行）：用量已達上限時，resume 不能把包絡放寬，也不能讓 intake 維持開放。
    let claim = submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
    {
        let conn = site_connection(&site);
        trial_job(
            &conn,
            &claim,
            "job-full",
            ("pi", "gemini-4-argon", None),
            10_000_000,
            "terminal",
        );
        bind_vertex_profile(&conn, "job-full", "budget-cohort-1");
    }
    let status = run_envelope_report(&site, &["envelope", "status"], &[]);
    assert_eq!(
        status.status.code(),
        Some(0),
        "status：{}",
        envelope_stderr(&status)
    );
    assert!(
        envelope_stdout(&status).contains("condition=suspended"),
        "{}",
        envelope_stdout(&status)
    );
    let widen = run_envelope_report(&site, &["envelope", "resume", "--note", "放寬包絡"], &[]);
    assert_eq!(
        widen.status.code(),
        Some(0),
        "越線後 resume 仍須能結束這筆 span：{}",
        envelope_stderr(&widen)
    );
    assert!(
        envelope_stdout(&widen).contains("intake=closed"),
        "越線時 resume 不得把 intake 留在開放（放行）：{}",
        envelope_stdout(&widen)
    );
    {
        let (freeze, _) = site_active_freeze(&site);
        assert_eq!(freeze.freeze_digest, digest, "放寬只能走 freeze supersede");
        assert_eq!(freeze.envelope.per_harness[0].limit, limit);
        let conn = site_connection(&site);
        assert!(intake_closed(&conn), "越線後 resume 不得讓 intake 維持開放");
        let gates = thala_store::facts::load_dispatch_gates(&conn).expect("gates");
        assert!(
            !thala_domain::release::launch_allowed(&gates),
            "越線後派工仍須被阻擋"
        );
        let open: Vec<_> = suspension_rows(&conn)
            .into_iter()
            .filter(|row| row.3.is_none())
            .collect();
        assert_eq!(open.len(), 1, "越線應重新開啟自動暫停：{open:?}");
        assert_eq!(open[0].1, "envelope_trial_usage");
    }
}

#[test]
fn m5_env4_control_arm_shares_envelope_pool() {
    let site = Site::new(true);
    install_freeze_direct(&site, &pi_only_freeze(&site));
    let claim = submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
    {
        let conn = site_connection(&site);
        // 試跑臂 6,000 kilo tokens＝60%（Within）。對照臂再 5,000 → 合計 110%（Suspended）。
        trial_job(
            &conn,
            &claim,
            "job-thala",
            ("pi", "gemini-4-argon", None),
            6_000_000,
            "terminal",
        );
        bind_vertex_profile(&conn, "job-thala", "budget-cohort-1");
    }

    let alone = run_envelope_report(&site, &["envelope", "status"], &[]);
    assert_eq!(
        alone.status.code(),
        Some(0),
        "status：{}",
        envelope_stderr(&alone)
    );
    assert_eq!(
        envelope_stdout(&alone),
        "harness=pi profile=vertex used_bp=6000 condition=within active_span=none\nmodel=gemini-4-argon\narm=thala used=6000\narm=control used=0\n"
    );
    {
        let conn = site_connection(&site);
        assert!(!intake_closed(&conn), "60% 不得暫停");
    }

    let dir = site.runtime.root.path().join("control-group");
    write_control_sample(
        &dir,
        "direct.json",
        &control_sample(ArmKind::DirectSubagent, 5_000_000),
    );
    // 對照目錄裡的 Thala 臂檔不是額外用量（試跑臂已在 job_usage）；混進去會重複計價。
    write_control_sample(
        &dir,
        "thala.json",
        &control_sample(ArmKind::Thala, 50_000_000),
    );

    let pooled = run_envelope(
        &site,
        &[
            "envelope",
            "status",
            "--control-group",
            dir.to_str().expect("utf-8 control dir"),
        ],
    );
    assert_eq!(
        pooled.status.code(),
        Some(0),
        "pooled status：{}",
        envelope_stderr(&pooled)
    );
    let text = envelope_stdout(&pooled);
    assert!(
        text.contains("used_bp=11000"),
        "兩臂合計才是 condition 的用量：{text}"
    );
    assert!(text.contains("condition=suspended"), "{text}");
    assert!(
        text.contains("arm=thala used=6000"),
        "用量表應分列試跑臂：{text}"
    );
    assert!(
        text.contains("arm=control used=5000"),
        "用量表應分列對照臂：{text}"
    );
    assert!(
        text.contains(":envelope_trial_usage"),
        "合計越線應開試跑用量暫停：{text}"
    );
    // 另計為反例：只看試跑臂（6000 bp）或只看對照臂（5000 bp）都還在 Within。
    assert!(
        !text.contains("used_bp=6000") && !text.contains("used_bp=5000"),
        "不得把兩臂各算一個包絡：{text}"
    );
    assert_eq!(
        text.matches("harness=").count(),
        1,
        "對照臂不得自成第二條包絡列：{text}"
    );
    {
        let conn = site_connection(&site);
        assert!(intake_closed(&conn), "合計越線應關閉 intake");
        let gates = thala_store::facts::load_dispatch_gates(&conn).expect("gates");
        assert!(
            !thala_domain::release::launch_allowed(&gates),
            "合計越線應阻擋派工"
        );
        let rows = suspension_rows(&conn);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].1, "envelope_trial_usage");
        assert!(rows[0].3.is_none());
    }

    // 反例（審查 #3）：試跑臂 60%＋對照臂 50% 共池暫停後執行 resume，
    // 必須重新載入對照臂用量並維持 intake 關閉與派工阻擋，不得以空對照臂重算成 60% 放行。
    let resumed = run_envelope_report(
        &site,
        &["envelope", "resume", "--note", "共池越線後嘗試恢復"],
        &[control_sample(ArmKind::DirectSubagent, 5_000_000)],
    );
    assert_eq!(
        resumed.status.code(),
        Some(0),
        "pooled resume：{}",
        envelope_stderr(&resumed)
    );
    assert!(
        envelope_stdout(&resumed).contains("intake=closed"),
        "共池 110% 時 resume 不得重開 intake：{}",
        envelope_stdout(&resumed)
    );
    {
        let conn = site_connection(&site);
        assert!(intake_closed(&conn), "共池越線 resume 後 intake 仍須關閉");
        let gates = thala_store::facts::load_dispatch_gates(&conn).expect("gates");
        assert!(
            !thala_domain::release::launch_allowed(&gates),
            "共池越線 resume 後派工仍須阻擋"
        );
        let rows = suspension_rows(&conn);
        assert_eq!(rows.len(), 2, "舊 span 結束後應重開自動暫停：{rows:?}");
        assert!(rows[0].3.is_some());
        assert_eq!(rows[1].1, "envelope_trial_usage");
        assert!(rows[1].3.is_none());
    }

    // 反例：對照臂樣本損毀無法解析時，resume 必須拒絕且保持 intake 與派工關閉。
    fs::write(dir.join("corrupt.json"), b"{bad json").expect("write corrupt sample");
    let bad_resume = run_envelope_stdin(
        &site,
        &[
            "envelope",
            "resume",
            "--note",
            "對照臂損毀時嘗試恢復",
            "--control-group-stdin",
        ],
        "{bad json",
    );
    assert_eq!(
        bad_resume.status.code(),
        Some(3),
        "對照臂無法取得時 resume 應 REFUSED：{}",
        envelope_stderr(&bad_resume)
    );
    {
        let conn = site_connection(&site);
        assert!(intake_closed(&conn), "對照臂無法取得時 intake 必須保持關閉");
        let gates = thala_store::facts::load_dispatch_gates(&conn).expect("gates");
        assert!(
            !thala_domain::release::launch_allowed(&gates),
            "對照臂無法取得時派工必須保持關閉"
        );
    }

    // 反例：對照臂目錄被移除（無法從預設路徑取得樣本）時，resume 仍不得放行已越線的共池暫停。
    fs::remove_dir_all(&dir).expect("remove control-group dir");
    let missing_dir_resume = run_envelope_report(
        &site,
        &["envelope", "resume", "--note", "對照臂目錄移除時嘗試恢復"],
        &[],
    );
    assert_eq!(
        missing_dir_resume.status.code(),
        Some(0),
        "missing dir resume：{}",
        envelope_stderr(&missing_dir_resume)
    );
    assert!(
        envelope_stdout(&missing_dir_resume).contains("intake=closed"),
        "對照臂目錄移除時仍須維持 intake=closed：{}",
        envelope_stdout(&missing_dir_resume)
    );
    {
        let conn = site_connection(&site);
        assert!(intake_closed(&conn), "對照臂目錄移除後 intake 仍須關閉");
        let gates = thala_store::facts::load_dispatch_gates(&conn).expect("gates");
        assert!(
            !thala_domain::release::launch_allowed(&gates),
            "對照臂目錄移除後派工仍須阻擋"
        );
    }

    // 反例：即使未先跑 pooled status（無 11000 bp 觀測列）且原暫停為 manual，
    // resume 仍須主動載入對照臂樣本重算共池 110%，保持關閉並轉開 envelope_trial_usage。
    let site2 = Site::new(true);
    install_freeze_direct(&site2, &FreezeBundle::valid(&site2).freeze);
    let claim2 = submit_cohort(&site2, 1, &full_registry(&site2)).expect("cohort claim 2");
    {
        let conn = site_connection(&site2);
        trial_job(
            &conn,
            &claim2,
            "job-thala-2",
            ("pi", "gemini-4-argon", None),
            6_000_000,
            "terminal",
        );
        bind_vertex_profile(&conn, "job-thala-2", "budget-cohort-1");
    }
    let dir2 = site2.runtime.root.path().join("control-group");
    write_control_sample(
        &dir2,
        "direct.json",
        &control_sample(ArmKind::DirectSubagent, 5_000_000),
    );
    let manual_suspend = run_envelope(&site2, &["envelope", "suspend", "--reason", "手動暫停"]);
    assert_eq!(
        manual_suspend.status.code(),
        Some(0),
        "manual suspend：{}",
        envelope_stderr(&manual_suspend)
    );
    let manual_resume = run_envelope_report(
        &site2,
        &["envelope", "resume", "--note", "手動暫停後共池越線恢復"],
        &[control_sample(ArmKind::DirectSubagent, 5_000_000)],
    );
    assert_eq!(
        manual_resume.status.code(),
        Some(0),
        "manual resume：{}",
        envelope_stderr(&manual_resume)
    );
    assert!(
        envelope_stdout(&manual_resume).contains("intake=closed"),
        "manual suspend -> resume 於共池 110% 時不得重開 intake：{}",
        envelope_stdout(&manual_resume)
    );
    {
        let conn = site_connection(&site2);
        assert!(intake_closed(&conn));
        let rows = suspension_rows(&conn);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].1, "manual");
        assert!(rows[0].3.is_some());
        assert_eq!(rows[1].1, "envelope_trial_usage");
        assert!(rows[1].3.is_none());
    }
}

#[test]
fn m5_env6_cli_status_detects_account_exhaustion_and_auto_suspends() {
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    // 耗盡標記 job 也會寫入用量，必須涵蓋 Claude 與 Copilot；Pi 列與原占比不變。
    bundle.freeze.envelope.per_harness.extend([
        HarnessEnvelopeRecord {
            harness: HarnessKind::Claude,
            model: Some("claude-haiku-5-5".into()),
            profile: None,
            limit: EnvelopeLimitKind::Requests(100),
            share_basis_points: None,
        },
        HarnessEnvelopeRecord {
            harness: HarnessKind::Copilot,
            model: Some("mai-code-1.1-flash".into()),
            profile: None,
            limit: EnvelopeLimitKind::Requests(100),
            share_basis_points: None,
        },
    ]);
    bundle.reseal();
    install_freeze_direct(&site, &bundle.freeze);
    let claim = submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
    {
        let conn = site_connection(&site);
        // 試跑自身僅 10%（1,000 kilo tokens）
        trial_job(
            &conn,
            &claim,
            "job-small",
            ("pi", "gemini-4-argon", None),
            1_000_000,
            "terminal",
        );
        bind_vertex_profile(&conn, "job-small", "budget-cohort-1");
        // 種入帳號層級額度耗盡：在 budgets 建立 vertex profile 預算且剩餘為 0
        conn.execute(
            "INSERT INTO budgets(budget_id, scope, provider, unit_kind, limit_units)
             VALUES ('api:pi:vertex:v1', 'api', 'pi:vertex', 'kilo_tokens', 100)",
            [],
        )
        .expect("insert budget");
        conn.execute(
            "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, job_id, attempt, seq)
             VALUES ('entry-1', 'api:pi:vertex:v1', 'res-1', 'reserve', 100, NULL, NULL, 1)",
            [],
        )
        .expect("reserve budget all");
        // r7：Pi 耗盡本身不再停全域，正例需其餘路由 builder 也耗盡。
        account_quota_exhaustion(&conn, &claim, "claude", "claude-haiku-5-5");
        account_quota_exhaustion(&conn, &claim, "copilot", "mai-code-1.1-flash");
    }

    // 從正式 CLI 執行入口驅動
    let status = run_envelope_report(&site, &["envelope", "status"], &[]);
    assert_eq!(
        status.status.code(),
        Some(0),
        "status: {}",
        envelope_stderr(&status)
    );
    let stdout = envelope_stdout(&status);
    let stderr = envelope_stderr(&status);
    assert!(
        stdout.contains("condition=suspended"),
        "帳號耗盡時 status 應顯示 suspended：stdout={stdout} stderr={stderr}"
    );

    // 驗證正式執行入口已自動關閉 intake 並開立 external_exhaustion 暫停
    {
        let conn = site_connection(&site);
        assert!(intake_closed(&conn), "帳號耗盡應自動關閉 intake");
        let rows = suspension_rows(&conn);
        assert_eq!(rows.len(), 1, "應自動開立暫停 span：{rows:?}");
        assert_eq!(rows[0].1, "external_exhaustion");
    }

    // 嘗試在帳號仍耗盡時 resume：舊 span 結束但立刻重新關閉 intake
    let resume = run_envelope_report(&site, &["envelope", "resume", "--note", "嘗試恢復"], &[]);
    assert_eq!(resume.status.code(), Some(0));
    assert!(
        envelope_stdout(&resume).contains("intake=closed"),
        "帳號仍耗盡時 resume 應重新關閉 intake：{}",
        envelope_stdout(&resume)
    );
    {
        let conn = site_connection(&site);
        assert!(intake_closed(&conn));
        let rows = suspension_rows(&conn);
        assert_eq!(rows.len(), 2, "應開立第二筆 span：{rows:?}");
        assert_eq!(rows[1].1, "external_exhaustion");
    }
}

#[test]
fn m5_env6_cli_status_claude_quota_snapshot_exhausted_triggers_suspend() {
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    // Claude 快照驅動本列；其餘 builder 帳號耗盡由外部 job 結果提供。
    bundle.freeze.envelope.per_harness = vec![HarnessEnvelopeRecord {
        harness: HarnessKind::Claude,
        model: Some("claude-haiku-5-5".into()),
        profile: None,
        limit: EnvelopeLimitKind::Requests(100),
        share_basis_points: None,
    }];
    bundle
        .freeze
        .envelope
        .per_harness
        .push(HarnessEnvelopeRecord {
            harness: HarnessKind::Pi,
            model: Some("gemini-4-argon".into()),
            profile: None,
            limit: EnvelopeLimitKind::Requests(100),
            share_basis_points: None,
        });
    // Copilot 耗盡標記的 job 用量也須有對應列。
    bundle
        .freeze
        .envelope
        .per_harness
        .push(HarnessEnvelopeRecord {
            harness: HarnessKind::Copilot,
            model: Some("mai-code-1.1-flash".into()),
            profile: None,
            limit: EnvelopeLimitKind::Requests(100),
            share_basis_points: None,
        });
    bundle.reseal();
    install_freeze_direct(&site, &bundle.freeze);
    let claim = submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
    {
        let conn = site_connection(&site);
        // 種入 Claude 的 Quota 快照：weekly_remaining_pct = Some(0)
        let quota = thala_domain::resource::SubscriptionAvailability {
            subscription: "claude-sub-1".into(),
            agent_model: AgentModel {
                harness: "claude".into(),
                model: "claude-haiku-5-5".into(),
            },
            weekly_remaining_pct: Some(0),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        };
        thala_store::write::insert_snapshot_if_changed(
            &conn,
            thala_domain::snapshot::SnapshotKind::Quota,
            thala_domain::snapshot::SnapshotBody::Quota(quota),
            1000,
        )
        .expect("insert claude quota snapshot");
        account_quota_exhaustion(&conn, &claim, "pi", "gemini-4-argon");
        account_quota_exhaustion(&conn, &claim, "copilot", "mai-code-1.1-flash");
    }

    // 從正式 CLI status 驅動
    let status = run_envelope_report(&site, &["envelope", "status"], &[]);
    assert_eq!(
        status.status.code(),
        Some(0),
        "status: {}",
        envelope_stderr(&status)
    );
    assert!(
        envelope_stdout(&status).contains("condition=suspended"),
        "Claude 額度耗盡時 status 應顯示 suspended"
    );

    {
        let conn = site_connection(&site);
        assert!(intake_closed(&conn));
        let rows = suspension_rows(&conn);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, "external_exhaustion");
    }
}

#[test]
fn m5_env5_sampler_scheduled_observation_and_auto_suspend() {
    let site = Site::new(true);
    install_freeze_direct(&site, &FreezeBundle::valid(&site).freeze);
    let conn = site_connection(&site);

    seed_control_report(&site, 20_000);
    // 透過正式 daemon sampler tick 驅動 envelope observer。
    thala_daemon::trial_sampler::sampler_tick(&conn, &site.config, 20_000);

    let rows = harness_observations(&conn).expect("load observations");
    let expected_views = thala_store::facts::load_active_measurement_freeze(&conn)
        .expect("load active freeze")
        .expect("active freeze")
        .0
        .envelope
        .per_harness
        .len();
    assert_eq!(
        rows.len(),
        expected_views,
        "首次 sampler tick 應寫入全部觀測列"
    );

    // 間隔未滿 300 秒，排程 tick 不寫入多餘列
    thala_daemon::trial_sampler::sampler_tick(&conn, &site.config, 20_100);
    let rows2 = harness_observations(&conn).expect("load observations 2");
    assert_eq!(rows2.len(), rows.len(), "未滿 300 秒不應重複寫入");

    // 滿 300 秒後再次寫入
    thala_daemon::trial_sampler::sampler_tick(&conn, &site.config, 20_300);
    let rows3 = harness_observations(&conn).expect("load observations 3");
    assert_eq!(rows3.len(), rows.len() * 2, "滿 300 秒應寫入第二輪觀測列");
}

#[test]
fn m5_clk8_deduction_caps_and_only_trial_usage_suspension_deducted() {
    const HOUR: u64 = 3_600;
    let site = Site::new(true);
    install_freeze_direct(&site, &FreezeBundle::valid(&site).freeze);
    let t0 = 1_700_000_000_u64;
    let claim = submit_cohort_at(&site, 1, &full_registry(&site), t0).expect("cohort claim");

    {
        let conn = site_connection(&site);
        thala_store::write::record_approval_wait(
            &conn,
            &claim,
            &thala_domain::ids::ShipCandidateId::from("ship-clk8"),
            t0 + HOUR,
        )
        .expect("20h 等待的起點");
        let opened_seq: i64 = conn
            .query_row(
                "SELECT opened_seq FROM approval_waits WHERE claim_id = ?1",
                [claim.as_ref()],
                |row| row.get(0),
            )
            .expect("opened_seq");
        let created_seq = opened_seq + 1;
        conn.execute(
            "INSERT INTO decisions(decision_id, claim_id, kind, content_json, origin, created_seq)
             VALUES ('dec-clk8', ?1, 'reject', '{\"reason\":\"clock fixture\"}', 'core', ?2)",
            params![claim.as_ref(), created_seq],
        )
        .expect("結束等待的 reject");
        conn.execute(
            "INSERT INTO decision_clock(decision_id, decided_unix) VALUES ('dec-clk8', ?1)",
            [i64::try_from(t0 + 21 * HOUR).unwrap()],
        )
        .expect("等待結束時刻");
        thala_store::write::witness_bump(&conn, "decisions", 1).expect("witness decisions");
        thala_store::write::witness_bump(&conn, "decision_clock", 1).expect("witness clock");
        thala_store::write::advance_sequence_to(
            &conn,
            thala_domain::ids::Seq(u64::try_from(created_seq).unwrap()),
        )
        .expect("advance sequence");

        let external = thala_store::write::start_suspension(
            &conn,
            SuspensionCauseKind::ExternalExhaustion,
            "帳號耗盡",
            t0 + 30 * HOUR,
        )
        .expect("external span");
        thala_store::write::end_suspension(&conn, &external, "帳號恢復", None, t0 + 33 * HOUR)
            .expect("end external");
        let manual = thala_store::write::start_suspension(
            &conn,
            SuspensionCauseKind::Manual,
            "手動暫停",
            t0 + 40 * HOUR,
        )
        .expect("manual span");
        thala_store::write::end_suspension(&conn, &manual, "手動恢復", None, t0 + 42 * HOUR)
            .expect("end manual without signoff");
        let trial = thala_store::write::start_suspension(
            &conn,
            SuspensionCauseKind::EnvelopeTrialUsage,
            "試跑用量達上限",
            t0 + 50 * HOUR,
        )
        .expect("trial span");
        thala_store::write::end_suspension(&conn, &trial, "額度補上", None, t0 + 65 * HOUR)
            .expect("end trial");
    }

    // CLI 路徑：手動 suspend／resume 不帶 --signoff，signoff 欄必須是 NULL（WP6 才列 signoff_gaps）。
    let suspended = run_envelope(&site, &["envelope", "suspend", "--reason", "簽註檢查"]);
    assert_eq!(
        suspended.status.code(),
        Some(0),
        "CLI suspend：{}",
        envelope_stderr(&suspended)
    );
    let resumed = run_envelope_report(&site, &["envelope", "resume", "--note", "無簽註恢復"], &[]);
    assert_eq!(
        resumed.status.code(),
        Some(0),
        "CLI resume：{}",
        envelope_stderr(&resumed)
    );

    let conn = site_connection(&site);
    let rows = suspension_rows(&conn);
    let manuals: Vec<_> = rows.iter().filter(|row| row.1 == "manual").collect();
    assert!(
        manuals.len() >= 2,
        "store 的 2h 手動暫停與 CLI 的簽註檢查都應在列：{rows:?}"
    );
    assert!(
        manuals.iter().all(|row| row.2.is_none()),
        "手動 resume 未附簽註必須存 NULL：{manuals:?}"
    );
    assert!(
        manuals.iter().all(|row| row.3.is_some()),
        "兩筆手動暫停都應已結束：{manuals:?}"
    );

    let (freeze, _) = thala_store::facts::load_active_measurement_freeze(&conn)
        .expect("freeze")
        .expect("active freeze");
    let now = t0 + 100 * HOUR;
    let view =
        thala_store::facts::load_claim_clock_view(&conn, &claim, &freeze, now).expect("clock view");
    assert_eq!(view.raw_wall_secs, Some(100 * HOUR));
    // 等待 20h → cap 12h；trial usage 15h；合計 27h → 總 cap 24h。外部 3h 與手動 2h 不扣。
    assert_eq!(view.adjusted_wall_secs, Some(76 * HOUR));

    let suspensions = thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest)
        .expect("spans")
        .into_iter()
        .map(|(_, cause, start, end)| (cause, start, end))
        .collect::<Vec<_>>();
    let (raw, adjusted) = wall_time_secs(
        Some(t0),
        None,
        now,
        &[(t0 + HOUR, Some(t0 + 21 * HOUR))],
        &suspensions,
        &freeze,
    );
    assert_eq!(
        (raw, adjusted),
        (view.raw_wall_secs, view.adjusted_wall_secs)
    );
}

#[test]
fn m5_wp4_freeze_status_supersede_roundtrip() {
    let site = Site::new(true);

    // 1. 初始無 active 凍結：status 回 none、supersede 回 REFUSED（退出 3）。
    let out = run_lane(&site.runtime, &site.config, &["freeze", "status"]);
    assert_eq!(out.status.code(), Some(0), "無凍結時 status 退出 0");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "none",
        "無凍結時 status 應印 none"
    );

    let out = run_lane(
        &site.runtime,
        &site.config,
        &["freeze", "supersede", "--reason", "no freeze to supersede"],
    );
    assert_eq!(
        out.status.code(),
        Some(3),
        "無凍結時 supersede 應 REFUSED 退出 3"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("REFUSED"),
        "stderr 應印 REFUSED"
    );

    // 2. 安裝合法凍結。
    let bundle = FreezeBundle::valid(&site);
    let (out, rows) = attempt(&site, &bundle);
    assert_installed(&out, rows, "安裝凍結");

    // 3. 有 active 凍結：status 應印出 digest／rc_build_id／分支／安裝時間。
    let out = run_lane(&site.runtime, &site.config, &["freeze", "status"]);
    assert_eq!(out.status.code(), Some(0), "有凍結時 status 退出 0");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains(&bundle.freeze.freeze_digest.to_string()),
        "status 缺少 freeze_digest：{text}"
    );
    assert!(
        text.contains(&bundle.freeze.rc_build_id.0.to_string()),
        "status 缺少 rc_build_id：{text}"
    );
    assert!(
        text.contains(&bundle.freeze.trial_branch),
        "status 缺少 trial_branch：{text}"
    );
    assert!(
        text.contains(&bundle.freeze.inject_branch),
        "status 缺少 inject_branch：{text}"
    );
    assert!(
        text.contains(&bundle.freeze.evidence_branch),
        "status 缺少 evidence_branch：{text}"
    );

    // 4. supersede 成功：退出 0，active 變 0。
    let out = run_lane(
        &site.runtime,
        &site.config,
        &["freeze", "supersede", "--reason", "trial concluded"],
    );
    assert_eq!(out.status.code(), Some(0), "supersede 成功應退出 0");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("OK superseded"),
        "stdout 應標示 OK superseded：{text}"
    );
    assert!(
        text.contains("trial concluded"),
        "stdout 應包含 reason：{text}"
    );

    // 5. supersede 後再次 status：應回到 none。
    let out = run_lane(&site.runtime, &site.config, &["freeze", "status"]);
    assert_eq!(out.status.code(), Some(0), "supersede 後 status 退出 0");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "none",
        "作廢後 status 應印 none"
    );

    // 6. 再次 supersede 應 REFUSED（退出 3）。
    let out = run_lane(
        &site.runtime,
        &site.config,
        &["freeze", "supersede", "--reason", "already superseded"],
    );
    assert_eq!(
        out.status.code(),
        Some(3),
        "已作廢後再次 supersede 應 REFUSED 退出 3"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("REFUSED"),
        "stderr 應印 REFUSED"
    );
}

#[test]
fn m5_wp4_readonly_views_do_not_write() {
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    let (out, rows) = attempt(&site, &bundle);
    assert_installed(&out, rows, "安裝凍結");

    // 塞入一筆 provider throttle 事件樣本供 throttle status 讀取
    let conn = thala_store::connection::open_checked(
        common::cli::state_db(&site.config),
        &thala_daemon::cli::current_schema_range(),
        true,
    )
    .expect("開啟寫入連線");
    thala_store::write::record_provider_throttle(
        &conn,
        &thala_domain::trial::ProviderThrottleRecord {
            id: String::new(),
            provider: thala_domain::trial::ProviderKind::Anthropic,
            observed_unix: 1_000,
            retry_after_secs: Some(60),
            job: None,
        },
    )
    .expect("寫入 throttle 事件");

    let count_tables = |c: &rusqlite::Connection| -> BTreeMap<String, i64> {
        let mut stmt = c
            .prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            )
            .unwrap();
        let tables: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let mut map = BTreeMap::new();
        for t in tables {
            let count: i64 = c
                .query_row(&format!("SELECT COUNT(*) FROM \"{t}\""), [], |r| r.get(0))
                .unwrap();
            map.insert(t, count);
        }
        map
    };

    let witness_snapshot = |c: &rusqlite::Connection| -> Vec<(String, i64, Option<i64>)> {
        let mut stmt = c
            .prepare(
                "SELECT table_name, expected_rows, rowid_gap \
                 FROM state_witness ORDER BY table_name",
            )
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };

    let before_counts = count_tables(&conn);
    let before_witness = witness_snapshot(&conn);

    // 執行四個唯讀命令
    let out_freeze = run_lane(&site.runtime, &site.config, &["freeze", "status"]);
    assert_eq!(out_freeze.status.code(), Some(0), "freeze status 退出 0");

    let out_throttle = run_lane(&site.runtime, &site.config, &["throttle", "status"]);
    assert_eq!(
        out_throttle.status.code(),
        Some(0),
        "throttle status 退出 0"
    );
    let throttle_txt = String::from_utf8_lossy(&out_throttle.stdout);
    assert!(
        throttle_txt.contains("provider=anthropic"),
        "throttle status 應包含 anthropic：{throttle_txt}"
    );

    let out_window = run_lane(&site.runtime, &site.config, &["parallel-window", "certify"]);
    assert_eq!(
        out_window.status.code(),
        Some(0),
        "parallel-window certify 退出 0"
    );
    let window_txt = String::from_utf8_lossy(&out_window.stdout);
    assert!(
        serde_json::from_str::<Vec<thala_domain::measurement::ParallelWindowView>>(&window_txt)
            .is_ok(),
        "parallel-window certify 輸出應為合法 JSON 清單：{window_txt}"
    );

    let out_rsv = run_lane(&site.runtime, &site.config, &["reservation", "audit"]);
    assert_eq!(out_rsv.status.code(), Some(0), "reservation audit 退出 0");
    let rsv_txt = String::from_utf8_lossy(&out_rsv.stdout);
    assert!(
        serde_json::from_str::<Vec<thala_domain::measurement::ReservationAuditView>>(&rsv_txt)
            .is_ok(),
        "reservation audit 輸出應為合法 JSON 清單：{rsv_txt}"
    );

    let after_counts = count_tables(&conn);
    let after_witness = witness_snapshot(&conn);

    assert_eq!(
        before_counts, after_counts,
        "唯讀命令不得修改任何表的資料列數"
    );
    assert_eq!(
        before_witness, after_witness,
        "唯讀命令不得修改 state_witness 稽核列"
    );
}

// 審查 #9／§9.7(3)：歷史累計不能冒充當前連續 429；成功與冷卻到期都會中斷序列。
fn throttle_site(
    installed_unix: u64,
) -> (
    Site,
    thala_store::connection::StoreConnectionReceipt,
    ClaimId,
) {
    let site = Site::new(true);
    let freeze = FreezeBundle::valid(&site).freeze;
    let conn = site_connection(&site);
    thala_store::write::install_measurement_freeze(&conn, &freeze, installed_unix).unwrap();
    let workflow: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
    ))
    .unwrap();
    let lane = thala_store::write::open_measurement_lane(
        &conn,
        LaneKind::Coverage,
        "throttle fixture",
        None,
        "so-1",
        installed_unix,
    )
    .unwrap();
    let facts = ClaimFactsBuilder::new("cov-1").build();
    let record = SubmitRecord {
        claim: facts.claim.id.clone(),
        issue: None,
        repo: freeze.target_repo.clone(),
        target_branch: freeze.trial_branch.clone(),
        spec: facts.spec,
        authorization: coverage_authorization(&facts.authorization, &freeze, None),
        budget: Budget::new(
            BudgetId::from("budget-cov-1"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id),
            Units(100),
        )
        .unwrap(),
        workflow: workflow.kind,
    };
    let placement = SubmitPlacementRecord {
        lane: Some(lane.lane_id),
        spec_inputs: Vec::new(),
    };
    let claim = thala_store::write::submit_claim_m5(
        &conn,
        &record,
        &workflow,
        &placement,
        &[],
        installed_unix + 1,
    )
    .unwrap();
    (site, conn, claim)
}

fn throttle_event(conn: &Connection, provider: thala_domain::trial::ProviderKind, at: u64) {
    thala_store::write::record_provider_throttle(
        conn,
        &thala_domain::trial::ProviderThrottleRecord {
            id: String::new(),
            provider,
            observed_unix: at,
            retry_after_secs: None,
            job: None,
        },
    )
    .unwrap();
}

fn throttle_success(
    conn: &Connection,
    claim: &ClaimId,
    name: &str,
    route: (&str, &str, Option<&str>),
    at: u64,
    acceptance: &str,
) {
    trial_job(conn, claim, name, route, 0, "terminal");
    let job = thala_store::facts::load_jobs(conn, claim)
        .unwrap()
        .into_iter()
        .find(|job| job.r#ref.job.as_ref() == name)
        .unwrap();
    let binding = thala_domain::job::JobResultBinding {
        job: job.r#ref,
        stage_contract_digest: job.stage_contract_digest,
        input_manifest_digest: job.input.digest(),
        runtime_instance_id: "rt-throttle".into(),
        resolved_agent_model: job.agent_model,
        actual_build: None,
    };
    conn.execute(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome,
                                 payload_json, acceptance, terminal_exit)
         VALUES (?1, 1, 1, ?2, 'completed', '{}', ?3, 0)",
        params![name, serde_json::to_string(&binding).unwrap(), acceptance],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO job_result_clock(job_id, attempt, terminal_unix) VALUES (?1, 1, ?2)",
        params![name, at],
    )
    .unwrap();
}

fn throttle_line(site: &Site, provider: &str) -> String {
    let out = run_lane(&site.runtime, &site.config, &["throttle", "status"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .find(|line| line.starts_with(&format!("provider={provider} ")))
        .unwrap()
        .to_string()
}

#[test]
fn m5_wp4_throttle_success_breaks_consecutive_429() {
    let now = unix_now();
    let (site, conn, claim) = throttle_site(now - 1_000);
    for i in 0..6 {
        let at = now - 200 + i * 20;
        throttle_event(&conn, thala_domain::trial::ProviderKind::Anthropic, at);
        if i < 5 {
            throttle_success(
                &conn,
                &claim,
                &format!("success-{i}"),
                ("claude", "claude-haiku-5-5", None),
                at + 1,
                "applied",
            );
        }
    }
    assert_eq!(
        throttle_line(&site, "anthropic"),
        "provider=anthropic condition=open consecutive_429=1 cooling_until_unix=0 cooling_secs_total=0"
    );
}

fn throttle_cooling_total(line: &str) -> u64 {
    line.split("cooling_secs_total=")
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}

/// review7 #2：status 與 Core（`harvest/throttle.rs::derive_throttle_state`，派工過濾與暫停共用）
/// 同一推導。冷卻到期不歸零連續數；達門檻後每次 429 續開冷卻窗；成功只中斷序列、不提前結束已開的冷卻。
#[test]
fn m5_wp4_throttle_status_matches_core_derivation_after_expired_cooling() {
    let now = unix_now();
    // 審查情境以 base 為 t=0：t=0～5 共 6 次 429、t=400 再 1 次、now=401。
    let base = now - 401;
    let (site, conn, claim) = throttle_site(base - 1_000);
    for i in 0..6 {
        throttle_event(
            &conn,
            thala_domain::trial::ProviderKind::Anthropic,
            base + i,
        );
    }
    // 冷卻窗 [5, 305) 已到期，Core 不再過濾；連續數仍為 6、累計 300。
    assert_eq!(
        throttle_line(&site, "anthropic"),
        format!(
            "provider=anthropic condition=open consecutive_429=6 cooling_until_unix={} cooling_secs_total=300",
            base + 305
        )
    );
    throttle_event(
        &conn,
        thala_domain::trial::ProviderKind::Anthropic,
        base + 400,
    );
    // 第 7 次 429 續開 [400, 700)：Core 得 consecutive=7、cooling=301、cooling_until=700，派工過濾到 700。
    let line = throttle_line(&site, "anthropic");
    assert!(
        line.starts_with(&format!(
            "provider=anthropic condition=cooling consecutive_429=7 cooling_until_unix={} cooling_secs_total=",
            base + 700
        )),
        "{line}"
    );
    // 測試執行期間時鐘可能前進數秒，累計只會隨 now 增加。
    assert!(
        (301..=330).contains(&throttle_cooling_total(&line)),
        "{line}"
    );
    // 成功中斷序列，但 Core 仍以 cooling_until 過濾派工，status 不得提前回到 open。
    throttle_success(
        &conn,
        &claim,
        "success-after-cooling",
        ("claude", "claude-haiku-5-5", None),
        base + 401,
        "applied",
    );
    let line = throttle_line(&site, "anthropic");
    assert!(
        line.starts_with(&format!(
            "provider=anthropic condition=cooling consecutive_429=0 cooling_until_unix={} cooling_secs_total=",
            base + 700
        )),
        "{line}"
    );
    assert!(
        (301..=330).contains(&throttle_cooling_total(&line)),
        "{line}"
    );
}

#[test]
fn m5_wp4_throttle_ignores_events_outside_active_freeze() {
    let now = unix_now();
    let (site, conn, _) = throttle_site(now - 500);
    for i in 0..6 {
        throttle_event(
            &conn,
            thala_domain::trial::ProviderKind::Anthropic,
            now - 600 + i,
        );
        throttle_event(
            &conn,
            thala_domain::trial::ProviderKind::Anthropic,
            now + 600 + i,
        );
    }
    throttle_event(
        &conn,
        thala_domain::trial::ProviderKind::Anthropic,
        now - 10,
    );
    assert_eq!(
        throttle_line(&site, "anthropic"),
        "provider=anthropic condition=open consecutive_429=1 cooling_until_unix=0 cooling_secs_total=0"
    );
}

#[test]
fn m5_wp4_throttle_only_applied_success_resets_its_provider() {
    for (harness, acceptance, condition, consecutive) in [
        ("claude", "applied", "open", 3),
        ("claude", "history_only", "cooling", 6),
        ("copilot", "applied", "cooling", 6),
    ] {
        let now = unix_now();
        let (site, conn, claim) = throttle_site(now - 1_000);
        for i in 0..6 {
            throttle_event(
                &conn,
                thala_domain::trial::ProviderKind::Anthropic,
                now - 80 + i * 10,
            );
        }
        throttle_success(
            &conn,
            &claim,
            "success",
            (harness, "model", None),
            now - 55,
            acceptance,
        );
        let line = throttle_line(&site, "anthropic");
        assert!(
            line.starts_with(&format!(
                "provider=anthropic condition={condition} consecutive_429={consecutive} "
            )),
            "{harness}/{acceptance}: {line}"
        );
        let total: u64 = line
            .split("cooling_secs_total=")
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        if condition == "open" {
            assert_eq!(total, 0);
        } else {
            assert!(
                (30..90).contains(&total),
                "冷卻只從第六次開始，不能每筆各加 300 秒：{line}"
            );
        }
    }
}

/// review7 #2：成功與否沿用 Core 的 `provider_successes`（`provider_of` 解析 pi profile）；
/// forge 回應不是 job 結果，Core 不以它中斷 Github 序列，status 亦同。
#[test]
fn m5_wp4_throttle_success_follows_core_for_pi_profile_and_forge_response() {
    let now = unix_now();
    let (mut site, conn, claim) = throttle_site(now - 1_000);
    site.config.api_profiles.clear();
    site.config
        .api_profiles
        .push(thala_domain::agent::ApiProfileRecord {
            profile: "vertex".into(),
            endpoint: thala_domain::agent::ApiEndpointKind::GoogleVertex,
            base_url: "https://vertex.invalid".into(),
            models: vec!["gemini-4-argon".into()],
            key_file: "vertex.json".into(),
            unit_kind: thala_domain::budget::BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(1),
            budget_version: 1,
            provider_env: BTreeMap::new(),
        });
    for provider in [
        thala_domain::trial::ProviderKind::GoogleVertex,
        thala_domain::trial::ProviderKind::Github,
    ] {
        for i in 0..6 {
            throttle_event(&conn, provider, now - 80 + i * 10);
        }
    }
    throttle_success(
        &conn,
        &claim,
        "vertex-success",
        ("pi", "gemini-4-argon", Some("vertex")),
        now - 55,
        "applied",
    );
    conn.execute(
        "INSERT INTO forge_etags(object_key, last_response, fetched_unix)
         VALUES ('provider:github', '\"fresh\"', ?1)",
        [now - 55],
    )
    .unwrap();
    assert_eq!(
        throttle_line(&site, "google_vertex"),
        "provider=google_vertex condition=open consecutive_429=3 cooling_until_unix=0 cooling_secs_total=0"
    );
    let line = throttle_line(&site, "github");
    assert!(
        line.starts_with(&format!(
            "provider=github condition=cooling consecutive_429=6 cooling_until_unix={} cooling_secs_total=",
            now - 30 + 300
        )),
        "{line}"
    );
    assert!((30..90).contains(&throttle_cooling_total(&line)), "{line}");
}

/// rv6 #1（編排者 10-29 裁決 (a)）：同一時間至多一筆未結束暫停。owner 手動或帳號耗盡暫停已開時，
/// Vertex 429 冷卻累計達門檻不得再開 provider_throttle span（否則 resume 永遠 REFUSED）；
/// resume 結束原暫停後若仍在限流，下一個 Core tick 才開新的 provider_throttle span。
#[cfg(unix)]
#[test]
fn m5_env3_open_suspension_absorbs_provider_throttle_until_resume() {
    for cause in ["manual", "external_exhaustion"] {
        let mut site = Site::new(true);
        site.config.core_uid = None;
        site.config.tick_interval_ms = 20;
        site.config.api_profiles.clear();
        site.config
            .api_profiles
            .push(thala_domain::agent::ApiProfileRecord {
                profile: "vertex".into(),
                endpoint: thala_domain::agent::ApiEndpointKind::GoogleVertex,
                base_url: "https://vertex.invalid".into(),
                models: vec!["gemini-4-argon".into()],
                key_file: "pi/vertex-key".into(),
                unit_kind: thala_domain::budget::BudgetUnitKind::KiloTokens,
                reserve_units_per_job: Units(1),
                budget_version: 1,
                provider_env: BTreeMap::new(),
            });
        // Core 啟動時依此建立 API budget；剩餘足夠，resume 不會把 Vertex 判為帳號耗盡。
        site.config
            .api_budget_limits
            .insert("vertex".into(), Units(1_000));
        let now = unix_now();
        let freeze = pi_only_freeze(&site);
        let conn = site_connection(&site);
        thala_store::write::install_measurement_freeze(&conn, &freeze, now - 8_000).unwrap();
        if cause == "manual" {
            let out = run_envelope(
                &site,
                &["envelope", "suspend", "--reason", "owner 手動暫停"],
            );
            assert_eq!(
                out.status.code(),
                Some(0),
                "{cause}: {}",
                envelope_stderr(&out)
            );
        } else {
            thala_store::write::start_suspension_if_none(
                &conn,
                SuspensionCauseKind::ExternalExhaustion,
                "帳號層級額度耗盡（試跑自身未達上限），自動暫停",
                now,
            )
            .unwrap();
        }
        // Vertex 每 60 秒一次 429：第 6 次起每次各開 300 秒冷卻且首尾相接，累計 7261 秒 ≥ 7200；
        // 最後一次在 now-1，冷卻延續到 now+299，涵蓋兩次 Core tick 與其間的 resume。
        for k in 0..=126 {
            throttle_event(
                &conn,
                thala_domain::trial::ProviderKind::GoogleVertex,
                now - 7_561 + k * 60,
            );
        }
        let core_tick = |instance: &str| {
            let mut core =
                common::core_loop::spawn_core(&site.runtime, &site.config, instance).unwrap();
            core.wait_for_first_tick()
                .unwrap_or_else(|error| panic!("{cause}: {error}\n{}", core.stderr_diagnostics()));
            core.request_stop().unwrap();
            let status = core.wait().unwrap();
            let stderr = core.stderr_diagnostics();
            assert!(status.success(), "{cause}: {status}\n{stderr}");
            assert!(!stderr.contains("Core tick failed"), "{cause}: {stderr}");
        };

        core_tick("rv6-1-throttle");
        let spans = suspension_rows(&conn);
        assert_eq!(
            spans.len(),
            1,
            "{cause}: 已有未結束暫停時不得再開 provider_throttle：{spans:?}"
        );
        assert_eq!(spans[0].1, cause, "{spans:?}");
        assert!(spans[0].3.is_none(), "{cause}: {spans:?}");

        let resumed = run_envelope_report(
            &site,
            &["envelope", "resume", "--note", "額度已恢復，限流另計"],
            &[],
        );
        assert_eq!(
            resumed.status.code(),
            Some(0),
            "{cause}: resume 必須成功：{}",
            envelope_stderr(&resumed)
        );
        let spans = suspension_rows(&conn);
        assert_eq!(spans.len(), 1, "{cause}: {spans:?}");
        assert!(spans[0].3.is_some(), "{cause}: 原暫停必須結束：{spans:?}");

        core_tick("rv6-1-next-tick");
        let spans = suspension_rows(&conn);
        assert_eq!(
            spans.len(),
            2,
            "{cause}: 仍在限流，下一 tick 必須開新 span：{spans:?}"
        );
        assert!(
            spans.iter().any(|row| row.1 == cause && row.3.is_some()),
            "{cause}: {spans:?}"
        );
        let open: Vec<_> = spans.iter().filter(|row| row.3.is_none()).collect();
        assert_eq!(open.len(), 1, "{cause}: {spans:?}");
        assert_eq!(open[0].1, "provider_throttle", "{cause}: {spans:?}");
    }
}

// 再審 #7：Claude 週額度以 T0 校準的每模型千 token／basis point 換算；未校準不得開跑。
fn claude_weekly_freeze(
    mut freeze: MeasurementFreezeRecord,
    limit: u16,
    rate: Option<u64>,
) -> MeasurementFreezeRecord {
    freeze.envelope.per_harness = vec![HarnessEnvelopeRecord {
        harness: HarnessKind::Claude,
        model: Some("claude-haiku-5-5".into()),
        profile: None,
        limit: EnvelopeLimitKind::WeeklyQuotaBasisPoints(limit),
        share_basis_points: None,
    }];
    freeze.envelope.claude_kilo_tokens_per_basis_point.clear();
    if let Some(rate) = rate {
        // 經實際凍結 JSON 邊界讀回，不能只在記憶體中設值而避開可持久化契約。
        let mut wire = serde_json::to_value(&freeze).unwrap();
        wire["envelope"]["claude_kilo_tokens_per_basis_point"] = json!([
            [{"harness": "claude", "model": "claude-haiku-5-5"}, rate],
            [{"harness": "claude", "model": "claude-sonnet-5-5"}, 1],
            [{"harness": "claude", "model": "reviewer-model"}, 1]
        ]);
        freeze = serde_json::from_value(wire).expect("授權的每模型凍結換算欄位應可讀回");
    }
    freeze.freeze_digest = freeze_digest(&freeze);
    freeze
}

#[test]
fn m5_pre3_claude_weekly_quota_uses_frozen_model_rate_and_rounds_up() {
    // 312,000 tokens = 312 kilo tokens；每 basis point 5 kilo tokens → 63 bp。
    for (limit, want) in [(62, "fail"), (63, "pass")] {
        let site = Site::new(true);
        let mut bundle = FreezeBundle::valid(&site);
        bundle.freeze = claude_weekly_freeze(bundle.freeze, limit, Some(5));
        bundle.freeze.envelope.per_harness = complete_route_envelope_rows(
            RouteVersionKind::Full,
            bundle.freeze.envelope.per_harness.clone(),
        );
        bundle.reseal();
        let (installed, rows) = attempt(&site, &bundle);
        assert_installed(&installed, rows, "Claude weekly freeze");
        record_egress_sample(&site, unix_ms());
        let view = preflight_view(&site, &preflight_host(&site));
        assert_eq!(preflight_check(&view, "quota_snapshot").0, want, "{view}");
    }
}

#[test]
fn m5_pre3_claude_weekly_quota_missing_or_zero_model_rate_fails() {
    for rate in [None, Some(0)] {
        let site = Site::new(true);
        let mut freeze = claude_weekly_freeze(FreezeBundle::valid(&site).freeze, 6_000, rate);
        freeze.envelope.per_harness = complete_route_envelope_rows(
            RouteVersionKind::Full,
            freeze.envelope.per_harness.clone(),
        );
        freeze.freeze_digest = freeze_digest(&freeze);
        install_freeze_direct(&site, &freeze);
        let view = preflight_view(&site, &preflight_host(&site));
        let (outcome, detail) = preflight_check(&view, "quota_snapshot");
        assert_eq!(outcome, "fail", "{view}");
        assert!(detail.contains("envelope"), "{detail}");
    }
}

#[test]
fn m5_env7_claude_weekly_usage_uses_job_tokens_and_account_only_hard_stops() {
    let template = open_in_memory().unwrap();
    let repo = ClaimFactsBuilder::new("cov-root")
        .build()
        .claim
        .repo
        .to_string();
    let mut freeze = claude_weekly_freeze(lane_freeze(&template, &repo), 4, Some(4));
    freeze.envelope.per_harness.push(HarnessEnvelopeRecord {
        harness: HarnessKind::Pi,
        model: Some("gemini-4-argon".into()),
        profile: Some("vertex".into()),
        limit: EnvelopeLimitKind::Requests(100),
        share_basis_points: None,
    });
    // 隔離計量的反例 job 也須有自己的包絡列；各為 10%，不得併入第一列或觸發暫停。
    freeze.envelope.per_harness.extend([
        HarnessEnvelopeRecord {
            harness: HarnessKind::Claude,
            model: Some("reviewer-model".into()),
            profile: None,
            limit: EnvelopeLimitKind::KiloTokens(10_000),
            share_basis_points: None,
        },
        HarnessEnvelopeRecord {
            harness: HarnessKind::Pi,
            model: Some("claude-haiku-5-5".into()),
            profile: None,
            limit: EnvelopeLimitKind::KiloTokens(10_000),
            share_basis_points: None,
        },
    ]);
    let mut input = thala_testkit::m5_input::claim_builder();
    input.builders.retain(|m| m.harness == "pi");
    for (harness, name, builder) in [
        ("claude", "claude-haiku-5-5", true),
        ("claude", "reviewer-model", false),
        ("pi", "claude-haiku-5-5", false),
    ] {
        let model = thala_testkit::m5_input::model(harness, name);
        if builder {
            input.builders.push(model.clone());
        } else {
            input.planners.push(model.clone());
        }
        input.required_routes.push(model.clone());
        input.tier_set.entries.push(ModelCapabilityRecord {
            agent_model: model,
            tier: CapabilityTierKind::Tier1,
            evidence_source: CapabilityEvidenceKind::OwnerAssignment,
            evidence_revision: "fixture".into(),
        });
    }
    thala_testkit::m5_input::attach(&mut freeze, input);
    freeze.freeze_digest = freeze_digest(&freeze);
    let conn = open_in_memory().unwrap();
    thala_store::write::install_measurement_freeze(&conn, &freeze, 500).unwrap();
    let workflow: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
    ))
    .unwrap();
    let lane = thala_store::write::open_measurement_lane(
        &conn,
        LaneKind::Coverage,
        "Claude envelope",
        None,
        "so-1",
        1_000,
    )
    .unwrap();
    let claim = submit_coverage(&conn, &freeze, &workflow, &lane.lane_id, 1).unwrap();
    trial_job(
        &conn,
        &claim,
        "claude-a",
        ("claude", "claude-haiku-5-5", None),
        1_001,
        "terminal",
    );
    trial_job(
        &conn,
        &claim,
        "claude-b",
        ("claude", "claude-haiku-5-5", None),
        2_001,
        "terminal",
    );
    // 不同模型及 harness 的 token 不得併入本列。
    trial_job(
        &conn,
        &claim,
        "other-model",
        ("claude", "reviewer-model", None),
        1_000_000,
        "terminal",
    );
    trial_job(
        &conn,
        &claim,
        "other-harness",
        ("pi", "claude-haiku-5-5", None),
        1_000_000,
        "terminal",
    );
    // 與 pi 相同：逐 job 千 token 向上取整後合計 = 2 + 3 = 5；ceil(5 / 4) = 2 週額度 bp。
    // 包絡為 4 週額度 bp，所以試跑占包絡 50%（view 以 10,000 表示 100%）。
    let views = envelope_observe_tick(&conn, 20_000, &[], 0, &[]).expect("Claude observation");
    assert_eq!(views[0].trial_used_basis_points, 5_000);
    assert_eq!(views[0].condition, EnvelopeCondition::Within);
    assert!(!intake_closed(&conn));
    let views =
        envelope_observe_tick(&conn, 20_400, &builder_accounts_exhausted(), 0, &[]).unwrap();
    assert_eq!(views[0].trial_used_basis_points, 5_000);
    assert!(views[0].account_exhausted);
    assert_eq!(views[0].condition, EnvelopeCondition::Suspended);
    assert!(intake_closed(&conn));
    let spans = thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest).unwrap();
    assert_eq!(spans[0].1, SuspensionCauseKind::ExternalExhaustion);
}

#[test]
fn m5_env4_claude_weekly_control_tokens_share_pool_before_rounding() {
    let site = Site::new(true);
    let freeze = claude_weekly_freeze(FreezeBundle::valid(&site).freeze, 4, Some(4));
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);
    let mut control = control_sample(ArmKind::DirectSubagent, 8_001);
    control.agent_model = AgentModel {
        harness: "claude".into(),
        model: "claude-haiku-5-5".into(),
    };
    // ceil(8,001 / 1000) = 9 kilo tokens；ceil(9 / 4) = 3 bp → 包絡 75%。
    let views = envelope_observe_tick(&conn, 20_000, &[], 0, &[control.clone()]).unwrap();
    assert_eq!(views[0].trial_used_basis_points, 7_500);
    assert!(!intake_closed(&conn));
    // 合計後進位：ceil((9 + 3) / 4) = 3；不得各臂先進位而誤算成 3 + 1 = 4。
    let views = envelope_observe_tick(&conn, 20_200, &[], 3, &[control.clone()]).unwrap();
    assert_eq!(views[0].trial_used_basis_points, 7_500);
    assert!(!intake_closed(&conn));
    // 額外試跑用量 4 kilo tokens 與對照臂共池：ceil((9 + 4) / 4) = 4 bp → 暫停。
    let views = envelope_observe_tick(&conn, 20_400, &[], 4, &[control]).unwrap();
    assert_eq!(views[0].trial_used_basis_points, 10_000);
    assert_eq!(views[0].condition, EnvelopeCondition::Suspended);
    assert!(intake_closed(&conn));
    let spans = thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest).unwrap();
    assert_eq!(spans[0].1, SuspensionCauseKind::EnvelopeTrialUsage);
}

#[test]
fn m5_env7_claude_weekly_missing_or_zero_model_rate_closes_intake() {
    for rate in [None, Some(0)] {
        let site = Site::new(true);
        let freeze = claude_weekly_freeze(FreezeBundle::valid(&site).freeze, 6_000, rate);
        install_freeze_direct(&site, &freeze);
        let conn = site_connection(&site);
        assert!(!intake_closed(&conn));
        assert!(envelope_observe_tick(&conn, 20_000, &[], 0, &[]).is_err());
        assert!(intake_closed(&conn), "缺少有效換算基準必須關閉 intake");
        let gates = thala_store::facts::load_dispatch_gates(&conn).unwrap();
        assert!(!thala_domain::release::launch_allowed(&gates));
        assert!(
            harness_observations(&conn).unwrap().is_empty(),
            "無基準不得寫出 0 用量觀測"
        );
    }
}

#[test]
fn m5_env4_claude_weekly_unspecified_model_pools_each_model_with_its_own_rate() {
    let site = Site::new(true);
    let mut freeze = claude_weekly_freeze(FreezeBundle::valid(&site).freeze, 4, Some(4));
    freeze.envelope.per_harness[0].model = None;
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);
    let mut haiku = control_sample(ArmKind::DirectSubagent, 4_001);
    haiku.agent_model = AgentModel {
        harness: "claude".into(),
        model: "claude-haiku-5-5".into(),
    };
    let mut reviewer = haiku.clone();
    reviewer.agent_model.model = "reviewer-model".into();
    reviewer.input_tokens = 1_000;
    // Haiku ceil(5 / 4) + reviewer ceil(1 / 1) = 3 週額度 bp，共用 4 bp 包絡。
    let views = envelope_observe_tick(&conn, 20_000, &[], 0, &[haiku, reviewer.clone()]).unwrap();
    assert_eq!(views[0].trial_used_basis_points, 7_500);
    assert!(!intake_closed(&conn));
    reviewer.agent_model.model = "uncalibrated-model".into();
    assert!(envelope_observe_tick(&conn, 20_400, &[], 0, &[reviewer]).is_err());
    assert!(intake_closed(&conn), "實際用量模型缺校準時必須關 intake");
}

/// 審查 #4：同 harness／profile、不同 model 的兩列 Claude 包絡，歷史最大比例只能由同一列累計。
/// haiku 用到 90%、sonnet 只用到 10%；下一 tick sonnet 不得被提高為 90%（§4.8 model 分列、§9.6 自身用量口徑）。
#[test]
fn m5_env4_distinct_claude_model_rows_keep_separate_high_water() {
    let site = Site::new(true);
    let mut freeze = claude_weekly_freeze(FreezeBundle::valid(&site).freeze, 100, Some(4));
    freeze.envelope.per_harness.push(HarnessEnvelopeRecord {
        harness: HarnessKind::Claude,
        model: Some("claude-sonnet-5-5".into()),
        profile: None,
        limit: EnvelopeLimitKind::WeeklyQuotaBasisPoints(100),
        share_basis_points: None,
    });
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let claim = submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
    let conn = site_connection(&site);
    // haiku 360 kilo tokens ÷ 4 = 90 bp → 9000；sonnet 10 kilo tokens ÷ 1 = 10 bp → 1000。
    trial_job(
        &conn,
        &claim,
        "haiku",
        ("claude", "claude-haiku-5-5", None),
        360_000,
        "terminal",
    );
    trial_job(
        &conn,
        &claim,
        "sonnet",
        ("claude", "claude-sonnet-5-5", None),
        10_000,
        "terminal",
    );
    let first = envelope_observe_tick(&conn, 20_000, &[], 0, &[]).unwrap();
    assert_eq!(
        first
            .iter()
            .map(|view| view.trial_used_basis_points)
            .collect::<Vec<_>>(),
        vec![9_000, 1_000]
    );
    let second = envelope_observe_tick(&conn, 20_400, &[], 0, &[]).unwrap();
    assert_eq!(second[0].trial_used_basis_points, 9_000);
    assert_eq!(
        second[1].trial_used_basis_points, 1_000,
        "sonnet 列不得繼承 haiku 列的歷史高水位"
    );
}

/// 審查 #4（恢復路徑）：同 harness／profile、不同 model 的 Claude 列，恢復時的「累計不得下降」只比同一列。
#[test]
fn m5_env3_resume_keeps_distinct_claude_model_high_water_separate() {
    let site = Site::new(true);
    let mut freeze = claude_weekly_freeze(FreezeBundle::valid(&site).freeze, 100, Some(4));
    freeze.envelope.per_harness.push(HarnessEnvelopeRecord {
        harness: HarnessKind::Claude,
        model: Some("claude-sonnet-5-5".into()),
        profile: None,
        limit: EnvelopeLimitKind::WeeklyQuotaBasisPoints(100),
        share_basis_points: None,
    });
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);
    let view = |model: &str, used_bp: u32, condition: EnvelopeCondition, observed_unix: u64| {
        thala_domain::trial::EnvelopeUsageView {
            harness: HarnessKind::Claude,
            profile: None,
            model: Some(model.into()),
            trial_used_basis_points: used_bp,
            account_exhausted: false,
            condition,
            observed_unix,
        }
    };
    for observed in [
        view("claude-haiku-5-5", 9_000, EnvelopeCondition::Warn, 20_000),
        view(
            "claude-sonnet-5-5",
            1_000,
            EnvelopeCondition::Within,
            20_000,
        ),
    ] {
        thala_store::write::record_envelope_observation(&conn, &observed).unwrap();
    }
    let span =
        thala_store::write::start_suspension(&conn, SuspensionCauseKind::Manual, "manual", 20_100)
            .unwrap();
    let seq = resume_seq(&conn);
    thala_store::write::resume_suspension(
        &conn,
        (&freeze.freeze_digest, &span, seq),
        "resume",
        None,
        20_400,
        |_, _| {
            Ok(vec![
                view("claude-haiku-5-5", 9_000, EnvelopeCondition::Warn, 20_400),
                view(
                    "claude-sonnet-5-5",
                    1_000,
                    EnvelopeCondition::Within,
                    20_400,
                ),
            ])
        },
    )
    .expect("sonnet 列不得被 haiku 列的歷史高水位拒絕恢復");
}

#[test]
fn m5_pre3_claude_weekly_unspecified_model_uses_conservative_frozen_rate() {
    for (limit, want) in [(311, "fail"), (312, "pass")] {
        let site = Site::new(true);
        let mut freeze = claude_weekly_freeze(FreezeBundle::valid(&site).freeze, limit, Some(4));
        freeze.envelope.per_harness[0].model = None;
        freeze.envelope.per_harness = complete_route_envelope_rows(
            RouteVersionKind::Full,
            freeze.envelope.per_harness.clone(),
        );
        freeze.freeze_digest = freeze_digest(&freeze);
        install_freeze_direct(&site, &freeze);
        let view = preflight_view(&site, &preflight_host(&site));
        // 312 kilo tokens 按最保守的 reviewer 每 bp 1 kilo token 估計。
        assert_eq!(preflight_check(&view, "quota_snapshot").0, want, "{view}");
    }
}

#[test]
fn m5_pre3_claude_weekly_unspecified_model_rejects_missing_route_model_rate() {
    let site = Site::new(true);
    let mut freeze = claude_weekly_freeze(FreezeBundle::valid(&site).freeze, 6_000, Some(4));
    freeze.envelope.per_harness[0].model = None;
    freeze.envelope.per_harness =
        complete_route_envelope_rows(RouteVersionKind::Full, freeze.envelope.per_harness.clone());
    freeze
        .envelope
        .claude_kilo_tokens_per_basis_point
        .remove(&AgentModel {
            harness: "claude".into(),
            model: "claude-haiku-5-5".into(),
        });
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let view = preflight_view(&site, &preflight_host(&site));
    assert_eq!(preflight_check(&view, "quota_snapshot").0, "fail", "{view}");
}

/// 第五次審查 #4：兩個 suspend 同時進來，只有一筆未結束 span；resume 能成功結束它。
#[test]
fn m5_env_concurrent_suspend_opens_single_span_and_resume_succeeds() {
    let site = Site::new(true);
    let freeze = FreezeBundle::valid(&site).freeze;
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);

    // 先寫一次設定，再讓兩個 CLI 共讀；common::cli::run 會重寫同一路徑，
    // 並行使用會讓其中一個 CLI 讀到截斷中的 JSON，在進入 suspend 前就失敗。
    let config_path = common::cli::write_config(&site.runtime, &site.config).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let outputs = std::thread::scope(|scope| {
        let handles: Vec<_> = ["並行甲", "並行乙"]
            .into_iter()
            .map(|reason| {
                let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
                command
                    .arg("--config")
                    .arg(&config_path)
                    .args(["trial", "envelope", "suspend", "--reason", reason])
                    .env_clear()
                    .envs(&site.config.inherited_env)
                    .env("HOME", &site.config.paths.credential_source_home)
                    .env("USERPROFILE", &site.config.paths.credential_source_home)
                    .current_dir(site.runtime.root.path());
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    command.output().expect("run concurrent suspend")
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("suspend thread"))
            .collect::<Vec<_>>()
    });
    let ok = outputs
        .iter()
        .filter(|output| output.status.code() == Some(0))
        .count();
    assert_eq!(ok, 1, "只應有一個 suspend 成功：{outputs:?}");
    for output in outputs.iter().filter(|o| o.status.code() != Some(0)) {
        assert!(
            envelope_stderr(output).contains("REFUSED"),
            "失敗者應為 REFUSED：{}",
            envelope_stderr(output)
        );
    }
    let spans_before_resume =
        thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest).unwrap();
    let open = spans_before_resume
        .iter()
        .filter(|row| row.3.is_none())
        .count();
    assert_eq!(open, 1);
    assert!(intake_closed(&conn));

    let before_resume_unix = unix_now();
    let resumed = run_envelope_report(&site, &["envelope", "resume", "--note", "並行後恢復"], &[]);
    let after_resume_unix = unix_now();
    assert_eq!(
        resumed.status.code(),
        Some(0),
        "resume: {}; spans_before={spans_before_resume:?}; spans_after={:?}; \
         before_resume_unix={before_resume_unix}; after_resume_unix={after_resume_unix}",
        envelope_stderr(&resumed),
        thala_store::facts::load_suspension_spans(&conn, &freeze.freeze_digest).unwrap(),
    );
    assert!(suspension_rows(&conn).iter().all(|row| row.3.is_some()));
}

// ---- WP4-L1：`thala submit --lane／--spec-input` 接線與 status 的 lane（§4.15a WP5 第 1 點、§13.3 J15、命令表）----

/// 同 [`git_output`]，另經 stdin 交付 `input`（`git mktree` 用）。
fn git_output_with_stdin(runtime: &common::TestRuntime, args: &[&str], input: &str) -> String {
    let mut child = git_command(runtime, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn git in test repo");
    child
        .stdin
        .take()
        .expect("git stdin")
        .write_all(input.as_bytes())
        .expect("寫入 git stdin");
    let output = child.wait_with_output().expect("wait git");
    assert!(
        output.status.success(),
        "git {args:?} 失敗：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("git 輸出為 UTF-8")
        .trim()
        .to_owned()
}

/// 把登記清單放進站台的 `/etc/thala/m5-exit/issues.json` 替身（J14 的 config bind；實作期修訂，WP4 review7 #4）。
fn publish_config_registry(site: &Site, issues: &Value) {
    let dir = config_bundle_dir(&site.runtime);
    fs::create_dir_all(&dir).expect("建立 config m5-exit");
    fs::write(
        dir.join("issues.json"),
        serde_json::to_vec_pretty(issues).expect("issues JSON"),
    )
    .expect("寫入 config issues.json");
}

/// 以 plumbing 建立（或改寫）受管 repo 的凍結 evidence 分支：tip 只含 `docs/m5-exit/issues.json`（§5.3 第 1 點）。
/// review7 #4 後 submit 不再讀這裡；只用來證明登記清單的來源已改為 config bind。
fn publish_evidence_registry(site: &Site, branch: &str, issues: &Value) {
    let runtime = &site.runtime;
    let file = runtime.root.path().join("evidence-issues.json");
    fs::write(
        &file,
        serde_json::to_vec_pretty(issues).expect("issues JSON"),
    )
    .expect("寫入 evidence issues.json");
    let blob = git_output(
        runtime,
        &["hash-object", "-w", file.to_str().expect("UTF-8 路徑")],
    );
    let exit_dir = git_output_with_stdin(
        runtime,
        &["mktree"],
        &format!("100644 blob {blob}\tissues.json\n"),
    );
    let docs = git_output_with_stdin(
        runtime,
        &["mktree"],
        &format!("040000 tree {exit_dir}\tm5-exit\n"),
    );
    let root = git_output_with_stdin(runtime, &["mktree"], &format!("040000 tree {docs}\tdocs\n"));
    let commit = git_output(
        runtime,
        &["commit-tree", &root, "-m", "m5 evidence registry"],
    );
    git_output(
        runtime,
        &["update-ref", &format!("refs/heads/{branch}"), &commit],
    );
}

/// 出貨 SatisfyUntilDone（cohort／development）workflow。
fn development_workflow() -> Workflow {
    serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .expect("satisfy_until_done workflow")
}

/// 非 development 的內建 workflow，用來提交 coverage 與 spec 輸入。調查研究要列出子 claim，這裡不需要。
fn research_workflow() -> Workflow {
    serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/generate_select.json"
    ))
    .expect("generate_select workflow")
}

/// CLI 提交用的 SubmitRecord（claim id＝`name`，spec／budget id 依名稱各自獨立）。`freeze` 為 Some 時授權綁其
/// digest，repo／target 取凍結的 target_repo／trial_branch；None 時沿用 builder 的 repo 與分支（無凍結的 M4 形狀）。
fn cli_record(
    name: &str,
    workflow: &Workflow,
    freeze: Option<&MeasurementFreezeRecord>,
    issue: Option<String>,
) -> SubmitRecord {
    let facts = ClaimFactsBuilder::new(name).build();
    let mut spec = facts.spec.clone();
    spec.id = SpecId::from(format!("spec-{name}"));
    // 任務類型要和流程相符，否則送件需要附理由。
    if workflow.kind == thala_domain::workflow::WorkflowKind::GenerateSelect {
        spec.jev_fields.task_class = Some(thala_domain::workflow::TaskClass::RefactorAlternatives);
    }
    let mut authorization = facts.authorization.clone();
    authorization.measurement_freeze = freeze.map(|freeze| freeze.freeze_digest);
    if let Some(input) = freeze.and_then(|f| f.measurement_input.as_ref()) {
        authorization.allowed_agent_models = input.required_routes.clone();
    }
    let (repo, target_branch) = match freeze {
        Some(freeze) => (freeze.target_repo.clone(), freeze.trial_branch.clone()),
        None => (
            facts.claim.repo.as_ref().to_owned(),
            facts.claim.target_branch.as_ref().to_owned(),
        ),
    };
    SubmitRecord {
        claim: facts.claim.id.clone(),
        issue,
        repo,
        target_branch,
        spec,
        authorization,
        budget: Budget::new(
            BudgetId::from(format!("budget-{name}")),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .expect("budget"),
        workflow: workflow.kind,
    }
}

/// 以 CLI 執行 `thala submit --file <record> <extra>…`。
fn run_submit(site: &Site, record: &SubmitRecord, extra: &[&str]) -> Output {
    let file = site
        .runtime
        .root
        .path()
        .join(format!("submit-{}.json", record.claim));
    fs::write(
        &file,
        serde_json::to_vec_pretty(record).expect("SubmitRecord JSON"),
    )
    .expect("寫入提交檔");
    let mut args = vec!["submit", "--file", file.to_str().expect("UTF-8 路徑")];
    args.extend_from_slice(extra);
    common::cli::run(&site.runtime, &site.config, &args).expect("run thala submit")
}

/// 提交成功（退出 0）。
fn assert_submitted(output: &Output, case: &str) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "{case} 應提交成功：{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// 站台 state db 的唯讀連線（CLI 子行程執行前即釋放）。
fn site_read(site: &Site) -> thala_store::connection::StoreConnectionReceipt {
    thala_store::connection::open_read_only(common::cli::state_db(&site.config))
        .expect("開啟測試 state db")
}

/// 提交被拒：退出 3、stderr 標 `REFUSED`，且該 claim 沒有寫入任何列。
fn assert_submit_refused(site: &Site, output: &Output, claim: &str, case: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(3),
        "{case} 應 REFUSED（退出 3）：{stderr}"
    );
    assert!(
        stderr.contains("REFUSED"),
        "{case} 的 stderr 應標 REFUSED：{stderr}"
    );
    let rows: i64 = site_read(site)
        .query_row(
            "SELECT COUNT(*) FROM claims WHERE claim_id = ?1",
            [claim],
            |row| row.get(0),
        )
        .expect("計算 claim 列");
    assert_eq!(rows, 0, "{case} 不得寫入 claim");
}

/// 以 CLI 開一個 lane，回傳新 lane 的 lane_id。
fn open_cli_lane(site: &Site, kind: &str, extra: &[&str]) -> String {
    let before = lanes_at(&site.config).len();
    let mut args = vec![
        "lane",
        "open",
        "--kind",
        kind,
        "--reason",
        "WP4-L1 提交測試",
        "--signoff",
        "so-1",
    ];
    args.extend_from_slice(extra);
    let output = run_lane(&site.runtime, &site.config, &args);
    assert_eq!(
        output.status.code(),
        Some(0),
        "lane open：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lanes = lanes_at(&site.config);
    assert_eq!(lanes.len(), before + 1, "lane open 應寫一列");
    lanes
        .last()
        .map(|lane| lane.lane_id.clone())
        .expect("新 lane")
}

/// `thala status --claim C --json` 的該 claim 項（monitor 未啟動，CLI 降級讀唯讀快照）；先補一筆 derived view。
fn status_claim_json(site: &Site, claim: &str) -> Value {
    {
        let conn = site_connection(site);
        let seq: i64 = conn
            .query_row(
                "SELECT next - 1 FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .expect("讀 facts 序號");
        let view = common::monitor::derived_view(
            ClaimId::from(claim),
            u64::try_from(seq).expect("facts 序號非負"),
        );
        thala_store::write::persist_derived_view(&conn, &view).expect("寫入 derived view");
    }
    let output = common::cli::run(
        &site.runtime,
        &site.config,
        &["status", "--claim", claim, "--json"],
    )
    .expect("run thala status");
    assert_eq!(
        output.status.code(),
        Some(0),
        "status：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let view: Value = serde_json::from_slice(&output.stdout).expect("status JSON");
    assert_eq!(view["claims"].as_array().map(Vec::len), Some(1), "{view}");
    view["claims"][0].clone()
}

/// WP4-L1：`--lane` 在提交交易內寫 `claim_lanes`（並照常寫 `claim_clock`），`status --json` 出現該 lane。
#[test]
fn m5_wp4_l1_submit_lane_writes_claim_lane_and_status_lists_lane() {
    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&output, rows, "安裝凍結");
    let lane = open_cli_lane(&site, "coverage", &[]);
    let (freeze, _) = site_active_freeze(&site);
    let record = cli_record("cli-cov-1", &research_workflow(), Some(&freeze), None);

    let output = run_submit(&site, &record, &["--lane", lane.as_str()]);
    assert_submitted(&output, "coverage lane 提交");
    {
        let conn = site_read(&site);
        assert_eq!(
            thala_store::facts::load_claim_lane(&conn, &record.claim)
                .expect("讀 claim lane")
                .as_deref(),
            Some(lane.as_str()),
            "claim_lanes 應登記該 lane"
        );
        assert!(
            thala_store::facts::load_claim_clock(&conn, &record.claim)
                .expect("讀 claim_clock")
                .is_some(),
            "提交交易應寫 claim_clock"
        );
    }
    let status = status_claim_json(&site, "cli-cov-1");
    assert_eq!(status["lane"], json!(lane), "status 應列出 lane：{status}");
    let text = common::cli::run(
        &site.runtime,
        &site.config,
        &["status", "--claim", "cli-cov-1", "--text"],
    )
    .expect("run thala status --text");
    assert!(
        String::from_utf8_lossy(&text.stdout).contains(&format!("lane：{lane}")),
        "文字 status 應列出 lane：{}",
        String::from_utf8_lossy(&text.stdout)
    );
}

/// WP4-L1：未開、已關或已達 `lane_caps` 的 lane → `REFUSED`（退出 3），不寫任何列（F-LNE2、F-LNE4 的 CLI 半邊）。
#[test]
fn m5_wp4_l1_submit_lane_unknown_closed_or_over_cap_refused() {
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    bundle.freeze.lane_caps.insert(LaneKind::Coverage, 1);
    bundle.reseal();
    let (output, rows) = attempt(&site, &bundle);
    assert_installed(&output, rows, "安裝 coverage cap＝1 的凍結");
    let (freeze, _) = site_active_freeze(&site);
    let workflow = research_workflow();

    let unknown = cli_record("cli-lane-unknown", &workflow, Some(&freeze), None);
    let output = run_submit(&site, &unknown, &["--lane", "lane-999"]);
    assert_submit_refused(&site, &output, "cli-lane-unknown", "未登記的 lane");

    let lane = open_cli_lane(&site, "coverage", &[]);
    let first = cli_record("cli-lane-first", &workflow, Some(&freeze), None);
    assert_submitted(
        &run_submit(&site, &first, &["--lane", lane.as_str()]),
        "cap 內第 1 張",
    );
    let over = cli_record("cli-lane-over", &workflow, Some(&freeze), None);
    let output = run_submit(&site, &over, &["--lane", lane.as_str()]);
    assert_submit_refused(&site, &output, "cli-lane-over", "超過 lane_caps");

    let closed = open_cli_lane(&site, "coverage", &[]);
    let output = run_lane(
        &site.runtime,
        &site.config,
        &["lane", "close", "--lane", closed.as_str()],
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let late = cli_record("cli-lane-closed", &workflow, Some(&freeze), None);
    let output = run_submit(&site, &late, &["--lane", closed.as_str()]);
    assert_submit_refused(&site, &output, "cli-lane-closed", "已關閉的 lane");
    assert_eq!(
        thala_store::facts::load_measurement_lanes(&site_read(&site))
            .expect("讀 lane")
            .iter()
            .map(|(lane, claims)| (lane.lane_id.clone(), *claims))
            .collect::<Vec<_>>(),
        vec![(lane, 1), (closed, 0)],
        "只有 cap 內的一張掛上 lane"
    );
}

/// WP4-L1：`--spec-input B` 在提交交易內寫 `claim_spec_inputs`；B 未結案或不存在 → `REFUSED`；
/// 重複或格式錯為用法錯（退出 2）（F-WF3 的 CLI 半邊）。
#[test]
fn m5_wp4_l1_submit_spec_input_writes_claim_spec_inputs() {
    let site = Site::new(true);
    let research = cli_record("cli-research-b", &research_workflow(), None, None);
    assert_submitted(&run_submit(&site, &research, &[]), "research B");
    let development = development_workflow();

    let pending = cli_record("cli-dev-pending", &development, None, None);
    let output = run_submit(&site, &pending, &["--spec-input", "cli-research-b"]);
    assert_submit_refused(&site, &output, "cli-dev-pending", "B 尚未 done");
    let missing = cli_record("cli-dev-missing", &development, None, None);
    let output = run_submit(&site, &missing, &["--spec-input", "cli-no-such-claim"]);
    assert_submit_refused(&site, &output, "cli-dev-missing", "B 不存在");

    {
        let conn = site_connection(&site);
        thala_store::write::close_claim(
            &conn,
            &research.claim,
            &thala_domain::closure::Closure::Done(thala_domain::closure::DoneRecord {
                ship_candidate: thala_domain::ids::ShipCandidateId::from("ship-cli-research-b"),
                merge_operation: thala_domain::ids::OperationId::from("merge-cli-research-b"),
                merge_commit: CommitId::from("commit-cli-research-b"),
                closing_operations: Vec::new(),
            }),
            i64::try_from(unix_now()).expect("unix 秒"),
            60,
        )
        .expect("B 以 done 結案");
    }

    let twice = cli_record("cli-dev-twice", &development, None, None);
    let output = run_submit(
        &site,
        &twice,
        &[
            "--spec-input",
            "cli-research-b",
            "--spec-input",
            "cli-research-b",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(2),
        "重複 --spec-input 應為用法錯"
    );
    let unsafe_id = cli_record("cli-dev-unsafe", &development, None, None);
    let output = run_submit(&site, &unsafe_id, &["--spec-input", "../cli-research-b"]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "不安全的 claim id 應為用法錯"
    );

    let accepted = cli_record("cli-dev-ok", &development, None, None);
    let output = run_submit(&site, &accepted, &["--spec-input", "cli-research-b"]);
    assert_submitted(&output, "B done 後提交");
    let conn = site_read(&site);
    assert_eq!(
        thala_store::facts::load_claim_spec_inputs(&conn, &accepted.claim).expect("讀 spec 輸入"),
        vec![research.claim.clone()],
        "claim_spec_inputs 應登記 B"
    );
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM claim_spec_inputs", [], |row| {
            row.get(0)
        })
        .expect("計算 spec 輸入列");
    assert_eq!(rows, 1, "被拒與用法錯的提交不得留下 spec 輸入列");
}

/// WP4-L1：凍結有效時 `submit --smoke`（檔案與內建兩種）→ `REFUSED`（退出 3）；無凍結的同一狀態照常接受；
/// smoke 不接受 placement 旗標（用法錯）。
#[test]
fn m5_wp4_l1_smoke_submit_refused_while_freeze_active() {
    let close_intake = |site: &Site| {
        let conn = site_connection(site);
        thala_store::write::set_dispatch_gate(
            &conn,
            DispatchGateReason::IntakeClosed,
            "installer",
            "WP4-L1",
            true,
        )
        .expect("installer 關閉 intake");
    };

    let control = Site::new(true);
    close_intake(&control);
    let file = common::cli::write_submit(&control.runtime, "smoke-fixed", true).expect("smoke 檔");
    let output = common::cli::run(
        &control.runtime,
        &control.config,
        &[
            "submit",
            "--smoke",
            "--file",
            file.to_str().expect("UTF-8 路徑"),
        ],
    )
    .expect("run thala submit --smoke");
    assert_submitted(&output, "無凍結的 smoke");

    let site = Site::new(true);
    let (output, rows) = attempt(&site, &FreezeBundle::valid(&site));
    assert_installed(&output, rows, "安裝凍結");
    close_intake(&site);
    let file = common::cli::write_submit(&site.runtime, "smoke-fixed", true).expect("smoke 檔");
    let file = file.to_str().expect("UTF-8 路徑");
    let output = common::cli::run(
        &site.runtime,
        &site.config,
        &["submit", "--smoke", "--file", file],
    )
    .expect("run thala submit --smoke");
    assert_submit_refused(&site, &output, "smoke-fixed", "凍結有效的 smoke 檔");
    let output = common::cli::run(
        &site.runtime,
        &site.config,
        &["submit", "--smoke", "--claim-id", "smoke-builtin"],
    )
    .expect("run thala submit --smoke --claim-id");
    assert_submit_refused(&site, &output, "smoke-builtin", "凍結有效的內建 smoke");
    for extra in [["--lane", "lane-1"], ["--spec-input", "smoke-fixed"]] {
        let mut args = vec!["submit", "--smoke", "--file", file];
        args.extend_from_slice(&extra);
        let output =
            common::cli::run(&site.runtime, &site.config, &args).expect("run thala submit");
        assert_eq!(
            output.status.code(),
            Some(2),
            "smoke 帶 {extra:?} 應為用法錯"
        );
    }
    let claims: i64 = site_read(&site)
        .query_row("SELECT COUNT(*) FROM claims", [], |row| row.get(0))
        .expect("計算 claim 列");
    assert_eq!(claims, 0, "凍結有效時 smoke 不得寫入任何 claim");
}

/// WP4-L1：凍結有效且無 lane 時，CLI 從 J14 的 config bind（容器內 `/etc/thala/m5-exit/issues.json`；實作期修訂，
/// WP4 review7 #4）讀登記清單（digest 須等於凍結）並套登記順序；讀不到或內容被改 → 只接受 RC 缺陷 issue
/// （F-ISS1、F-ISS2 的 CLI 半邊）。受管 repo 的 evidence 分支上即使有相符的清單也不採用。
#[test]
fn m5_wp4_l1_cli_submit_applies_registry_order_under_freeze() {
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    let (output, rows) = attempt(&site, &bundle);
    assert_installed(&output, rows, "安裝凍結");
    let (freeze, _) = site_active_freeze(&site);
    let workflow = development_workflow();
    let submit_issue = |number: u32| {
        let record = cli_record(
            &format!("cli-cohort-{number}"),
            &workflow,
            Some(&freeze),
            Some(number.to_string()),
        );
        run_submit(&site, &record, &[])
    };

    // config bind 尚無登記清單：登記 issue 也被拒，RC 缺陷 issue 仍可提交。
    assert_submit_refused(&site, &submit_issue(1), "cli-cohort-1", "無登記清單");
    // evidence 分支上的相符清單不是來源（review7 #4）。
    publish_evidence_registry(&site, &freeze.evidence_branch, &bundle.issues);
    assert_submit_refused(
        &site,
        &submit_issue(1),
        "cli-cohort-1",
        "只有 evidence 分支的清單",
    );
    let output = run_issue(
        &site,
        &[
            "add-rc-defect",
            "--issue",
            "42",
            "--reason",
            "試跑中發現的 RC 缺陷",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_submitted(&submit_issue(42), "RC 缺陷 issue");

    publish_config_registry(&site, &bundle.issues);
    assert_submit_refused(
        &site,
        &submit_issue(2),
        "cli-cohort-2",
        "跳號（1 未提交也未 skip）",
    );
    assert_submitted(&submit_issue(1), "登記第 1 筆");
    assert_submitted(&submit_issue(2), "登記第 2 筆");
    assert_submit_refused(&site, &submit_issue(99), "cli-cohort-99", "登記清單外");

    // config bind 的登記清單被改（拿掉 3）：digest 與凍結不符，不得據以放行 4。
    let mut tampered = bundle.issues.as_array().expect("issues 陣列").clone();
    tampered.retain(|row| row["issue"]["issue"] != json!("3"));
    publish_config_registry(&site, &Value::Array(tampered));
    assert_submit_refused(&site, &submit_issue(4), "cli-cohort-4", "登記清單遭改");
    publish_config_registry(&site, &bundle.issues);
    assert_submitted(&submit_issue(3), "還原後的第 3 筆");
    assert_eq!(
        thala_store::facts::load_claim_lane(&site_read(&site), &ClaimId::from("cli-cohort-3"))
            .expect("讀 claim lane"),
        None,
        "cohort claim 不掛 lane"
    );
}

/// WP4-L1：無凍結、無 lane、無 spec input 的提交與 M4 相同（輸出、無 lane／spec 輸入列）；status 無 lane 時
/// JSON 不含 `lane` 鍵；無凍結時帶 `--lane` → `REFUSED`；`--parent` 仍是未知參數（F-CHD1 的 CLI 半邊）。
#[test]
fn m5_wp4_l1_submit_without_freeze_matches_m4_and_status_omits_lane() {
    let site = Site::new(true);
    let workflow = development_workflow();
    let record = cli_record("cli-plain", &workflow, None, None);
    let output = run_submit(&site, &record, &[]);
    assert_submitted(&output, "M4 形狀的提交");
    let stdout: Value = serde_json::from_slice(&output.stdout).expect("submit JSON");
    assert_eq!(stdout, json!({"claim": "cli-plain", "訊息": "已提交"}));
    {
        let conn = site_read(&site);
        assert_eq!(
            thala_store::facts::load_claim_lane(&conn, &record.claim).expect("讀 claim lane"),
            None
        );
        assert!(
            thala_store::facts::load_claim_spec_inputs(&conn, &record.claim)
                .expect("讀 spec 輸入")
                .is_empty()
        );
        assert!(thala_store::facts::load_claim_clock(&conn, &record.claim)
            .expect("讀 claim_clock")
            .is_some());
    }
    let status = status_claim_json(&site, "cli-plain");
    assert!(
        status.get("lane").is_none(),
        "無 lane 時 status JSON 不得含 lane 鍵：{status}"
    );

    let laned = cli_record("cli-plain-lane", &workflow, None, None);
    let output = run_submit(&site, &laned, &["--lane", "lane-1"]);
    assert_submit_refused(&site, &output, "cli-plain-lane", "無凍結時帶 --lane");
    let child = cli_record("cli-plain-child", &workflow, None, None);
    let output = run_submit(&site, &child, &["--parent", "cli-plain"]);
    assert_eq!(output.status.code(), Some(2), "--parent 應為未知參數");
}

// ---- WP4 review7 #4：J14 install 綁 J13 preflight 證據（§5.2、J14；實作期修訂）----

/// install 拒絕時訊息須指向 J13 的補救命令。
fn assert_points_to_j13(output: &Output, case: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("thala-ctl m5 preflight"),
        "{case} 的拒絕訊息應指向 J13 `thala-ctl m5 preflight`：{stderr}"
    );
}

/// 凍結目錄最新的 preflight 證據（檔名 `preflight-YYYYMMDDTHHMMSSZ.json` 字典序最大者）必須 ready，且 build-id
/// 等於凍結的 `rc_build_id`；無證據、ready=false、build-id 不符或缺 → `REFUSED` 且不寫列；真 J13 全 PASS 的輸出 → 安裝。
#[test]
fn m5_frz_install_requires_ready_preflight_matching_build() {
    // 無證據（含只有名稱不合格的檔）→ REFUSED。
    let site = Site::new(true);
    let mut bundle = FreezeBundle::valid(&site);
    for (case, files) in [
        ("沒有 preflight 證據", Vec::new()),
        (
            "檔名不合 preflight-<ts>.json",
            vec![(
                "preflight-latest.json".to_owned(),
                ready_preflight_evidence(site.rc_build),
            )],
        ),
    ] {
        bundle.preflight = Some(files);
        let (output, rows) = attempt(&site, &bundle);
        assert_refused_without_row(&output, rows, case);
        assert_points_to_j13(&output, case);
    }

    // build-id 不符、或證據沒有 build-id（凍結前缺 HostFacts build_id）→ REFUSED。
    let mut flipped = site.rc_build.0 .0;
    flipped[0] ^= 1;
    let mut mismatched = ready_preflight_evidence(BuildId(Digest(flipped)));
    let mut missing = ready_preflight_evidence(site.rc_build);
    missing
        .as_object_mut()
        .expect("ReadinessView 物件")
        .remove("build_id");
    // ready=true 但 checks 含 fail（與 checks 不一致的證據）→ REFUSED。
    let mut inconsistent = ready_preflight_evidence(site.rc_build);
    inconsistent["checks"][0][1] = json!("fail");
    for (case, view) in [
        ("build-id 不符", mismatched.clone()),
        ("證據缺 build-id", missing),
        ("ready 與 checks 不一致", inconsistent),
    ] {
        bundle.preflight = Some(vec![(PREFLIGHT_EVIDENCE.to_owned(), view)]);
        let (output, rows) = attempt(&site, &bundle);
        assert_refused_without_row(&output, rows, case);
        assert_points_to_j13(&output, case);
    }

    // 真 J13 的 FAIL 輸出（無草稿、無 active 凍結 → 路由項 Fail）：ready=false → REFUSED。
    record_egress_sample(&site, unix_ms());
    let failed = preflight_view(&site, &preflight_host(&site));
    assert_eq!(failed["ready"], false, "{failed}");
    assert_eq!(
        failed["build_id"],
        json!(site.rc_build),
        "preflight 證據應帶 HostFacts 的 build-id：{failed}"
    );
    bundle.preflight = Some(vec![(PREFLIGHT_EVIDENCE.to_owned(), failed.clone())]);
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "preflight FAIL");
    assert_points_to_j13(&output, "preflight FAIL");

    // 最新者為準：舊的 ready、新的 FAIL → REFUSED（不得挑舊的通過證據）。
    bundle.preflight = Some(vec![
        (
            "preflight-20261029T000000Z.json".to_owned(),
            ready_preflight_evidence(site.rc_build),
        ),
        ("preflight-20261029T000001Z.json".to_owned(), failed.clone()),
    ]);
    let (output, rows) = attempt(&site, &bundle);
    assert_refused_without_row(&output, rows, "最新證據為 FAIL");

    // HostFacts 沒有 build_id 時證據不帶該鍵（舊格式不變）。
    let mut host = preflight_host(&site);
    host.as_object_mut()
        .expect("HostFacts 物件")
        .remove("build_id");
    let without = preflight_view(&site, &host);
    assert!(without.get("build_id").is_none(), "{without}");

    // 正常：真 J13（草稿通過）全 PASS 的輸出作為最新證據 → 安裝成功；較舊的 FAIL 證據不影響。
    let mut host = preflight_host(&site);
    host["freeze_draft"] = serde_json::to_value(&bundle.freeze).expect("草稿 JSON");
    let ready = preflight_view(&site, &host);
    assert_eq!(ready["ready"], true, "{ready}");
    assert_eq!(ready["build_id"], json!(site.rc_build), "{ready}");
    mismatched["ready"] = json!(false);
    bundle.preflight = Some(vec![
        ("preflight-20261029T000000Z.json".to_owned(), mismatched),
        ("preflight-20261029T000001Z.json".to_owned(), failed),
        ("preflight-20261029T120000Z.json".to_owned(), ready),
    ]);
    let (output, rows) = attempt(&site, &bundle);
    assert_installed(&output, rows, "J13 全 PASS 後安裝");
}

/// WP-F merge 在 HEAD 之前超過 500 個 commit 時，flaky 採集仍須判 true（不得設固定深度）；
/// 反例：歷史中沒有 WP-F merge 時判 false。
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "Linux host collector 使用 bash 與 POSIX 執行檔；Windows bash 可能指向 WSL"
)]
fn m5_pre1_flaky_collector_has_no_fixed_history_depth() {
    let ctl_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container");
    let run = |with_wpf: bool| -> String {
        let tmp = tempfile::tempdir().unwrap();
        let bin_dir = tmp.path().join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let docker_stub = bin_dir.join("docker");
        fs::write(&docker_stub, "#!/bin/sh\nexit 1\n").unwrap();
        #[cfg(unix)]
        fs::set_permissions(
            &docker_stub,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        // 以 fast-import 一次建立約 700 個 commit：根 commit、side 分支 commit，
        // 再於 main 建立真正的 merge commit（兩個 parent），其後接 697 個一般 commit。
        // 正例：merge 主旨含 WP-F 名稱；反例：merge 只在內文提及 WP-F，主旨不符。
        let mut stream = String::new();
        let commit = |branch: &str, mark: Option<u32>, ts: u64, msg: &str, extra: &str| {
            let mark_line = mark.map(|m| format!("mark :{m}\n")).unwrap_or_default();
            format!(
                "commit refs/heads/{branch}\n{mark_line}committer t <t@example.com> {ts} +0000\ndata {}\n{msg}\n{extra}\n",
                msg.len()
            )
        };
        stream.push_str(&commit("main", Some(1), 1_700_000_000, "chore: root", ""));
        stream.push_str(&commit(
            "side",
            Some(2),
            1_700_000_001,
            "chore: side work",
            "from :1\n",
        ));
        let merge_msg = if with_wpf {
            "merge: wt/m5-core/m5-flaky-carryover（WP-F 不穩定測試定根因）".to_string()
        } else {
            "merge: unrelated side work\n\n內文提及 m5-flaky-carryover 與 WP-F 但主旨不符"
                .to_string()
        };
        stream.push_str(&commit(
            "main",
            None,
            1_700_000_002,
            &merge_msg,
            "from :1\nmerge :2\n",
        ));
        for i in 3..700u64 {
            stream.push_str(&commit(
                "main",
                None,
                1_700_000_000 + i,
                &format!("chore: filler {i}"),
                "",
            ));
        }
        let run_git = |args: &[&str], input: Option<&str>| {
            let mut cmd = Command::new("git");
            cmd.args(args).current_dir(&repo).env("HOME", tmp.path());
            if let Some(input) = input {
                use std::io::Write;
                cmd.stdin(std::process::Stdio::piped());
                let mut child = cmd.spawn().unwrap();
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(input.as_bytes())
                    .unwrap();
                assert!(child.wait().unwrap().success(), "git {args:?} failed");
            } else {
                assert!(cmd.output().unwrap().status.success());
            }
        };
        run_git(&["init", "-q", "-b", "main"], None);
        run_git(&["fast-import", "--quiet"], Some(&stream));
        run_git(&["reset", "-q", "--hard", "main"], None);
        let script = format!(
            "export PATH=\"{}:$PATH\"; source \"{}/thala-ctl.d/m5.sh\"; cd \"{}\"; thala_ctl_m5_check_flaky",
            bin_dir.display(),
            ctl_root.display(),
            repo.display()
        );
        let out = Command::new("bash")
            .arg("-c")
            .arg(&script)
            .env("HOME", tmp.path())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    assert_eq!(
        run(true),
        "true",
        "WP-F merge 深於 500 個 commit 仍須判 true"
    );
    assert_eq!(run(false), "false", "歷史無 WP-F merge 必須判 false");
}

// P13 G1: persisted reservation estimates; never rewrite raw job_usage.
fn p13_unobservable_reserved_job(
    site: &Site,
    harness: &str,
    amount: u64,
) -> (
    thala_store::connection::StoreConnectionReceipt,
    MeasurementFreezeRecord,
) {
    let mut freeze = pi_only_freeze(site);
    if harness == "claude" {
        freeze.envelope.per_harness = vec![HarnessEnvelopeRecord {
            harness: HarnessKind::Claude,
            model: None,
            profile: None,
            limit: EnvelopeLimitKind::WeeklyQuotaBasisPoints(1_000),
            share_basis_points: None,
        }];
        freeze.envelope.claude_kilo_tokens_per_basis_point.insert(
            AgentModel {
                harness: "claude".into(),
                model: "claude-haiku-5-5".into(),
            },
            7,
        );
    }
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(site, &freeze);
    let claim = submit_cohort(site, 1, &full_registry(site)).unwrap();
    wp6_pair_reservation(site, &claim, harness, amount);
    let conn = site_connection(site);
    conn.execute("INSERT INTO job_usage(job_id,attempt,agent_harness,agent_model,source,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,settled_units,recorded_seq)
        SELECT job_id,attempt,agent_harness,agent_model,'unobservable',0,0,0,0,0,created_seq+1 FROM jobs", []).unwrap();
    (conn, freeze)
}

#[test]
fn requests_unobservable_counts_frozen_jobs_once() {
    let site = Site::new(true);
    let mut freeze = FreezeBundle::valid(&site).freeze;
    freeze.target_repo = ClaimFactsBuilder::new("cov-root")
        .build()
        .claim
        .repo
        .to_string();
    freeze.envelope.per_harness = account_envelope_rows();
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);
    let workflow: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
    ))
    .unwrap();
    let lane = thala_store::write::open_measurement_lane(
        &conn,
        LaneKind::Coverage,
        "Copilot request count",
        None,
        "so-1",
        unix_now(),
    )
    .unwrap();
    let claim = submit_coverage(&conn, &freeze, &workflow, &lane.lane_id, 1).unwrap();

    trial_job_with_usage_source(
        &conn,
        &claim,
        "p13-request",
        ("copilot", "mai-code-1.1-flash", None),
        0,
        "ready",
        "unobservable",
    );
    let rows = envelope_observe_tick(&conn, unix_now(), &[], 0, &[]).unwrap();
    let row = rows
        .iter()
        .find(|r| r.harness == HarnessKind::Copilot)
        .unwrap();
    let limit = freeze
        .envelope
        .per_harness
        .iter()
        .find_map(|r| {
            if let EnvelopeLimitKind::Requests(n) = r.limit {
                Some(n)
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(row.trial_used_basis_points, (10_000 / limit) as u32);
}

#[test]
fn unobservable_claude_uses_subscription_reserve() {
    let site = Site::new(true);
    let (conn, _) = p13_unobservable_reserved_job(&site, "claude", 5);
    let rows = envelope_observe_tick(&conn, unix_now(), &[], 0, &[]).unwrap();
    assert_eq!(rows[0].trial_used_basis_points, 5_000);
    let source: String = conn
        .query_row("SELECT source FROM job_usage", [], |r| r.get(0))
        .unwrap();
    assert_eq!(source, "unobservable");
}

#[test]
fn unobservable_pi_uses_api_token_reserve() {
    let site = Site::new(true);
    let (conn, _) = p13_unobservable_reserved_job(&site, "pi", 5_000);
    let rows = envelope_observe_tick(&conn, unix_now(), &[], 0, &[]).unwrap();
    assert_eq!(rows[0].trial_used_basis_points, 5_000);
}

#[test]
fn estimated_usage_preserves_high_water() {
    let site = Site::new(true);
    let (conn, _) = p13_unobservable_reserved_job(&site, "pi", 5_000);
    let now = unix_now();
    let first = envelope_observe_tick(&conn, now, &[], 1_000, &[]).unwrap();
    let next = envelope_observe_tick(&conn, now + 1, &[], 0, &[]).unwrap();
    assert_eq!(
        next[0].trial_used_basis_points,
        first[0].trial_used_basis_points
    );
}

#[test]
fn resume_validation_failure_without_span() {
    let site = Site::new(true);
    install_freeze_direct(&site, &pi_only_freeze(&site));
    let conn = site_connection(&site);
    for reason in [DispatchGateReason::Drain, DispatchGateReason::IntakeClosed] {
        thala_store::write::set_dispatch_gate(
            &conn,
            reason,
            "trial_envelope",
            "validation failed",
            true,
        )
        .unwrap();
    }
    drop(conn);
    let output = run_envelope_report(&site, &["envelope", "resume", "--note", "validated"], &[]);
    assert!(output.status.success(), "{output:?}");
    let conn = site_connection(&site);
    assert!(!intake_closed(&conn));
    assert!(thala_domain::release::launch_allowed(
        &thala_store::facts::load_dispatch_gates(&conn).unwrap()
    ));
}

#[test]
fn suspend_during_isolation_has_no_partial_effect() {
    let site = Site::new(true);
    install_freeze_direct(&site, &pi_only_freeze(&site));
    let conn = site_connection(&site);
    thala_store::write::start_suspension_if_none(
        &conn,
        SuspensionCauseKind::IsolationIncident,
        "isolation",
        unix_now(),
    )
    .unwrap();
    let before = thala_store::facts::load_dispatch_gates(&conn).unwrap();
    drop(conn);
    let output = run_envelope(&site, &["envelope", "suspend", "--reason", "manual"]);
    assert!(!output.status.success());
    let conn = site_connection(&site);
    assert_eq!(
        thala_store::facts::load_dispatch_gates(&conn).unwrap(),
        before
    );
}

#[test]
fn control_usage_rejects_overlapping_or_repeated_models_across_profiles() {
    for shared in [true, false] {
        let site = Site::new(true);
        let mut freeze = pi_only_freeze(&site);
        let mut extra = freeze.envelope.per_harness[0].clone();
        extra.profile = Some("second".into());
        if shared {
            extra.model = None;
        }
        freeze.envelope.per_harness.push(extra);
        freeze.freeze_digest = freeze_digest(&freeze);
        install_freeze_direct(&site, &freeze);
        let conn = site_connection(&site);
        let sample = control_sample(ArmKind::DirectSubagent, 1_000);
        let result = envelope_observe_tick(&conn, unix_now(), &[], 0, &[sample]);
        assert!(
            matches!(&result, Err(thala_store::connection::StoreError::InvalidData(message))
            if message.contains("無法對到唯一包絡列")),
            "{shared}: {result:?}"
        );
        assert!(intake_closed(&conn));
        assert!(harness_observations(&conn).unwrap().is_empty());
    }
}

#[test]
fn control_usage_validates_review_before_pricing_unobservable_work() {
    let site = Site::new(true);
    let freeze = pi_only_freeze(&site);
    install_freeze_direct(&site, &freeze);
    let conn = site_connection(&site);
    let mut sample = control_sample(ArmKind::DirectSubagent, 0);
    sample.usage_source = UsageSourceKind::Unobservable;
    // 主樣本沒有預留，review 又無法歸屬，須先拒絕歸屬錯誤。
    sample.review = Some(thala_domain::measurement::ControlReviewRecord {
        candidate_commit: "a".repeat(40),
        reviewed_commit: "a".repeat(40),
        raw_usage_digest: "b".repeat(64),
        usage_source: UsageSourceKind::HarnessEvents,
        started_unix: 1,
        finished_unix: 2,
        input_tokens: 1_000,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        requests: 1,
    });
    let result = envelope_observe_tick(&conn, unix_now(), &[], 0, &[sample]);
    assert!(
        matches!(&result, Err(thala_store::connection::StoreError::InvalidData(message))
        if message.contains("無法對到唯一包絡列")),
        "{result:?}"
    );
    assert!(intake_closed(&conn));
    assert!(harness_observations(&conn).unwrap().is_empty());
}

#[test]
fn control_review_usage_charges_reviewer_row() {
    let site = Site::new(true);
    let mut freeze = pi_only_freeze(&site);
    let mut reviewer_row = freeze.envelope.per_harness[0].clone();
    reviewer_row.model = Some("pi-review".into());
    freeze.envelope.per_harness[0].model = Some("gemini-4-argon".into());
    freeze.envelope.per_harness.push(reviewer_row);
    freeze.freeze_digest = freeze_digest(&freeze);
    install_freeze_direct(&site, &freeze);
    let mut sample = control_sample(ArmKind::DirectSubagent, 1_000_000);
    sample.reviewer = AgentModel {
        harness: "pi".into(),
        model: "pi-review".into(),
    };
    sample.review = Some(
        serde_json::from_value(serde_json::json!({
            "candidate_commit":"a".repeat(40),"reviewed_commit":"a".repeat(40),
            "raw_usage_digest":"b".repeat(64),"usage_source":"harness_events",
            "started_unix":1,"finished_unix":2,"input_tokens":2_000_000,
            "output_tokens":0,"cache_read_tokens":0,"cache_write_tokens":0,"requests":1
        }))
        .unwrap(),
    );
    let conn = site_connection(&site);
    let rows = envelope_observe_tick(&conn, unix_now(), &[], 0, &[sample]).unwrap();
    assert_eq!(rows[0].trial_used_basis_points, 1000);
    assert_eq!(rows[1].trial_used_basis_points, 2000);
}

#[test]
fn missing_reserve_remains_fail_closed() {
    let (conn, _, claim) = envelope_site();
    trial_job_with_usage_source(
        &conn,
        &claim,
        "missing-p13",
        ("pi", "gemini-4-argon", Some("vertex")),
        0,
        "terminal",
        "unobservable",
    );
    assert!(envelope_observe_tick(&conn, 20_000, &[], 0, &[]).is_err());
    assert!(intake_closed(&conn));
}

#[test]
fn unobservable_usage_does_not_mask_provider_failure() {
    let site = Site::new(true);
    let (conn, _) = p13_unobservable_reserved_job(&site, "pi", 5_000);
    let rows =
        envelope_observe_tick(&conn, unix_now(), &builder_accounts_exhausted(), 0, &[]).unwrap();
    assert_eq!(rows[0].condition, EnvelopeCondition::Suspended);
    assert!(intake_closed(&conn));
}

#[test]
fn resume_failure_keeps_gates_closed() {
    let site = Site::new(true);
    install_freeze_direct(&site, &pi_only_freeze(&site));
    let conn = site_connection(&site);
    for reason in [DispatchGateReason::Drain, DispatchGateReason::IntakeClosed] {
        thala_store::write::set_dispatch_gate(&conn, reason, "trial_envelope", "invalid", true)
            .unwrap();
    }
    drop(conn);
    let failed = run_envelope_stdin(
        &site,
        &[
            "envelope",
            "resume",
            "--note",
            "invalid",
            "--control-group-stdin",
        ],
        "null",
    );
    assert!(!failed.status.success());
    assert!(intake_closed(&site_connection(&site)));
}

#[test]
fn generic_reopen_cannot_bypass_envelope() {
    let site = Site::new(true);
    install_freeze_direct(&site, &pi_only_freeze(&site));
    let conn = site_connection(&site);
    for reason in [DispatchGateReason::Drain, DispatchGateReason::IntakeClosed] {
        thala_store::write::set_dispatch_gate(&conn, reason, "trial_envelope", "invalid", true)
            .unwrap();
        assert!(thala_store::write::set_dispatch_gate_checked(
            &conn, reason, "operator", "reopen", false
        )
        .is_err());
        assert!(thala_store::write::close_dispatch_gate_origin(
            &conn,
            reason,
            "trial_envelope",
            true
        )
        .is_err());
    }
}

#[test]
fn upgrade_preserves_preexisting_drain() {
    let conn = open_in_memory().unwrap();
    thala_store::write::set_dispatch_gate(
        &conn,
        DispatchGateReason::Drain,
        "operator",
        "existing",
        true,
    )
    .unwrap();
    let before = thala_store::facts::load_dispatch_gates(&conn).unwrap();
    assert!(!thala_store::write::set_dispatch_gate_checked_changed(
        &conn,
        DispatchGateReason::Drain,
        "upgrade",
        "upgrade",
        true
    )
    .unwrap());
    assert_eq!(
        thala_store::facts::load_dispatch_gates(&conn).unwrap(),
        before
    );
}

#[test]
fn runtime_watch_reports_missing_current_jev_answer() {
    let site = Site::new(true);
    install_freeze_direct(&site, &pi_only_freeze(&site));
    let output = run_envelope(&site, &["judgment-status"]);
    assert!(!output.status.success());
    assert!(envelope_stderr(&output).contains("當期 JEV answer"));
}

#[test]
fn r103_judgment_status_accepts_current_answer_with_proxy_evidence() {
    let site = Site::new(true);
    install_freeze_direct(&site, &pi_only_freeze(&site));
    // 沿用 preflight 的正式 schema fixture；只略過未建立的 shadow 父列 FK。
    let conn = Connection::open(&site.config.paths.state_db).unwrap();
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    seed_judgment_db(&conn, JudgmentDb::Answer);
    drop(conn);

    let output = run_envelope(&site, &["judgment-status"]);
    assert!(output.status.success(), "{output:?}");
    let status: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status, json!({"current_jev_answer": true}));
}

#[test]
fn stale_exhaustion_signal_cannot_be_bypassed() {
    let site = no_copilot_exhaustion_site();
    let claim = submit_cohort(&site, 1, &full_registry(&site)).unwrap();
    let conn = site_connection(&site);
    insert_claude_quota(&conn, Some(0), 1_000);
    vertex_job_result(
        &conn,
        &claim,
        "still-exhausted",
        Some("weekly_quota_exhausted"),
    );
    drop(conn);
    let output = run_envelope_report(&site, &["envelope", "status"], &[]);
    assert!(output.status.success(), "{output:?}");
    assert!(intake_closed(&site_connection(&site)));
    let resumed = run_envelope_report(
        &site,
        &["envelope", "resume", "--note", "no new quota signal"],
        &[],
    );
    assert!(resumed.status.success(), "{resumed:?}");
    assert!(
        intake_closed(&site_connection(&site)),
        "resume must retain a replacement suspension while exhausted"
    );
}

#[test]
fn p13_operator_drain_cannot_bypass_pending_envelope_review() {
    let site = Site::new(true);
    let (conn, _) = p13_unobservable_reserved_job(&site, "pi", 1);
    let ready: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE state='ready')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(ready, "regression needs an existing Ready job");
    // Both reasons already belong to the operator, so origin alone cannot fence recovery.
    for reason in [DispatchGateReason::Drain, DispatchGateReason::IntakeClosed] {
        thala_store::write::set_dispatch_gate(&conn, reason, "operator", "operator stop", true)
            .unwrap();
    }
    // A malformed control sample drives the real envelope validation failure path.
    drop(conn);
    let failed = run_envelope_stdin(
        &site,
        &["envelope", "status", "--control-group-stdin"],
        "null",
    );
    assert!(!failed.status.success());
    let conn = site_connection(&site);
    for reason in [DispatchGateReason::Drain, DispatchGateReason::IntakeClosed] {
        assert!(
            thala_store::write::close_dispatch_gate_origin(&conn, reason, "operator", true)
                .is_err(),
            "generic origin reopen bypassed pending envelope review"
        );
        assert!(thala_store::write::set_dispatch_gate_checked(
            &conn, reason, "operator", "reopen", false
        )
        .is_err());
    }
    assert!(!thala_domain::release::launch_allowed(
        &thala_store::facts::load_dispatch_gates(&conn).unwrap()
    ));
    drop(conn);
    let output = run_envelope_report(&site, &["envelope", "resume", "--note", "validated"], &[]);
    assert!(output.status.success(), "{output:?}");
    let conn = site_connection(&site);
    let preserved: u64 = conn.query_row("SELECT count(*) FROM dispatch_gates WHERE closed_seq IS NULL AND origin='operator' AND detail='operator stop'", [], |r| r.get(0)).unwrap();
    assert_eq!(
        preserved, 2,
        "resume must preserve both original operator details"
    );
    assert!(
        !thala_domain::release::launch_allowed(
            &thala_store::facts::load_dispatch_gates(&conn).unwrap()
        ),
        "resume must preserve operator stop intent"
    );
    for reason in [DispatchGateReason::Drain, DispatchGateReason::IntakeClosed] {
        assert!(
            thala_store::write::close_dispatch_gate_origin(&conn, reason, "operator", true)
                .unwrap()
        );
    }
    assert!(thala_domain::release::launch_allowed(
        &thala_store::facts::load_dispatch_gates(&conn).unwrap()
    ));
}

/// R101 F5：所有會被「恢復被拒」誤寫的持久列的快照（gate、span、notification、facts 序號）。
fn resume_write_snapshot(conn: &Connection) -> String {
    let gates: i64 = conn
        .query_row("SELECT count(*) FROM dispatch_gates", [], |r| r.get(0))
        .unwrap();
    let notifications: i64 = conn
        .query_row("SELECT count(*) FROM notifications", [], |r| r.get(0))
        .unwrap();
    let facts_next: i64 = conn
        .query_row("SELECT next FROM sequence WHERE name = 'facts'", [], |r| {
            r.get(0)
        })
        .unwrap();
    format!(
        "{:?}",
        (gates, suspension_rows(conn), notifications, facts_next)
    )
}

#[test]
fn r101_f5_resume_without_any_gate_is_refused_and_writes_nothing() {
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    install_freeze_direct(&site, &bundle.freeze);
    let before = resume_write_snapshot(&site_connection(&site));
    for samples_stdin in [true, false] {
        let output = if samples_stdin {
            run_envelope_report(&site, &["envelope", "resume", "--note", "沒有 gate"], &[])
        } else {
            run_envelope(&site, &["envelope", "resume", "--note", "沒有 gate"])
        };
        assert!(!output.status.success(), "{output:?}");
        let stderr = envelope_stderr(&output);
        assert!(stderr.contains("沒有包絡驗證失敗閘門"), "{stderr}");
        let conn = site_connection(&site);
        assert_eq!(
            resume_write_snapshot(&conn),
            before,
            "被拒的 resume 不得寫入任何資料"
        );
        assert!(!intake_closed(&conn));
        assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
    }
}

#[test]
fn r101_f5_resume_review_failure_keeps_gates_closed_and_states_reason() {
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    install_freeze_direct(&site, &bundle.freeze);
    // 只有一道包絡 Drain gate（無 span）：有 gate 可恢復，覆核會因回報無法解析而失敗。
    thala_store::write::set_dispatch_gate(
        &site_connection(&site),
        DispatchGateReason::Drain,
        "trial_envelope",
        "既有包絡閘門",
        true,
    )
    .unwrap();
    let output = run_envelope_stdin(
        &site,
        &[
            "envelope",
            "resume",
            "--note",
            "覆核會失敗",
            "--control-group-stdin",
        ],
        "not json",
    );
    assert!(!output.status.success(), "{output:?}");
    let conn = site_connection(&site);
    assert!(intake_closed(&conn), "覆核失敗須維持 intake 關閉");
    let details: Vec<String> = conn
        .prepare("SELECT detail FROM dispatch_gates WHERE origin='trial_envelope' AND closed_seq IS NULL")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(!details.is_empty());
    assert!(
        details
            .iter()
            .any(|detail| detail.contains("resume 覆核失敗")),
        "detail 須寫明 resume 覆核失敗及原因：{details:?}"
    );
    assert!(
        details
            .iter()
            .all(|detail| !detail.contains("用量無法讀取或驗證")),
        "不得沿用誤導的通用說明：{details:?}"
    );
    assert!(!thala_daemon::gates::dispatch_open(&conn).unwrap());
}

#[test]
fn r101_f5_resume_failure_gate_counts_in_status_fail_closed_count() {
    let site = Site::new(true);
    let bundle = FreezeBundle::valid(&site);
    install_freeze_direct(&site, &bundle.freeze);
    // 只有 IntakeClosed 包絡 gate（有可恢復對象）；覆核失敗會新建 Drain gate。
    thala_store::write::set_dispatch_gate(
        &site_connection(&site),
        DispatchGateReason::IntakeClosed,
        "trial_envelope",
        "既有包絡閘門",
        true,
    )
    .unwrap();
    let failed = run_envelope_stdin(
        &site,
        &[
            "envelope",
            "resume",
            "--note",
            "覆核會失敗",
            "--control-group-stdin",
        ],
        "not json",
    );
    assert!(!failed.status.success(), "{failed:?}");
    let (opened_seq, detail): (u64, String) = site_connection(&site)
        .query_row(
            "SELECT opened_seq, detail FROM dispatch_gates WHERE reason='drain' AND origin='trial_envelope'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(detail.starts_with("包絡 resume 覆核失敗"), "{detail}");
    let status = run_envelope_report(&site, &["envelope", "status"], &[]);
    let text = envelope_stdout(&status);
    assert!(
        text.contains("fail_closed_count=1"),
        "{text} / {}",
        envelope_stderr(&status)
    );
    assert!(
        text.contains(&format!("observed_seq_range=Some({opened_seq})..")),
        "{text}"
    );
}

/// R105-F6：凍結期間 launch 授權要求本次凍結最近一次用量觀測 ≤600 秒（尚無觀測時以安裝時間判定）；
/// 對照臂列不算數；牆鐘回跳超過 60 秒（最近一列在未來）也不授權。兩個授權交易與 N-17 入口共用
/// `launch_permitted`。
#[test]
fn m5_r105_f6_launch_authorization_requires_a_fresh_envelope_observation() {
    let (mut conn, _freeze, claim) = envelope_site(); // 凍結安裝於 unix 500，遠早於現在
    for name in ["job-r105-a", "job-r105-b"] {
        trial_job(
            &conn,
            &claim,
            name,
            ("claude", "claude-haiku-5-5", None),
            0,
            "ready",
        );
    }
    let job = |name: &str| JobRef {
        job: JobId::from(name),
        attempt: 1,
    };
    let now = unix_now();
    let permitted = |conn: &Connection| thala_store::facts::launch_permitted(conn, now).unwrap();

    assert!(!permitted(&conn), "尚無觀測且安裝時間太舊 → 不授權");
    assert!(!thala_store::write::begin_launch(
        &conn,
        &job("job-r105-a"),
        thala_domain::job::JobIsolation::UidSeparated
    )
    .unwrap());
    assert!(!thala_store::write::begin_launch_with_uid_pool(
        &conn,
        &job("job-r105-b"),
        thala_domain::job::JobIsolation::UidSeparated,
        &[(24_000, 24_099)],
    )
    .unwrap());

    thala_store::write::record_control_group_report(&mut conn, 0, EnvelopeCondition::Within, now)
        .unwrap();
    assert!(!permitted(&conn), "對照臂列不算用量觀測");

    thala_store::write::record_fresh_envelope_observation_for_test(&conn, now - 601).unwrap();
    assert!(!permitted(&conn), "最近一列 601 秒前 → 不授權");

    thala_store::write::record_fresh_envelope_observation_for_test(&conn, now).unwrap();
    assert!(
        permitted(&conn),
        "新鮮觀測 → 授權（成功 launch 的路徑由補上觀測的既有 launch 測試涵蓋）"
    );

    thala_store::write::record_fresh_envelope_observation_for_test(&conn, now + 61).unwrap();
    assert!(
        !permitted(&conn),
        "最近一列在未來超過 60 秒（牆鐘回跳）→ 不授權"
    );
    thala_store::write::record_fresh_envelope_observation_for_test(&conn, now).unwrap();
    assert!(permitted(&conn), "回跳後寫入真實時間的一列 → 恢復授權");

    // 沒有 active 凍結時不受影響。
    let plain = open_in_memory().unwrap();
    assert!(thala_store::facts::launch_permitted(&plain, now).unwrap());
}

/// R105-F6：舊凍結（安裝序號之前）留下的觀測不算本次凍結的新鮮度依據。
#[test]
fn m5_r105_f6_observations_before_the_active_freeze_do_not_count() {
    let conn = open_in_memory().unwrap();
    let now = unix_now();
    thala_store::write::record_fresh_envelope_observation_for_test(&conn, now).unwrap();
    let repo = ClaimFactsBuilder::new("cov-root")
        .build()
        .claim
        .repo
        .to_string();
    lane_freeze(&conn, &repo); // 安裝於 unix 500
    assert_eq!(
        thala_store::facts::latest_envelope_observation_unix(&conn).unwrap(),
        None,
        "安裝前的列不屬本次凍結"
    );
    assert!(!thala_store::facts::launch_permitted(&conn, now).unwrap());
}

/// R105-F6：牆鐘回跳超過 60 秒時，下一次觀測立即寫列，最近一列回到真實時間。
#[test]
fn m5_r105_f6_clock_regression_makes_the_next_observation_due() {
    use thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick;
    let site = no_copilot_exhaustion_site();
    submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
    let conn = site_connection(&site);
    let t0 = unix_now();
    seed_control_report(&site, t0 - 120);
    daemon_envelope_tick(&conn, &site.config, t0).expect("tick");
    assert_eq!(
        thala_store::facts::latest_envelope_observation_unix(&conn).unwrap(),
        Some(t0)
    );
    daemon_envelope_tick(&conn, &site.config, t0 - 61).expect("tick after clock regression");
    assert_eq!(
        thala_store::facts::latest_envelope_observation_unix(&conn).unwrap(),
        Some(t0 - 61),
        "回跳超過容差必須立即寫列"
    );
    assert!(!intake_closed(&conn));
}

/// R105-F6：X4 平行窗中包絡 tick 遇到真實寫鎖競爭。BUSY／LOCKED 必須原樣回到 tick（不被轉成其他錯誤），
/// 且不關 intake／派工；鎖釋放後下一輪恢復。
#[test]
fn m5_r105_f6_daemon_tick_lock_contention_keeps_dispatch_open() {
    use thala_daemon::cli_m5::trial_envelope::daemon_envelope_tick;
    let site = no_copilot_exhaustion_site();
    submit_cohort(&site, 1, &full_registry(&site)).expect("cohort claim");
    let conn = site_connection(&site);
    let t0 = unix_now();
    seed_control_report(&site, t0);
    daemon_envelope_tick(&conn, &site.config, t0).expect("first tick");

    // t0+301 觀測列到期要寫入；另一條連線持有寫鎖（無進度滿 120 秒才可回 BUSY）。
    let holder = Connection::open(&site.config.paths.state_db).expect("holder connection");
    holder
        .execute_batch("BEGIN IMMEDIATE")
        .expect("hold the SQLite write lock");
    let tick = || daemon_envelope_tick(&conn, &site.config, t0 + 301);
    let error = if option_env!("THALA_TEST_STALL_WALL_CLOCK") == Some("1") {
        let started = std::time::Instant::now();
        let result = tick();
        assert!(started.elapsed() >= std::time::Duration::from_secs(120));
        result
    } else {
        // SQLite 兩次回報爭鎖後，分別檢查停滯期限前 1 毫秒和到期當下。
        thala_store::write::with_stalled_writer_clock_for_test(tick)
    }
    .expect_err("寫鎖被佔用時 tick 失敗");
    holder
        .execute_batch("ROLLBACK")
        .expect("release the write lock");
    assert!(
        error.is_busy_or_locked(),
        "真實寫鎖競爭必須以 BUSY／LOCKED 回到 tick：{error}"
    );
    assert_eq!(
        thala_store::facts::latest_envelope_observation_unix(&conn).unwrap(),
        Some(t0),
        "爭鎖時不得寫入觀測"
    );
    assert!(!intake_closed(&conn), "寫鎖競爭不得關 intake");
    assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());

    daemon_envelope_tick(&conn, &site.config, t0 + 302).expect("鎖釋放後恢復");
    assert_eq!(
        thala_store::facts::latest_envelope_observation_unix(&conn).unwrap(),
        Some(t0 + 302),
        "解鎖後必須完成新觀測"
    );
    assert!(thala_daemon::gates::dispatch_open(&conn).unwrap());
}

// R105-F10：只用隔離 fixture，A/B 共用相同候選 binary 與 base。
fn f10_bundle(site: &mut Site, builder: &str) -> FreezeBundle {
    use thala_domain::agent::{ApiEndpointKind, ApiProfileRecord};
    use thala_domain::budget::BudgetUnitKind;
    let input = thala_testkit::m5_input::anthropic_trial(builder);
    site.config.capability_tiers = Some(input.tier_set.clone());
    site.config.api_profiles = vec![ApiProfileRecord {
        profile: "anthropic".into(),
        endpoint: ApiEndpointKind::Anthropic,
        base_url: "https://api.anthropic.com".into(),
        models: vec!["claude-haiku-5-5".into(), "claude-sonnet-5-5".into()],
        key_file: "pi/key".into(),
        unit_kind: BudgetUnitKind::KiloTokens,
        reserve_units_per_job: Units(1),
        budget_version: 1,
        provider_env: BTreeMap::new(),
    }];
    site.config
        .api_budget_limits
        .insert("anthropic".into(), Units(100_000));
    for table in &mut site.config.harness_tables {
        table.models = input
            .required_routes
            .iter()
            .filter(|m| {
                m.harness
                    == match table.harness {
                        HarnessKind::Claude => "claude",
                        HarnessKind::Pi => "pi",
                        HarnessKind::Copilot => "copilot",
                        HarnessKind::Codex => "codex",
                        HarnessKind::Agy => "agy",
                    }
            })
            .map(|m| m.model.clone())
            .collect();
        table.dispatch_enabled = !table.models.is_empty();
    }
    let conn = site_connection(site);
    thala_store::write::record_capability_tier_set(&conn, &input.tier_set, unix_now()).unwrap();
    thala_store::write::persist_discovery_batch(
        &conn,
        &SnapshotBody::AgentCapability {
            available: input.required_routes.clone(),
            discovered: vec![
                discovery(HarnessKind::Claude, &[builder, "claude-sonnet-5-5"]),
                discovery(HarnessKind::Pi, &["claude-haiku-5-5", "claude-sonnet-5-5"]),
                copilot_discovery(),
            ]
            .into_iter()
            .map(|mut d| {
                d.observed_unix = unix_now();
                d
            })
            .collect(),
        },
        None,
        unix_now(),
    )
    .unwrap();
    let mut bundle = FreezeBundle::valid(site);
    bundle.freeze.envelope.per_harness = vec![
        HarnessEnvelopeRecord {
            harness: HarnessKind::Claude,
            model: None,
            profile: None,
            limit: EnvelopeLimitKind::WeeklyQuotaBasisPoints(10_000),
            share_basis_points: Some(5000),
        },
        HarnessEnvelopeRecord {
            harness: HarnessKind::Pi,
            model: None,
            profile: Some("anthropic".into()),
            limit: EnvelopeLimitKind::KiloTokens(100_000),
            share_basis_points: Some(3000),
        },
        HarnessEnvelopeRecord {
            harness: HarnessKind::Copilot,
            model: None,
            profile: None,
            limit: EnvelopeLimitKind::Requests(100_000),
            share_basis_points: Some(2000),
        },
    ];
    bundle
        .freeze
        .envelope
        .claude_kilo_tokens_per_basis_point
        .insert(thala_testkit::m5_input::model("claude", builder), 1000);
    thala_testkit::m5_input::attach(&mut bundle.freeze, input);
    bundle.reseal();
    bundle
}

fn f10_host(site: &Site, freeze: &MeasurementFreezeRecord) -> Value {
    let mut host = preflight_host(site);
    host["freeze_draft"] = serde_json::to_value(freeze).unwrap();
    host["profile_key_shape_ok"] = json!({"anthropic":true});
    host
}

#[test]
fn f_f10_input_binding_preflight_tier_and_legacy_execution() {
    let mut site = Site::new(true);
    let bundle = f10_bundle(&mut site, "claude-haiku-5-5");
    record_egress_sample(&site, unix_ms());
    let host = f10_host(&site, &bundle.freeze);
    let view = preflight_view(&site, &host);
    assert_eq!(preflight_check(&view, "tier_coverage").0, "pass", "{view}");
    assert_eq!(view["freeze_digest"], json!(bundle.freeze.freeze_digest));
    for change in ["builders", "reviewers", "planners", "required_routes"] {
        let mut altered = host.clone();
        altered["freeze_draft"]["measurement_input"][change][0]["model"] = json!("altered-model");
        assert_eq!(
            preflight_check(&preflight_view(&site, &altered), "tier_coverage").0,
            "fail"
        );
    }
    let mut no_key = host.clone();
    no_key["profile_key_shape_ok"] = json!({});
    assert_eq!(
        preflight_check(&preflight_view(&site, &no_key), "credential_scope").0,
        "fail"
    );
    let mut legacy = bundle.freeze.clone();
    legacy.measurement_input = None;
    legacy.freeze_digest = freeze_digest(&legacy);
    let conn = site_connection(&site);
    thala_store::write::install_measurement_freeze(&conn, &legacy, unix_now()).unwrap();
    assert!(thala_store::facts::load_active_measurement_freeze(&conn)
        .unwrap()
        .is_some());
    // R105-F11：舊格式生效凍結讓 launch gate 關閉（fail-closed），但不回錯，Core／daemon 照常運作。
    assert!(!thala_store::facts::launch_permitted(&conn, unix_now()).unwrap());
    thala_store::write::supersede_measurement_freeze(&conn, "legacy readable").unwrap();
    let rows = thala_store::facts::load_measurement_freezes(&conn).unwrap();
    assert_eq!(rows.len(), 1);
}

#[test]
fn f_f10_data_regen_same_binary_two_frozen_rosters() {
    use std::time::{Duration, Instant};
    use thala_domain::job::LaunchRecord;
    let mut bases = Vec::new();
    for builder in ["claude-haiku-5-5", "claude-fixture-next"] {
        let mut site = Site::new(true);
        let commit = git_command(
            &site.runtime,
            &["commit-tree", &site.tree, "-m", "F10 common base"],
        )
        .env("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z")
        .output()
        .unwrap();
        assert!(commit.status.success());
        site.base = String::from_utf8(commit.stdout).unwrap().trim().into();
        git_output(
            &site.runtime,
            &["update-ref", "refs/heads/m5-trial", &site.base],
        );
        git_output(
            &site.runtime,
            &["update-ref", "refs/heads/m5-inject", &site.base],
        );
        bases.push(site.base.clone());
        let mut bundle = f10_bundle(&mut site, builder);
        record_egress_sample(&site, unix_ms());
        let view = preflight_view(&site, &f10_host(&site, &bundle.freeze));
        assert_eq!(view["ready"], true, "J13: {view}");
        bundle.preflight = Some(vec![(PREFLIGHT_EVIDENCE.into(), view)]);
        let (out, count) = attempt(&site, &bundle);
        assert_installed(&out, count, "F10 J14");
        let workflow = research_workflow();
        let conn = site_connection(&site);
        let lane = thala_store::write::open_measurement_lane(
            &conn,
            LaneKind::Coverage,
            "F10 A/B",
            None,
            "so-fixture",
            unix_now(),
        )
        .unwrap();
        let mut record = cli_record("f10-data", &workflow, Some(&bundle.freeze), None);
        record.authorization.allowed_agent_models = vec![
            thala_testkit::m5_input::model("claude", builder),
            thala_testkit::m5_input::model("claude", "claude-sonnet-5-5"),
        ];
        record.authorization.same_uid_opt_in = true;
        let outside = {
            let mut r = record.clone();
            r.authorization
                .allowed_agent_models
                .push(thala_testkit::m5_input::model("claude", "outside"));
            r
        };
        assert!(thala_store::write::submit_claim_m5(
            &conn,
            &outside,
            &workflow,
            &SubmitPlacementRecord {
                lane: Some(lane.lane_id.clone()),
                spec_inputs: vec![]
            },
            &[],
            unix_now()
        )
        .is_err());
        thala_store::write::submit_claim_m5(
            &conn,
            &record,
            &workflow,
            &SubmitPlacementRecord {
                lane: Some(lane.lane_id),
                spec_inputs: vec![],
            },
            &[],
            unix_now(),
        )
        .unwrap();
        let scenario = json!({"paid_call":false,"model_by_harness":{"claude":builder},"claude_assistant_identity":true,"payload":{},"stdout":"{\"type\":\"result\",\"usage\":{\"input_tokens\":17,\"output_tokens\":13}}"});
        common::cli::configure_fake_discovery(&site.runtime, &mut site.config, &scenario).unwrap();
        site.config.inherited_env.remove("THALA_BUILD_SOURCE_TREE");
        site.config.inherited_env.remove(M5_EXIT_DIR_ENV);
        site.config
            .inherited_env
            .insert("THALA_FAKE_AS".into(), "claude".into());
        let mut core =
            common::core_loop::spawn_core(&site.runtime, &site.config, "f10-core").unwrap();
        core.wait_for_runtime_identity().unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut launched = false;
        let result = loop {
            if !launched {
                let jobs = thala_store::facts::load_claim_facts(&conn, &record.claim)
                    .map(|facts| facts.jobs)
                    .unwrap_or_default();
                if let Some(job) = jobs.first() {
                    let mut wrappers = common::core_loop::launch_fake_ready_job(
                        &site.config,
                        &conn,
                        "f10-core",
                        job,
                    )
                    .unwrap();
                    if !wrappers.is_empty() {
                        assert!(wrappers.remove(0).wait().unwrap().success());
                        let dir = Path::new(&site.config.paths.runtime_root)
                            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
                        assert!(
                            dir.join("runtime.json").is_file(),
                            "wrapper stdout={:?}; stderr={:?}",
                            fs::read_to_string(dir.join("wrapper.stdout.log")),
                            fs::read_to_string(dir.join("wrapper.stderr.log"))
                        );
                        launched = true;
                    }
                }
            }
            let results = thala_store::facts::load_job_results(&conn, &record.claim).unwrap();
            if let Some(result) = results.first() {
                break result.clone();
            }
            assert!(
                Instant::now() < deadline,
                "{}; view={:?}; facts={:?}",
                core.stderr_diagnostics(),
                thala_store::facts::load_derived_view(&conn, &record.claim),
                thala_store::facts::load_launch_refusals(&conn, &record.claim)
            );
            std::thread::sleep(Duration::from_millis(25));
        };
        core.request_stop().unwrap();
        core.wait().unwrap();
        let job = thala_store::facts::load_claim_facts(&conn, &record.claim)
            .unwrap()
            .jobs
            .into_iter()
            .find(|j| j.r#ref == result.binding.job)
            .unwrap();
        assert_eq!(job.agent_model.model, builder);
        assert_eq!(result.binding.resolved_agent_model.model, builder);
        let runtime_dir = Path::new(&site.config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let launch: LaunchRecord =
            thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json")).unwrap();
        assert!(launch
            .argv
            .windows(2)
            .any(|pair| pair == ["--model", builder]));
        let terminal: thala_domain::job::TerminalRecord =
            thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json")).unwrap();
        assert_eq!(terminal.observed_agent_model.unwrap().model, builder);
        let usage: String = conn
            .query_row(
                "SELECT agent_model FROM job_usage WHERE job_id=?1 AND attempt=?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(usage, builder);
    }
    assert_eq!(bases[0], bases[1], "A/B 同 base");
}
