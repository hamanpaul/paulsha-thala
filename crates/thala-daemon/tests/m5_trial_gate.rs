#![cfg(feature = "test-support")]

//! M5 WP4（`m5-trial-gate`）的 CLI 測試。WP4-1 只驗參數樹與退出碼；各 handler 的實際行為由後續子任務補上。

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::{json, Value};
use thala_daemon::config::DaemonConfig;
use thala_domain::agent::HarnessKind;
use thala_domain::digest::Digest;
use thala_domain::ids::{BuildId, NonEmptyString};
use thala_domain::intervention::counted_intervention_kinds;
use thala_domain::measurement::{
    freeze_digest, CohortItemKey, LaneKind, MeasurementFreezeRecord, PriceTableRecord,
    RegisteredIssueRecord, RouteVersionKind, StatDefinitionKind, SuspensionClockKind,
    WallClockPolicyKind, TAXONOMY_REVISION,
};
use thala_domain::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord};

/// 在獨立的測試執行環境下呼叫 `thala trial …`；`args` 不含 `trial` 本身。
fn run_trial(args: &[&str]) -> Output {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let mut full = vec!["trial"];
    full.extend_from_slice(args);
    common::cli::run(&runtime, &config, &full).expect("run thala trial")
}

/// 規格 §4.14 `thala trial …` 的全部葉命令（含必填參數）。
const LEAF_COMMANDS: &[&[&str]] = &[
    &["preflight"],
    &["preflight", "--format", "json"],
    &["freeze", "status"],
    &["freeze", "supersede", "--reason", "r"],
    &[
        "lane",
        "open",
        "--kind",
        "coverage",
        "--reason",
        "r",
        "--signoff",
        "s",
    ],
    &[
        "lane",
        "open",
        "--kind",
        "fault_injection",
        "--reason",
        "r",
        "--signoff",
        "s",
        "--scenario",
        "INJ-01",
    ],
    &["lane", "close", "--lane", "lane-1"],
    &[
        "issue",
        "skip",
        "--issue",
        "12",
        "--reason-kind",
        "duplicate",
        "--evidence",
        "e",
        "--signoff",
        "s",
        "--reason",
        "r",
    ],
    &["issue", "add-rc-defect", "--issue", "12", "--reason", "r"],
    &["envelope", "status"],
    &["envelope", "suspend", "--reason", "r"],
    &["envelope", "resume", "--note", "n"],
    &["envelope", "resume", "--note", "n", "--signoff", "s"],
    &["throttle", "status"],
    &["parallel-window", "certify"],
    &["reservation", "audit"],
];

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
fn m5_wp4_trial_unimplemented_handlers_exit_2() {
    for args in LEAF_COMMANDS {
        let output = run_trial(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}：{stderr}");
        assert!(
            stderr.contains("尚未實作"),
            "{args:?} 應回「尚未實作」：{stderr}"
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

// ---- WP4-2：freeze install 離線檢查（規格 §5.1 第 3 點；F-FRZ1、F-FRZ2、F-ISS5、F-PRE7）----

const TARGET_REPO: &str = "hamanpaul/paulsha-thala";
const BASE_COMMIT: &str = "1111111111111111111111111111111111111111";
const OTHER_COMMIT: &str = "2222222222222222222222222222222222222222";

/// 與 domain 測試夾具同型的合法凍結欄位；digest 欄位由 [`FreezeBundle::valid`] 重算。
fn freeze_fields() -> MeasurementFreezeRecord {
    MeasurementFreezeRecord {
        freeze_digest: Digest([0; 32]),
        schema_version: 1,
        source_repo: TARGET_REPO.into(),
        rc_build_id: BuildId(Digest([9; 32])),
        target_repo: TARGET_REPO.into(),
        trial_branch: "m5-trial".into(),
        inject_branch: "m5-inject".into(),
        evidence_branch: "m5-evidence".into(),
        base_commit: BASE_COMMIT.into(),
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
        tier_set_revision: "m5-tier-1".into(),
        tier_set_digest: Digest([3; 32]),
        command_map: Vec::new(),
        envelope: TrialEnvelopeRecord {
            per_harness: vec![HarnessEnvelopeRecord {
                harness: HarnessKind::Pi,
                model: Some("gemini-4-argon".into()),
                profile: Some("vertex".into()),
                limit: EnvelopeLimitKind::KiloTokens(10_000),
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
    }
}

fn registered_issue(number: u32) -> RegisteredIssueRecord {
    RegisteredIssueRecord {
        issue: CohortItemKey {
            repo: TARGET_REPO.into(),
            issue: number.to_string(),
        },
        title: format!("base 上可重現的缺陷 {number}"),
        created_date: "2026-10-01".into(),
        base_commit: BASE_COMMIT.into(),
        reproduction: NonEmptyString::new("在 base 以 cargo test 重現，預期通過、實際失敗")
            .expect("非空重現說明"),
    }
}

/// 凍結包：freeze.json、price-table.json、issues.json 同目錄（§5.1 第 3 點）。
/// price／issues 以 JSON 值保存，讓測試可直接改成「檔案不合格」的形狀（例如缺欄位）。
#[derive(Clone)]
struct FreezeBundle {
    freeze: MeasurementFreezeRecord,
    price: Value,
    issues: Value,
}

impl FreezeBundle {
    /// 合法凍結包：digest 與 issues 登記已重算，可安裝。
    fn valid() -> Self {
        let price = serde_json::to_value(PriceTableRecord {
            revision: "m5-price-1".into(),
            effective_date: "2026-10-01".into(),
            currency: "USD".into(),
            entries: Vec::new(),
        })
        .expect("價格表 JSON");
        let issues = serde_json::to_value((1..=12).map(registered_issue).collect::<Vec<_>>())
            .expect("issues JSON");
        let mut freeze = freeze_fields();
        freeze.price_table_digest = Digest::of(&price);
        freeze.issue_registry_digest = Digest::of(&issues);
        freeze.freeze_digest = freeze_digest(&freeze);
        Self {
            freeze,
            price,
            issues,
        }
    }

    /// 重算凍結 digest（內容改動後呼叫，使 digest 檢查通過、讓其他檢查獨立被測）。
    fn reseal(&mut self) {
        self.freeze.freeze_digest = freeze_digest(&self.freeze);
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
        dir.join("freeze.json")
    }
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

/// 在全新隔離環境安裝一個凍結包；回傳輸出與安裝後的凍結列數。
fn install_fresh(bundle: &FreezeBundle) -> (Output, i64) {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let file = bundle.write(&runtime.root.path().join("m5-exit"));
    let output = install(&runtime, &config, &file);
    (output, freeze_rows(&config))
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

#[test]
fn s18_1_freeze_install_checks_digest_taxonomy_price_issues_rc_route() {
    // 控制組：合法凍結可安裝；否則下列 REFUSED 可能只是夾具壞掉。
    let (output, rows) = install_fresh(&FreezeBundle::valid());
    assert_installed(&output, rows, "合法凍結");

    // digest：凍結內容改動但未重算 freeze_digest。
    let mut bundle = FreezeBundle::valid();
    bundle.freeze.wall_limit_secs += 1;
    let (output, rows) = install_fresh(&bundle);
    assert_refused_without_row(&output, rows, "凍結 digest 不符");

    // taxonomy：改版本並重算 digest。
    let mut bundle = FreezeBundle::valid();
    bundle.freeze.taxonomy_revision = "m5-taxonomy-2".into();
    bundle.reseal();
    let (output, rows) = install_fresh(&bundle);
    assert_refused_without_row(&output, rows, "taxonomy 不符");

    // 價格表：price-table.json 改一位，凍結仍載著原 digest。
    let mut bundle = FreezeBundle::valid();
    bundle.price["revision"] = json!("m5-price-2");
    let (output, rows) = install_fresh(&bundle);
    assert_refused_without_row(&output, rows, "價格表 digest 不符");

    // issues：登記內容改一位，凍結仍載著原 digest。
    let mut bundle = FreezeBundle::valid();
    bundle.issues[0]["title"] = json!("被改過的標題");
    let (output, rows) = install_fresh(&bundle);
    assert_refused_without_row(&output, rows, "issues 登記 digest 不符");

    // TODO(WP4-3)：rc_build_id、route_version 與 base／分支／tier 綁定的變異在本函式補齊。
}

#[test]
fn s18_1_counted_kinds_must_equal_domain_list() {
    let (output, rows) = install_fresh(&FreezeBundle::valid());
    assert_installed(&output, rows, "合法 counted_kinds");

    // 少一種計入類別（重算 digest，讓 counted_kinds 檢查獨立被測）。
    let mut bundle = FreezeBundle::valid();
    bundle.freeze.counted_kinds.pop();
    bundle.reseal();
    let (output, rows) = install_fresh(&bundle);
    assert_refused_without_row(&output, rows, "少一種計入類別");

    // 重複一種計入類別（集合相等但不是原清單）。
    let mut bundle = FreezeBundle::valid();
    let first = bundle.freeze.counted_kinds[0];
    bundle.freeze.counted_kinds.push(first);
    bundle.reseal();
    let (output, rows) = install_fresh(&bundle);
    assert_refused_without_row(&output, rows, "計入類別重複");
}

#[test]
fn m5_iss5_registry_entry_requires_base_commit_and_reproduction() {
    let (output, rows) = install_fresh(&FreezeBundle::valid());
    assert_installed(&output, rows, "合法 issues 登記");

    // base_commit 與凍結不同（登記 digest 已重算，確保是 base_commit 檢查擋下）。
    let mut bundle = FreezeBundle::valid();
    bundle.issues[3]["base_commit"] = json!(OTHER_COMMIT);
    bundle.reseal_issues();
    let (output, rows) = install_fresh(&bundle);
    assert_refused_without_row(&output, rows, "登記 base_commit 與凍結不同");

    // reproduction 只有空白。
    let mut bundle = FreezeBundle::valid();
    bundle.issues[0]["reproduction"] = json!("   ");
    bundle.reseal_issues();
    let (output, rows) = install_fresh(&bundle);
    assert_refused_without_row(&output, rows, "reproduction 空白");

    // reproduction 欄位缺漏。
    let mut bundle = FreezeBundle::valid();
    bundle.issues[0]
        .as_object_mut()
        .expect("issue 物件")
        .remove("reproduction");
    bundle.reseal_issues();
    let (output, rows) = install_fresh(&bundle);
    assert_refused_without_row(&output, rows, "reproduction 缺漏");

    // 登記不足 12 筆（§5.1 第 3 點 (e)）。
    let mut bundle = FreezeBundle::valid();
    bundle.issues.as_array_mut().expect("issues 陣列").pop();
    bundle.reseal_issues();
    let (output, rows) = install_fresh(&bundle);
    assert_refused_without_row(&output, rows, "登記少於 12 筆");
}

#[test]
fn m5_pre7_follow_up_policy_required_before_t1() {
    // 合法邊界（與 §1.7 第 18 項同一口徑）：白名單一個合格 login、兩個數值取邊界。
    let mut boundary = FreezeBundle::valid();
    boundary.freeze.follow_up_issue_authors = BTreeSet::from(["a".repeat(39)]);
    boundary.freeze.follow_up_check_max_age_secs = 3_600;
    boundary.freeze.break_glass_event_gap_secs = 60;
    boundary.reseal();
    let (output, rows) = install_fresh(&boundary);
    assert_installed(&output, rows, "follow-up 口徑邊界值");

    let mut upper = FreezeBundle::valid();
    upper.freeze.follow_up_check_max_age_secs = 604_800;
    upper.freeze.break_glass_event_gap_secs = 86_400;
    upper.reseal();
    let (output, rows) = install_fresh(&upper);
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
        let mut bundle = FreezeBundle::valid();
        mutate(&mut bundle);
        bundle.reseal();
        let (output, rows) = install_fresh(&bundle);
        assert_refused_without_row(&output, rows, case);
    }
}

#[test]
fn s18_1_freeze_install_refuses_second_active_and_bad_caps() {
    // 同一隔離環境：第一次安裝成功，第二次因已有 active 凍結被拒，列數不變。
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let file = FreezeBundle::valid().write(&runtime.root.path().join("m5-exit"));
    let output = install(&runtime, &config, &file);
    assert_installed(&output, freeze_rows(&config), "第一次安裝");
    let output = install(&runtime, &config, &file);
    assert_refused_without_row_keeping_one(&output, freeze_rows(&config), "第二次安裝");

    // 上限違反（§5.1 第 3 點 (l)）：每一種都必須被拒。
    let mut skip = FreezeBundle::valid();
    skip.freeze.skip_cap = 2;
    skip.reseal();
    let (output, rows) = install_fresh(&skip);
    assert_refused_without_row(&output, rows, "skip_cap 超過 1");

    let mut approval = FreezeBundle::valid();
    approval.freeze.approval_wait_cap_secs = 90_000;
    approval.reseal();
    let (output, rows) = install_fresh(&approval);
    assert_refused_without_row(&output, rows, "approval_wait_cap 超過 deduction_total_cap");

    let mut deduction = FreezeBundle::valid();
    deduction.freeze.deduction_total_cap_secs = deduction.freeze.wall_limit_secs;
    deduction.reseal();
    let (output, rows) = install_fresh(&deduction);
    assert_refused_without_row(&output, rows, "deduction_total_cap 不小於 wall_limit");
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
