//! M5 WP7 daemon 級 fixture（規格 §12.2：F-CLK5、F-LIM6／F-LIM7 的 daemon 半邊、F-PAR3、F-PAR4、
//! F-QUE1～F-QUE3、F-P4-1、F-P4-2、F-C7R1）：以 production `run_tick` 推進真 Git repo 與 store。
//!
//! 本檔是 `core_loop.rs` 檔尾 `m5_wp7_tests` 子模組的本體（以 `#[path]` 掛入，可測私有的 tick 與
//! WP7 子模組）。放在 `tests/` 下而非 `src/`：模擬 daemon 啟動與收取 job 的步驟要呼叫 runtime writer，
//! 那些 writer 依 `regression.rs` 與 `inspect.rs` 的文字 lint 不得出現在 Core 的原始碼中。

use super::tests::m4_fixture_config;
use super::*;
use thala_domain::budget::{Budget, BudgetScope};
use thala_domain::candidate::Surface;
use thala_domain::evidence::{EvidenceProducer, EvidenceSubject, EvidenceVerdict};
use thala_domain::ids::{BranchName, BudgetId, ClaimId, CommitId, EvidenceId};
use thala_git::fixture::RepoFixture;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

/// builder 的短 id（job-／ev-／reservation-）加上 claim 前綴，讓多張 claim 共存於同一 store。
fn qualify(value: &mut serde_json::Value, claim: &str) {
    match value {
        serde_json::Value::String(text)
            if ["job-", "ev-", "reservation-"]
                .iter()
                .any(|prefix| text.starts_with(prefix)) =>
        {
            *text = format!("{claim}-{text}")
        }
        serde_json::Value::Array(values) => {
            values.iter_mut().for_each(|value| qualify(value, claim))
        }
        serde_json::Value::Object(values) => {
            values.values_mut().for_each(|value| qualify(value, claim))
        }
        _ => {}
    }
}

/// 在 `base` 上提交 `<name>.txt` 的一張 accepted claim（target main）。`ship=true` 時另寫一個
/// 以 `base` 為目標、已執行 FormShipCandidate、ship gate 皆 Pass 的 ship candidate。
pub(super) fn queue_claim(
    fixture: &mut RepoFixture,
    connection: &Connection,
    name: &str,
    base: &CommitId,
    content: &[u8],
    ship: bool,
    approved: bool,
) -> ClaimFacts {
    let path = format!("{name}.txt");
    queue_claim_files(
        fixture,
        connection,
        name,
        base,
        &[(path.as_str(), content)],
        ship,
        approved,
    )
}

pub(super) fn queue_claim_files(
    fixture: &mut RepoFixture,
    connection: &Connection,
    name: &str,
    base: &CommitId,
    files: &[(&str, &[u8])],
    ship: bool,
    approved: bool,
) -> ClaimFacts {
    queue_claim_files_with_resync(
        fixture, connection, name, base, files, ship, approved, false,
    )
}

#[allow(clippy::too_many_arguments)] // Keep the one Resync fixture variant explicit at its call site.
pub(super) fn queue_claim_files_with_resync(
    fixture: &mut RepoFixture,
    connection: &Connection,
    name: &str,
    base: &CommitId,
    files: &[(&str, &[u8])],
    ship: bool,
    approved: bool,
    allow_resync: bool,
) -> ClaimFacts {
    queue_claim_files_with_resync_and_configure(
        fixture,
        connection,
        name,
        base,
        files,
        ship,
        approved,
        allow_resync,
        |_| {},
    )
}

#[allow(clippy::too_many_arguments)] // Keep every fixture input explicit at the call site.
pub(super) fn queue_claim_files_with_resync_and_configure(
    fixture: &mut RepoFixture,
    connection: &Connection,
    name: &str,
    base: &CommitId,
    files: &[(&str, &[u8])],
    ship: bool,
    approved: bool,
    allow_resync: bool,
    configure: impl FnOnce(&mut ClaimFacts),
) -> ClaimFacts {
    fixture
        .cli
        .run_with_timeout(
            ["checkout", "--detach", "-f", base.as_ref()],
            Duration::from_secs(60),
        )
        .unwrap();
    let mut source = base.clone();
    for (path, content) in files {
        source = fixture.commit_file(path, content, name);
    }
    fixture.branch(name, &source);
    let identity = fixture
        .cli
        .candidate_identity_of(&ClaimId::from(name), &source, base)
        .unwrap();
    let built = ClaimFactsBuilder::new(name)
        .accepted_candidate_identity(identity)
        .build();
    let mut json = serde_json::to_value(built).unwrap();
    qualify(&mut json, name);
    let mut facts: ClaimFacts = serde_json::from_value(json).unwrap();
    facts.authorization.max_concurrent_jobs_global = 8;
    facts.authorization.max_concurrent_jobs_per_subscription = 8;
    if allow_resync {
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::Resync);
        let candidate = facts.candidates.first().expect("accepted candidate");
        let thala_domain::candidate::CandidateIdentity::Git { tree, .. } = &candidate.identity
        else {
            panic!("accepted candidate is a git candidate");
        };
        let ref_name = format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate.id);
        fixture
            .cli
            .run_with_timeout(
                ["update-ref", ref_name.as_str(), source.as_ref()],
                Duration::from_secs(60),
            )
            .unwrap();
        let operation = thala_domain::ids::OperationId::from(format!("{name}-candidate-ref"));
        let requested_seq = Seq(facts.observed_seq.0 + 20);
        facts.git_operations.push(GitOperation {
            id: operation.clone(),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(source.clone()),
            expected_target: None,
            strategy: None,
            expected_result: Some(thala_domain::git_operation::ExpectedResult::ResultTree(
                tree.clone(),
            )),
            ship_candidate: None,
            candidate: Some(candidate.id.clone()),
            child_candidate: None,
            requested_seq,
            result: Some(thala_domain::git_operation::GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: Seq(requested_seq.0 + 1),
            }),
        });
        facts
            .candidate_refs
            .push(thala_domain::candidate::CandidateRefRecord {
                claim: facts.claim.id.clone(),
                candidate: candidate.id.clone(),
                ref_name,
                created_by: operation,
                recycled_by: None,
                retain_until_unix: None,
            });
    }
    facts.budgets.push(
        Budget::new(
            BudgetId::from(format!("{name}-budget")),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(1_000),
        )
        .unwrap(),
    );
    facts.claim.target_branch = BranchName::from("main");
    facts.merge_queue.current_tip = base.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|tip| *tip = base.clone());
    let target = TargetTip {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
        commit: base.clone(),
    };
    for (kind, snapshot) in &mut facts.snapshots {
        let body = if *kind == SnapshotKind::GitTargetTip {
            SnapshotBody::GitTargetTip(target.clone())
        } else {
            snapshot.body.clone()
        };
        *snapshot =
            thala_domain::snapshot::Snapshot::new(*kind, next_facts_seq(connection).unwrap(), body)
                .unwrap();
    }
    if ship {
        let (tree, conflict) = fixture
            .cli
            .form_ship_candidate_preview_with_conflicts(&source, base)
            .unwrap();
        let ship = ShipCandidate::new(
            facts.claim.id.clone(),
            facts.candidates[0].id.clone(),
            target.clone(),
            thala_domain::ship_candidate::MergeStrategy::MergeCommit,
            tree.clone(),
            conflict,
            Seq(facts.observed_seq.0 + 10),
        );
        let mut form = GitOperation {
            id: OperationId::from(format!("{name}-form")),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::FormShipCandidate,
            expected_source: Some(source),
            expected_target: Some(target),
            strategy: Some(ship.strategy),
            expected_result: Some(ExpectedResult::ResultTree(tree)),
            ship_candidate: Some(ship.id.clone()),
            candidate: Some(ship.source.clone()),
            child_candidate: None,
            requested_seq: ship.created_seq,
            result: None,
        };
        form.result = Some(fixture.cli.execute(&form).unwrap());
        let ship_id = ship.id.clone();
        facts.ship_candidates.push(ship);
        let template = facts.evidence[0].clone();
        let ship_gate_evidence: Vec<_> = facts
            .gates
            .iter()
            .filter(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
            .map(|gate| {
                // 已跑完的 ship gate：evidence 走 production 形狀；origin job 由 fixture writer 依 evidence 補。
                let mut origin = facts.jobs[0].clone();
                origin.r#ref = JobRef {
                    job: JobId::from(format!("{name}-ship-{}-job", gate.id)),
                    attempt: template.origin.attempt,
                };
                origin.persona = template.provenance.persona;
                origin.agent_model = template.provenance.agent_model.clone();
                origin.input.candidate_input = None;
                origin.input.ship_candidate_input = Some(ship_id.clone());
                let mut evidence = production_gate_evidence(&facts, &origin, gate, 0);
                evidence.id = EvidenceId::from(format!("{name}-ship-{}", gate.id));
                evidence
            })
            .collect();
        facts.evidence.extend(ship_gate_evidence);
        facts.git_operations.push(form);
    }
    if approved {
        let source = &facts.candidates[0];
        let CandidateIdentity::Git { work_diff, .. } = &source.identity else {
            panic!("fixture source is a git candidate");
        };
        facts.decisions.push(thala_domain::decision::Decision {
            id: thala_domain::ids::DecisionId::from(format!("{name}-final-approval")),
            claim: Some(facts.claim.id.clone()),
            kind: thala_domain::decision::DecisionKind::FinalApproval(
                thala_domain::decision::FinalApproval {
                    work_diff: work_diff.clone(),
                    spec_version: facts.spec.version,
                    source_candidate: source.id.clone(),
                    ship_candidate_id: None,
                },
            ),
            seq: Seq(facts.observed_seq.0 + 11),
        });
    }
    configure(&mut facts);
    write_claim_facts_fixture(connection, &facts).unwrap();
    thala_store::facts::load_claim_facts(connection, &facts.claim.id).unwrap()
}

/// 以 production `harvest::build_evidence` 組 gate job 以 `terminal_exit` 結束的 evidence（verdict 由退出碼
/// 決定；evidence 面由 production 依 gate 宣告與 subject 決定，ship candidate 另帶 Base）。launch 只有
/// gate 身分會被讀到。
fn production_gate_evidence(
    facts: &ClaimFacts,
    job: &Job,
    gate: &Gate,
    terminal_exit: i32,
) -> thala_domain::evidence::Evidence {
    let runtime_instance_id = "runtime".to_owned();
    let launch = thala_domain::job::LaunchRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        claim: job.claim.clone(),
        stage: job.stage.clone(),
        persona: job.persona,
        kind: thala_domain::job::LaunchKind::Gate {
            gate: gate.identity(),
            command: gate.how_to_execute.clone(),
            required_environment: gate.required_environment.clone(),
            runner: None,
        },
        agent_model: job.agent_model.clone(),
        shell: job.shell,
        shell_program: "bash".into(),
        stage_contract_digest: job.stage_contract_digest,
        input_manifest_digest: job.input.digest(),
        skill_list_digest: job.input.skill_list_digest,
        materialized_skills: Vec::new(),
        skill_mount: "skills".into(),
        runtime_instance_id: runtime_instance_id.clone(),
        nonce: format!("nonce-{}-{}", job.r#ref.job, job.r#ref.attempt),
        isolation: JobIsolation::UidSeparated,
        worktree_path: None,
        job_home: "home".into(),
        argv: Vec::new(),
        env: BTreeMap::new(),
        uid_gid: None,
        timeout_secs: 60,
        launch_commit: None,
        worktrees_before: BTreeSet::new(),
        seed_digests: job.input.seed_inputs.clone(),
        checkout_baseline_digest: None,
        build_input: None,
    };
    let result = thala_domain::job::JobResult {
        binding: thala_domain::job::JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: job.input.expected_build,
        },
        outcome: thala_domain::job::JobOutcome::Completed {
            payload: serde_json::json!({"status": "ok"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: Some(terminal_exit),
    };
    crate::harvest::build_evidence(facts, job, &launch, &result).unwrap_or_else(|| {
        panic!(
            "production build_evidence 不收 {} 的 gate 結果",
            job.r#ref.job
        )
    })
}

pub(super) fn tick(
    connection: &Connection,
    config: &DaemonConfig,
    fixture: &mut RepoFixture,
    tips: &mut TargetTipWatch,
) {
    run_tick(
        connection,
        config,
        "runtime",
        JobIsolation::UidSeparated,
        &mut fixture.cli,
        tips,
    )
    .unwrap();
}

/// 把 claim 的 ship 加上已請求、未執行的 Merge（等同已 final approval；與 m4_pending_merge 同形）。
pub(super) fn request_merge(connection: &Connection, facts: &ClaimFacts) -> GitOperation {
    let ship = facts.ship_candidates.last().unwrap();
    let form = facts
        .git_operations
        .iter()
        .find(|op| op.kind == GitOperationKind::FormShipCandidate)
        .unwrap();
    let operation = GitOperation {
        id: OperationId::from(format!("{}-merge", facts.claim.id)),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::Merge,
        expected_source: form.expected_source.clone(),
        expected_target: Some(ship.expected_target.clone()),
        strategy: Some(ship.strategy),
        expected_result: Some(ExpectedResult::ResultTree(ship.result_tree.clone())),
        ship_candidate: Some(ship.id.clone()),
        candidate: None,
        child_candidate: None,
        requested_seq: next_facts_seq(connection).unwrap(),
        result: None,
    };
    thala_store::write::insert_git_operation(connection, &operation).unwrap();
    operation
}

fn load(connection: &Connection, claim: &ClaimFacts) -> ClaimFacts {
    thala_store::facts::load_claim_facts(connection, &claim.claim.id).unwrap()
}

fn rendered(connection: &Connection, claim: &ClaimFacts) -> Vec<String> {
    thala_store::facts::load_derived_view(connection, &claim.claim.id)
        .unwrap()
        .map(|view| view.rendered.actions)
        .unwrap_or_default()
}

fn main_tip(fixture: &RepoFixture) -> CommitId {
    fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap()
}

/// 外部推進 target（例如其他 cohort claim 的 merge 或注入 commit）：在 main 上提交無關檔案。
fn advance_target(fixture: &RepoFixture, file: &str) -> CommitId {
    let tip = main_tip(fixture);
    fixture
        .cli
        .run_with_timeout(
            ["checkout", "--detach", "-f", tip.as_ref()],
            Duration::from_secs(60),
        )
        .unwrap();
    let next = fixture.commit_file(file, file.as_bytes(), file);
    fixture.branch("main", &next);
    next
}

fn fixture_config(fixture: &RepoFixture, facts: &ClaimFacts) -> DaemonConfig {
    let config = m4_fixture_config(fixture, facts);
    std::fs::create_dir_all(&config.paths.skills_root).unwrap();
    std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
    config
}

/// 以 store API 模擬 gate runner 跑完 ship gate：啟動 Core 派出的 current Ready gate job，
/// 以指定 verdict 收取其 evidence（同 production 的 harvest 交易；evidence 由 production
/// `harvest::build_evidence` 組）。
pub(super) fn harvest_ship_gate(
    connection: &Connection,
    claim: &ClaimFacts,
    stage: &str,
    pass: bool,
) -> ShipCandidate {
    let facts = load(connection, claim);
    let job = facts
        .jobs
        .iter()
        .find(|job| {
            job.current && job.stage.as_ref() == stage && matches!(job.state, JobState::Ready)
        })
        .unwrap_or_else(|| {
            panic!(
                "{} 沒有 Ready 的 {stage} job：{:?}",
                claim.claim.id, facts.jobs
            )
        })
        .clone();
    assert!(
        thala_store::write::begin_launch(connection, &job.r#ref, JobIsolation::UidSeparated)
            .unwrap()
    );
    let envelope = thala_domain::job::RuntimeEnvelope {
        runtime_instance_id: "runtime".into(),
        pid: 401,
        process_start_time: 402,
        process_group_id: 403,
        nonce: format!("nonce-{}-{}", job.r#ref.job, job.r#ref.attempt),
    };
    thala_store::write::launch_job(connection, &job.r#ref, &envelope, 12).unwrap();
    let reserve = thala_store::facts::load_ledger(connection, &claim.claim.id)
        .unwrap()
        .into_iter()
        .find(|entry| entry.reservation == job.reservation && entry.kind == LedgerKind::Reserve)
        .expect("gate job reservation");
    let ship_id = job
        .input
        .ship_candidate_input
        .clone()
        .expect("ship gate input");
    let ship = facts
        .ship_candidates
        .iter()
        .find(|ship| ship.id == ship_id)
        .unwrap()
        .clone();
    let gate = facts
        .gates
        .iter()
        .find(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
        .unwrap();
    let terminal_exit = if pass { 0 } else { 1 };
    let evidence = production_gate_evidence(&facts, &job, gate, terminal_exit);
    let record = thala_store::write::HarvestRecord {
        quality: None,
        job: job.r#ref.clone(),
        result: thala_domain::job::JobResult {
            binding: thala_domain::job::JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: envelope.runtime_instance_id.clone(),
                resolved_agent_model: job.agent_model.clone(),
                actual_build: job.input.expected_build,
            },
            outcome: thala_domain::job::JobOutcome::Completed {
                payload: serde_json::json!({"status": "ok"}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(0),
            terminal_exit: Some(terminal_exit),
        },
        isolation: JobIsolation::UidSeparated,
        candidate: None,
        evidence: Some(evidence),
        settle: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("{}-settle", job.r#ref.job)),
            budget: reserve.budget.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Settle,
            amount: Units(0),
            job: Some(job.r#ref.clone()),
            settlement_key: Some(thala_domain::budget::SettlementKey::new(format!(
                "{}:{}:terminal",
                job.r#ref.job, job.r#ref.attempt
            ))),
            seq: Seq(0),
        }),
        release: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("{}-release", job.r#ref.job)),
            budget: reserve.budget.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Release,
            amount: reserve.amount,
            job: None,
            settlement_key: None,
            seq: Seq(0),
        }),
        quota: None,
    };
    let outcome =
        thala_store::write::harvest_job_result_with_usage(connection, &record, None, 13).unwrap();
    assert!(
        matches!(outcome, thala_store::write::HarvestOutcome::Collected(_)),
        "{outcome:?}"
    );
    ship
}

fn final_approvals(facts: &ClaimFacts) -> usize {
    facts
        .decisions
        .iter()
        .filter(|decision| {
            matches!(
                decision.kind,
                thala_domain::decision::DecisionKind::FinalApproval(_)
            )
        })
        .count()
}

fn asks_main_agent(connection: &Connection, claim: &ClaimFacts) -> bool {
    let Some(view) = thala_store::facts::load_derived_view(connection, &claim.claim.id).unwrap()
    else {
        return false;
    };
    view.rendered
        .actions
        .iter()
        .any(|action| action.starts_with("請主 agent"))
}

// ---- F-CLK5（§5.6 第 2 點）----

#[test]
fn m5_clk5_approval_wait_idempotent_across_restart() {
    let mut fixture = RepoFixture::init(false);
    let db = fixture.dir.path().join("clk5.sqlite");
    let connection = thala_store::connection::open_path(&db).unwrap();
    let base = main_tip(&fixture);
    let facts = queue_claim(
        &mut fixture,
        &connection,
        "clk5",
        &base,
        b"clk5\n",
        true,
        false,
    );
    let ship = facts.ship_candidates[0].id.clone();
    let config = fixture_config(&fixture, &facts);
    drop(connection);
    let mut first = None;
    for _restart in 0..3 {
        // Core 重啟：新連線、TargetTipWatch 歸零；store 是唯一權威。
        let connection = thala_store::connection::open_path(&db).unwrap();
        let mut tips = TargetTipWatch::default();
        for _ in 0..2 {
            tick(&connection, &config, &mut fixture, &mut tips);
        }
        let waits = thala_store::facts::load_approval_waits(&connection, &facts.claim.id).unwrap();
        assert_eq!(waits.len(), 1, "每 (claim, ship) 只有一列：{waits:?}");
        assert_eq!(waits[0].ship_candidate, ship);
        let opened = (waits[0].opened_unix, waits[0].opened_seq);
        assert_eq!(*first.get_or_insert(opened), opened, "重啟不得改寫等待起點");
    }
}

// ---- F-LIM6、F-LIM7 的 daemon 半邊（§8.2；設定與 per_provider）----

fn limits(global: u32) -> thala_domain::resource::ConcurrencyLimitRecord {
    thala_domain::resource::ConcurrencyLimitRecord {
        global,
        default_per_subscription: 3,
        per_subscription: BTreeMap::new(),
        per_provider: BTreeMap::from([(thala_domain::trial::ProviderKind::GoogleVertex, 2)]),
    }
}

#[test]
fn m5_wp7_daemon_configured_global_limit_caps_claim_authorization() {
    let fixture = RepoFixture::init(false);
    let mut facts = ClaimFactsBuilder::new("lim-configured").build();
    facts.authorization.max_concurrent_jobs_global = 5;
    facts.authorization.max_concurrent_jobs_per_subscription = 5;
    let mut config = fixture_config(&fixture, &facts);
    config.concurrency_limits = Some(thala_domain::resource::ConcurrencyLimitRecord {
        global: 2,
        default_per_subscription: 4,
        per_subscription: BTreeMap::new(),
        per_provider: BTreeMap::new(),
    });
    let connection = thala_store::connection::open_in_memory().unwrap();

    m5_concurrency::apply(&connection, &mut facts, &config).unwrap();

    assert_eq!(
        thala_domain::measurement::effective_concurrency_limit(
            &[&facts.authorization],
            facts.resources.concurrency_limits.as_ref(),
            None,
            None,
        )
        .0,
        2,
        "daemon 設定的 global=2 必須收窄 claim 授權 global=5"
    );
}

#[test]
fn m5_wp7_missing_daemon_concurrency_limit_uses_claim_authorization() {
    let fixture = RepoFixture::init(false);
    let mut facts = ClaimFactsBuilder::new("lim-config-missing").build();
    facts.authorization.max_concurrent_jobs_global = 5;
    facts.authorization.max_concurrent_jobs_per_subscription = 5;
    let config = fixture_config(&fixture, &facts);
    let mut config_json = serde_json::to_value(config).unwrap();
    config_json
        .as_object_mut()
        .unwrap()
        .remove("concurrency_limits");
    let config: crate::config::DaemonConfig = serde_json::from_value(config_json).unwrap();
    let connection = thala_store::connection::open_in_memory().unwrap();

    m5_concurrency::apply(&connection, &mut facts, &config).unwrap();

    assert_eq!(
        thala_domain::measurement::effective_concurrency_limit(
            &[&facts.authorization],
            facts.resources.concurrency_limits.as_ref(),
            None,
            None,
        )
        .0,
        5,
        "缺少 daemon 設定時只使用 claim 授權"
    );
}

#[test]
fn m5_wp7_bad_daemon_limit_fails_closed_and_never_widens_authorization() {
    // finding（fail-closed）：per_provider 壞值不得讓 global 3 被丟棄，授權 9 也不得因此生效。
    let fixture = RepoFixture::init(false);
    let mut facts = ClaimFactsBuilder::new("lim-bad-config").build();
    facts.authorization.max_concurrent_jobs_global = 9;
    facts.authorization.max_concurrent_jobs_per_subscription = 9;
    let mut raw = serde_json::to_value(fixture_config(&fixture, &facts)).unwrap();
    raw["concurrency_limits"] = serde_json::json!({
        "global": 3,
        "default_per_subscription": 3,
        "per_provider": {"anthropic": 0}
    });
    let config: crate::config::DaemonConfig = serde_json::from_value(raw).unwrap();
    let connection = thala_store::connection::open_in_memory().unwrap();

    m5_concurrency::apply(&connection, &mut facts, &config).unwrap();

    assert_eq!(
        thala_domain::measurement::effective_concurrency_limit(
            &[&facts.authorization],
            facts.resources.concurrency_limits.as_ref(),
            Some("codex"),
            None,
        ),
        (0, Some(0), None),
        "壞設定的 fail-closed 上限為 0，不得放寬為 global 3 或授權 9"
    );
}

#[test]
fn s12a_looser_claim_cannot_exceed_stricter_active_claim_limit() {
    // claim A 授權全域 2、B 授權 5、設定 3：A 運行中（store 算好的其他 active 最小值＝2）
    // B 的實際上限 2；A 結案後（store 不再回報）→ 3。
    let mut b = ClaimFactsBuilder::new("lim7-b").build().authorization;
    b.max_concurrent_jobs_global = 5;
    b.max_concurrent_jobs_per_subscription = 5;
    let a_active = thala_domain::resource::ConcurrencyLimitRecord {
        global: 2,
        default_per_subscription: 5,
        per_subscription: BTreeMap::new(),
        per_provider: BTreeMap::new(),
    };
    let with_a = m5_concurrency::fold_limits(&limits(3), Some(&a_active));
    let after_a = m5_concurrency::fold_limits(&limits(3), None);
    let effective = |record: &thala_domain::resource::ConcurrencyLimitRecord| {
        thala_domain::measurement::effective_concurrency_limit(
            &[&b],
            Some(record),
            Some("codex"),
            None,
        )
        .0
    };
    assert_eq!(effective(&with_a), 2);
    assert_eq!(effective(&after_a), 3);
}

#[test]
fn s12a_litellm_core_dispatch_preserves_m4_capacity() {
    for configured in [false, true] {
        let (connection, persisted, mut config, ready) =
            super::tests::core_api_fixture("litellm-core", 10, 1000);
        config.api_profiles[0].endpoint = thala_domain::agent::ApiEndpointKind::LiteLlm;
        if configured {
            config.concurrency_limits = Some(thala_domain::resource::ConcurrencyLimitRecord {
                global: 3,
                default_per_subscription: 3,
                per_subscription: BTreeMap::new(),
                per_provider: BTreeMap::from([(thala_domain::trial::ProviderKind::Anthropic, 0)]),
            });
        }
        let facts = load_claim_facts_for_tick(
            &connection,
            &persisted.claim.id,
            "litellm-runtime",
            10,
            &config,
        )
        .unwrap();
        dispatch_ready(&connection, &config, &facts, &ready, 10).unwrap();
        let jobs = thala_store::facts::load_jobs(&connection, &persisted.claim.id).unwrap();
        assert_eq!(jobs.len(), 1, "Local={}: LiteLLM 必須可以派工", !configured);
        assert_eq!(jobs[0].agent_model, ready.agent_model);
        assert!(thala_store::write::begin_launch(
            &connection,
            &jobs[0].r#ref,
            thala_domain::job::JobIsolation::UidSeparated
        )
        .unwrap());
        thala_store::write::launch_job(
            &connection,
            &jobs[0].r#ref,
            &thala_domain::job::RuntimeEnvelope {
                runtime_instance_id: "litellm-runtime".into(),
                pid: 301,
                process_start_time: 302,
                process_group_id: 303,
                nonce: "litellm-fixture".into(),
            },
            10,
        )
        .unwrap();
        let loaded = load_claim_facts_for_tick(
            &connection,
            &persisted.claim.id,
            "litellm-runtime",
            11,
            &config,
        )
        .unwrap();
        assert_eq!(loaded.resources.running_jobs_global, 1);
        assert_eq!(
            loaded.resources.running_jobs_per_subscription.get("pi"),
            Some(&1)
        );
        assert!(!m5_concurrency::provider_capacity_full(
            &loaded,
            &thala_testkit::builders::builder_model()
        ));
        assert!(
            loaded.resources.running_jobs_per_provider.is_empty(),
            "LiteLLM 不占 per_provider"
        );
    }
}

#[test]
fn s12a_per_provider_limit_counts_pi_profiles_separately() {
    use thala_domain::agent::{ApiEndpointKind, ApiProfileRecord};
    use thala_domain::authorization::AgentModel;
    let profile = |name: &str, endpoint, model: &str| ApiProfileRecord {
        profile: name.into(),
        endpoint,
        base_url: "https://example.invalid".into(),
        models: vec![model.into()],
        key_file: format!("pi/{name}"),
        unit_kind: thala_domain::budget::BudgetUnitKind::KiloTokens,
        reserve_units_per_job: Units(10),
        budget_version: 1,
        provider_env: BTreeMap::new(),
    };
    let profiles = vec![
        profile("vertex", ApiEndpointKind::GoogleVertex, "gemini-4-argon"),
        profile("anthropic", ApiEndpointKind::Anthropic, "claude-haiku-5-5"),
    ];
    let connection = thala_store::connection::open_in_memory().unwrap();
    let mut facts = ClaimFactsBuilder::new("lim6-self").build();
    facts.authorization.max_concurrent_jobs_global = 9;
    facts.authorization.max_concurrent_jobs_per_subscription = 9;
    write_claim_facts_fixture(&connection, &facts).unwrap();
    // 另一張 claim 已有兩個 launched 的 Vertex（pi）job。
    connection
        .execute(
            "INSERT INTO claims(claim_id, root_claim_id, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq)
             SELECT 'lim6-other', 'lim6-other', repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, 500
             FROM claims WHERE claim_id = 'lim6-self'",
            [],
        )
        .unwrap();
    for index in 0..2 {
        connection
            .execute(
                "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                   stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest,
                   reservation_id, generation, state, is_current, terminal_collected, created_seq)
                 VALUES (?1, 1, 'lim6-other', 'build', 'builder', 'pi', 'gemini-4-argon', 'bash',
                   'stage', 'manifest', '{}', 'skills', 'reservation', 1, 'launched', 1, 0, 501)",
                [format!("lim6-vertex-{index}")],
            )
            .unwrap();
    }
    let pi = |model: &str| AgentModel {
        harness: "pi".into(),
        model: model.into(),
    };
    let claude = AgentModel {
        harness: "claude".into(),
        model: "claude-haiku-5-5".into(),
    };
    let mut loaded = load(&connection, &facts);
    // 未設定 per_provider（M4 相容）：不延後。
    m5_concurrency::apply_with_limits(&connection, &mut loaded, &profiles, None).unwrap();
    assert!(!m5_concurrency::provider_capacity_full(
        &loaded,
        &pi("gemini-4-argon")
    ));
    assert_eq!(
        loaded
            .resources
            .provider_of_model
            .get(&pi("gemini-4-argon")),
        Some(&thala_domain::measurement::ProviderClassKind::Classified(
            thala_domain::trial::ProviderKind::GoogleVertex
        ))
    );
    assert_eq!(
        loaded
            .resources
            .provider_of_model
            .get(&pi("claude-haiku-5-5")),
        Some(&thala_domain::measurement::ProviderClassKind::Classified(
            thala_domain::trial::ProviderKind::Anthropic
        ))
    );
    assert!(
        m5_concurrency::provider_capacity_full(&loaded, &pi("unconfigured")),
        "pi 缺 provider 對應必須拒絕派工，即使未設定上限"
    );
    m5_concurrency::apply_with_limits(&connection, &mut loaded, &profiles, Some(&limits(9)))
        .unwrap();
    assert_eq!(
        loaded.resources.running_jobs_per_provider,
        BTreeMap::from([(thala_domain::trial::ProviderKind::GoogleVertex, 2)])
    );
    assert!(
        m5_concurrency::provider_capacity_full(&loaded, &pi("gemini-4-argon")),
        "第 3 個 Vertex job 必須延後"
    );
    assert!(
        !m5_concurrency::provider_capacity_full(&loaded, &pi("claude-haiku-5-5")),
        "同為 pi 的 Anthropic profile 不受 Vertex 名額影響"
    );
    assert!(!m5_concurrency::provider_capacity_full(&loaded, &claude));
}

// ---- F-PAR3（§8.1）----

#[test]
fn s12a_ref_names_disjoint_across_concurrent_claims() {
    let mut fixture = RepoFixture::init(false);
    let connection = thala_store::connection::open_in_memory().unwrap();
    let base = main_tip(&fixture);
    // 三張 claim 的修改內容相同（同 tree）：ref 名仍不得碰撞。
    let claims = ["par3-a", "par3-b", "par3-c"].map(|name| {
        queue_claim(
            &mut fixture,
            &connection,
            name,
            &base,
            b"same\n",
            true,
            false,
        )
    });
    let config = fixture_config(&fixture, &claims[0]);
    let mut tips = TargetTipWatch::default();
    for _ in 0..3 {
        tick(&connection, &config, &mut fixture, &mut tips);
    }
    let git_refs = fixture
        .cli
        .for_each_ref("refs/thala/")
        .unwrap()
        .into_iter()
        .map(|reference| reference.0)
        .collect::<Vec<_>>();
    let mut owner = BTreeMap::<String, ClaimId>::new();
    for claim in &claims {
        let segment = format!("/{}/", claim.claim.id);
        let own = git_refs
            .iter()
            .filter(|reference| reference.contains(&segment))
            .collect::<Vec<_>>();
        assert!(
            own.iter()
                .any(|reference| reference.starts_with("refs/thala/ship/")),
            "{} 沒有自己的 ship ref：{git_refs:?}",
            claim.claim.id
        );
        for reference in own {
            assert!(
                owner
                    .insert(reference.clone(), claim.claim.id.clone())
                    .is_none(),
                "ref 同時屬於兩張 claim：{reference}"
            );
        }
    }
    assert_eq!(
        owner.len(),
        git_refs.len(),
        "每個 Thala ref 都必須落在唯一一張 claim 的命名空間：{git_refs:?}"
    );
    // 三張 claim 的 ship 內容相同，ship candidate id 仍各自不同（id 含 claim）。
    let ships = claims
        .iter()
        .flat_map(|claim| load(&connection, claim).ship_candidates)
        .map(|ship| ship.id)
        .collect::<BTreeSet<_>>();
    assert!(ships.len() >= 3);
}

// ---- F-PAR4、F-QUE1～F-QUE3、F-C7R1（§8.5、§8.7）----

#[test]
fn s12a_queue_not_blocked_by_non_head_claim_jobs() {
    let mut fixture = RepoFixture::init(false);
    let connection = thala_store::connection::open_in_memory().unwrap();
    let base = main_tip(&fixture);
    let head = queue_claim(
        &mut fixture,
        &connection,
        "par4-a",
        &base,
        b"a\n",
        true,
        true,
    );
    let others = ["par4-b", "par4-c"]
        .map(|name| queue_claim(&mut fixture, &connection, name, &base, b"x\n", false, false));
    // B／C 的 builder 仍在跑（launched、未收取）。
    for other in &others {
        let stage = other
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id.as_ref() == "build")
            .unwrap();
        let job = Job {
            r#ref: JobRef {
                job: JobId::from(format!("{}-build-2", other.claim.id)),
                attempt: 2,
            },
            claim: other.claim.id.clone(),
            stage: stage.id.clone(),
            persona: stage.persona,
            agent_model: thala_testkit::builders::builder_model(),
            shell: Shell::Bash,
            stage_contract_digest: stage.contract_digest(),
            input: other.jobs[0].input.clone(),
            reservation: ReservationId::from(format!("{}-build-2-r", other.claim.id)),
            generation: 1,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        let entry = |suffix: &str, kind| LedgerEntry {
            id: LedgerEntryId::from(format!("{}-build-2-{suffix}", other.claim.id)),
            budget: other.budgets[0].id.clone(),
            reservation: job.reservation.clone(),
            kind,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(0),
        };
        let record = DispatchRecord {
            estimate: entry("estimate", LedgerKind::Estimate),
            reserve: entry("reserve", LedgerKind::Reserve),
            job: job.clone(),
        };
        assert_eq!(
            thala_store::write::dispatch_job(&connection, &record, 8, 10).unwrap(),
            thala_store::write::DispatchOutcome::Dispatched
        );
        assert!(thala_store::write::begin_launch(
            &connection,
            &job.r#ref,
            JobIsolation::UidSeparated
        )
        .unwrap());
        thala_store::write::launch_job(
            &connection,
            &job.r#ref,
            &thala_domain::job::RuntimeEnvelope {
                runtime_instance_id: "runtime".into(),
                pid: 501,
                process_start_time: 502,
                process_group_id: 503,
                nonce: format!("nonce-{}", job.r#ref.job),
            },
            12,
        )
        .unwrap();
    }
    let operation = request_merge(&connection, &head);
    let config = fixture_config(&fixture, &head);
    let mut tips = TargetTipWatch::default();
    tick(&connection, &config, &mut fixture, &mut tips);
    let merged = thala_store::facts::load_merge_intent(&connection, &operation.id)
        .unwrap()
        .expect("head 的 Merge 必須在第一個 tick 執行，不等 B／C 的 job")
        .planned_commit;
    assert_eq!(main_tip(&fixture), merged);
    for other in &others {
        assert!(
            load(&connection, other)
                .jobs
                .iter()
                .any(|job| job.r#ref.attempt == 2 && matches!(job.state, JobState::Launched(_))),
            "B／C 的 builder job 仍在進行：{:?}",
            load(&connection, other).jobs
        );
    }
}

#[test]
fn s12a_head_merged_triggers_non_head_resync_daemon() {
    let mut fixture = RepoFixture::init(false);
    let connection = thala_store::connection::open_in_memory().unwrap();
    let base = main_tip(&fixture);
    let a = queue_claim(
        &mut fixture,
        &connection,
        "que1-a",
        &base,
        b"a\n",
        true,
        true,
    );
    let b = queue_claim(
        &mut fixture,
        &connection,
        "que1-b",
        &base,
        b"b\n",
        true,
        false,
    );
    let c = queue_claim(
        &mut fixture,
        &connection,
        "que1-c",
        &base,
        b"c\n",
        false,
        false,
    );
    let old_b_ship = b.ship_candidates[0].id.clone();
    request_merge(&connection, &a);
    let config = fixture_config(&fixture, &a);
    let mut tips = TargetTipWatch::default();
    for _ in 0..3 {
        tick(&connection, &config, &mut fixture, &mut tips);
    }
    let merged = main_tip(&fixture);
    assert_ne!(merged, base, "A 必須先 merge");
    let b_now = load(&connection, &b);
    assert!(b_now.merge_queue.is_head, "B 自動接替 head");
    let rebuilt = b_now
        .ship_candidates
        .iter()
        .find(|ship| ship.expected_target.commit == merged)
        .expect("B 必須在 A merge 後的 tip 上自動重建 ship candidate");
    assert_ne!(rebuilt.id, old_b_ship);
    assert!(
        b_now
            .jobs
            .iter()
            .any(|job| job.current && job.input.ship_candidate_input.as_ref() == Some(&rebuilt.id)),
        "必要 gate 以新 ship candidate 重跑：{:?}",
        rendered(&connection, &b)
    );
    assert!(
        !b_now
            .git_operations
            .iter()
            .any(|op| op.kind == GitOperationKind::Merge),
        "不得以舊 base 的 ship merge"
    );
    assert!(
        !asks_main_agent(&connection, &b),
        "{:?}",
        rendered(&connection, &b)
    );
    let c_now = load(&connection, &c);
    assert_eq!(c_now.merge_queue.ahead, vec![b.claim.id.clone()]);
    assert!(
        !asks_main_agent(&connection, &c),
        "{:?}",
        rendered(&connection, &c)
    );
}

#[test]
fn s12a_target_advance_reuses_approval_when_diff_unchanged() {
    let mut fixture = RepoFixture::init(false);
    let connection = thala_store::connection::open_in_memory().unwrap();
    let base = main_tip(&fixture);
    let a = queue_claim(
        &mut fixture,
        &connection,
        "que2-a",
        &base,
        b"a\n",
        true,
        true,
    );
    let config = fixture_config(&fixture, &a);
    let moved = advance_target(&fixture, "que2-other.txt");
    let mut tips = TargetTipWatch::default();
    for _ in 0..3 {
        tick(&connection, &config, &mut fixture, &mut tips);
    }
    assert_eq!(main_tip(&fixture), moved, "gate 重跑前不得 merge");
    let ship = harvest_ship_gate(&connection, &a, "integration-gate", true);
    assert_eq!(
        ship.expected_target.commit, moved,
        "必要 gate 在新 tip 的 ship 上重跑"
    );
    for _ in 0..3 {
        tick(&connection, &config, &mut fixture, &mut tips);
    }
    let now = load(&connection, &a);
    let merge = now
        .git_operations
        .iter()
        .find(|op| op.kind == GitOperationKind::Merge)
        .expect("work-diff 不變：沿用 approval 直接 merge");
    assert_eq!(merge.ship_candidate.as_ref(), Some(&ship.id));
    assert_ne!(main_tip(&fixture), moved);
    assert_eq!(final_approvals(&now), 1, "不得重新要求 final approval");
    let waits = thala_store::facts::load_approval_waits(&connection, &a.claim.id).unwrap();
    assert!(waits.is_empty(), "沿用 approval 不產生等待：{waits:?}");
}

#[test]
fn m5_que3_non_head_auto_resync_under_continuous_target_advance() {
    let mut fixture = RepoFixture::init(false);
    let connection = thala_store::connection::open_in_memory().unwrap();
    let base = main_tip(&fixture);
    let a = queue_claim(
        &mut fixture,
        &connection,
        "que3-a",
        &base,
        b"a\n",
        true,
        true,
    );
    let b = queue_claim_files_with_resync(
        &mut fixture,
        &connection,
        "que3-b",
        &base,
        &[("que3-b.txt", b"b\n")],
        true,
        false,
        true,
    );
    let c = queue_claim_files_with_resync(
        &mut fixture,
        &connection,
        "que3-c",
        &base,
        &[("que3-c.txt", b"c\n")],
        true,
        false,
        true,
    );
    let d = queue_claim_files_with_resync(
        &mut fixture,
        &connection,
        "que3-d",
        &base,
        &[("que3-d.txt", b"d\n")],
        true,
        false,
        true,
    );
    let config = fixture_config(&fixture, &a);
    let mut tips = TargetTipWatch::default();
    let mut tips_seen = Vec::new();
    for round in 0..3 {
        let moved = advance_target(&fixture, &format!("que3-other-{round}.txt"));
        for _ in 0..3 {
            tick(&connection, &config, &mut fixture, &mut tips);
        }
        let a_now = load(&connection, &a);
        assert!(
            a_now
                .ship_candidates
                .iter()
                .any(|ship| ship.expected_target.commit == moved),
            "round {round}：head 必須在新 tip 自動重建"
        );
        for claim in [&a, &b, &c, &d] {
            assert!(
                !asks_main_agent(&connection, claim),
                "round {round}：{} 不得需要介入：{:?}",
                claim.claim.id,
                rendered(&connection, claim)
            );
        }
        for claim in [&b, &c, &d] {
            let now = load(&connection, claim);
            assert!(
                now.git_operations.iter().any(|operation| {
                    operation.kind == GitOperationKind::Resync
                        && operation
                            .expected_target
                            .as_ref()
                            .is_some_and(|target| target.commit == moved)
                        && matches!(
                            operation.result,
                            Some(thala_domain::git_operation::GitOperationResult::Succeeded {
                                resync: Some(_),
                                ..
                            })
                        )
                }),
                "round {round}：非 head {} 必須對新 target 自動完成 Resync：{:?}",
                claim.claim.id,
                now.git_operations
            );
        }
        tips_seen.push(moved);
    }
    let manual_recovery_decisions: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM decisions WHERE origin = 'manual_recovery'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let manual_recovery_requests: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM answer_requests WHERE origin = 'manual_recovery'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(manual_recovery_decisions, 0);
    assert_eq!(manual_recovery_requests, 0);
    assert!(thala_store::facts::load_interventions(&connection)
        .unwrap()
        .is_empty());
    harvest_ship_gate(&connection, &a, "integration-gate", true);
    for _ in 0..4 {
        tick(&connection, &config, &mut fixture, &mut tips);
    }
    let merged = main_tip(&fixture);
    assert_ne!(Some(&merged), tips_seen.last(), "A 以沿用的 approval merge");
    for _ in 0..8 {
        let b_now = load(&connection, &b);
        if b_now
            .ship_candidates
            .iter()
            .any(|ship| ship.expected_target.commit == merged)
        {
            break;
        }
        let ready_jobs = b_now
            .jobs
            .iter()
            .filter(|job| job.current && matches!(job.state, JobState::Ready))
            .cloned()
            .collect::<Vec<_>>();
        for job in ready_jobs {
            harvest_pass(&connection, &b, &job);
        }
        tick(&connection, &config, &mut fixture, &mut tips);
    }
    let b_now = load(&connection, &b);
    assert!(b_now.merge_queue.is_head);
    assert!(
        b_now
            .ship_candidates
            .iter()
            .any(|ship| ship.expected_target.commit == merged),
        "非 head 的 B 成為 head 後在最新 tip 自動重建：tip={merged} ships={:?} operations={:?} rendered={:?}",
        b_now.ship_candidates,
        b_now.git_operations,
        rendered(&connection, &b)
    );
    for claim in [&b, &c, &d] {
        assert!(
            !asks_main_agent(&connection, claim),
            "{:?}",
            rendered(&connection, claim)
        );
    }
}

#[test]
fn c7_a_daemon_integration_fail_requeues_builder_keeps_review() {
    let mut fixture = RepoFixture::init(false);
    let connection = thala_store::connection::open_in_memory().unwrap();
    let base = main_tip(&fixture);
    // 各自通過（unit gate、review）但合併後 integration 失敗：target 前進後在新 tip 重跑失敗。
    let a = queue_claim(&mut fixture, &connection, "c7a", &base, b"a\n", true, true);
    let config = fixture_config(&fixture, &a);
    let moved = advance_target(&fixture, "c7a-break.txt");
    let mut tips = TargetTipWatch::default();
    for _ in 0..3 {
        tick(&connection, &config, &mut fixture, &mut tips);
    }
    let failed = harvest_ship_gate(&connection, &a, "integration-gate", false);
    assert_eq!(failed.expected_target.commit, moved);
    for _ in 0..3 {
        tick(&connection, &config, &mut fixture, &mut tips);
    }
    let now = load(&connection, &a);
    assert_eq!(main_tip(&fixture), moved, "integration 失敗不得 merge");
    assert!(
        !now.git_operations
            .iter()
            .any(|op| op.kind == GitOperationKind::Merge),
        "{:?}",
        now.git_operations
    );
    assert!(
        now.jobs.iter().any(|job| job.current
            && job.stage.as_ref() == "build"
            && matches!(job.state, JobState::Ready)),
        "回 builder 修復：{:?}",
        rendered(&connection, &a)
    );
    let review = now
        .evidence
        .iter()
        .find(|evidence| matches!(evidence.producer, EvidenceProducer::Reviewer { .. }))
        .expect("review evidence");
    assert!(review.accepted, "review evidence 依失效矩陣保留");
    let source = now
        .candidates
        .iter()
        .find(|candidate| EvidenceSubject::Candidate(candidate.id.clone()) == review.subject)
        .unwrap();
    let pins = now
        .gates
        .iter()
        .map(|gate| gate.identity())
        .collect::<Vec<_>>();
    assert!(
        matches!(
            thala_domain::evidence::evidence_applicability(
                review,
                &review.subject,
                &source.surfaces(now.spec.content_digest()),
                &pins
            ),
            thala_domain::evidence::Applicability::Applicable
        ),
        "integration 失敗本身不使 review evidence 失效"
    );
}

// ---- F-P4-1、F-P4-2（§8.6；P4 conflict flow 的 daemon 串接）----

fn git_stdout(fixture: &RepoFixture, args: &[&str]) -> String {
    let output = fixture
        .cli
        .run_with_timeout(args, Duration::from_secs(60))
        .unwrap();
    assert!(output.status.success(), "git {args:?} failed");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn current_job(connection: &Connection, claim: &ClaimFacts, stage: &str) -> Job {
    let facts = load(connection, claim);
    facts
        .jobs
        .iter()
        .find(|job| {
            job.current && job.stage.as_ref() == stage && matches!(job.state, JobState::Ready)
        })
        .unwrap_or_else(|| {
            panic!(
                "{} 沒有 Ready 的 {stage} job：{:?}",
                claim.claim.id,
                rendered(connection, claim)
            )
        })
        .clone()
}

/// 啟動 Core 派出的 Ready job，並以指定的 candidate／evidence 收取（同 production harvest 交易）。
fn harvest_job(
    connection: &Connection,
    claim: &ClaimFacts,
    job: &Job,
    candidate: Option<thala_domain::candidate::Candidate>,
    evidence: Option<thala_domain::evidence::Evidence>,
) {
    assert!(
        thala_store::write::begin_launch(connection, &job.r#ref, JobIsolation::UidSeparated)
            .unwrap()
    );
    let envelope = thala_domain::job::RuntimeEnvelope {
        runtime_instance_id: "runtime".into(),
        pid: 601,
        process_start_time: 602,
        process_group_id: 603,
        nonce: format!("nonce-{}-{}", job.r#ref.job, job.r#ref.attempt),
    };
    thala_store::write::launch_job(connection, &job.r#ref, &envelope, 12).unwrap();
    let reserve = thala_store::facts::load_ledger(connection, &claim.claim.id)
        .unwrap()
        .into_iter()
        .find(|entry| entry.reservation == job.reservation && entry.kind == LedgerKind::Reserve)
        .expect("job reservation");
    let record = thala_store::write::HarvestRecord {
        quality: None,
        job: job.r#ref.clone(),
        result: thala_domain::job::JobResult {
            binding: thala_domain::job::JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: envelope.runtime_instance_id.clone(),
                resolved_agent_model: job.agent_model.clone(),
                actual_build: job.input.expected_build,
            },
            outcome: thala_domain::job::JobOutcome::Completed {
                payload: serde_json::json!({"status": "ok", "findings": []}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(0),
            terminal_exit: Some(0),
        },
        isolation: JobIsolation::UidSeparated,
        candidate,
        evidence,
        settle: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("{}-{}-settle", job.r#ref.job, job.r#ref.attempt)),
            budget: reserve.budget.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Settle,
            amount: Units(0),
            job: Some(job.r#ref.clone()),
            settlement_key: Some(thala_domain::budget::SettlementKey::new(format!(
                "{}:{}:terminal",
                job.r#ref.job, job.r#ref.attempt
            ))),
            seq: Seq(0),
        }),
        release: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("{}-{}-release", job.r#ref.job, job.r#ref.attempt)),
            budget: reserve.budget.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Release,
            amount: reserve.amount,
            job: None,
            settlement_key: None,
            seq: Seq(0),
        }),
        quota: None,
    };
    let outcome =
        thala_store::write::harvest_job_result_with_usage(connection, &record, None, 13).unwrap();
    assert!(
        matches!(outcome, thala_store::write::HarvestOutcome::Collected(_)),
        "{outcome:?}"
    );
}

struct ConflictFlow {
    fixture: RepoFixture,
    connection: Connection,
    config: DaemonConfig,
    tips: TargetTipWatch,
    b: ClaimFacts,
    conflicted: ShipCandidate,
    resolution: thala_domain::candidate::Candidate,
    resolved_tree: thala_domain::ids::TreeId,
}

/// A、B 都改 `shared.txt` 同一行，B 另改 `p4-b-only.txt`。A 先 merge；B 成為 head 後在 A 的 tip
/// 上形成衝突 ship → Core 派解衝突 builder → 以 store 收取解衝突結果（只改衝突 hunk）。
fn conflict_flow() -> ConflictFlow {
    let mut fixture = RepoFixture::init(false);
    let connection = thala_store::connection::open_in_memory().unwrap();
    let start = main_tip(&fixture);
    fixture
        .cli
        .run_with_timeout(
            ["checkout", "--detach", "-f", start.as_ref()],
            Duration::from_secs(60),
        )
        .unwrap();
    let base = fixture.commit_file("shared.txt", b"one\nbase\nthree\n", "shared base");
    fixture.branch("main", &base);
    let a = queue_claim_files(
        &mut fixture,
        &connection,
        "p4-a",
        &base,
        &[("shared.txt", b"one\nfrom-a\nthree\n")],
        true,
        true,
    );
    let b = queue_claim_files(
        &mut fixture,
        &connection,
        "p4-b",
        &base,
        &[
            ("p4-b-only.txt", b"only in b\n"),
            ("shared.txt", b"one\nfrom-b\nthree\n"),
        ],
        false,
        true,
    );
    request_merge(&connection, &a);
    let config = fixture_config(&fixture, &a);
    let mut tips = TargetTipWatch::default();
    for _ in 0..4 {
        tick(&connection, &config, &mut fixture, &mut tips);
    }
    let merged = main_tip(&fixture);
    assert_ne!(merged, base, "A 必須先 merge");
    let b_now = load(&connection, &b);
    let conflicted = b_now
        .ship_candidates
        .iter()
        .find(|ship| ship.expected_target.commit == merged && ship.conflict.is_some())
        .unwrap_or_else(|| {
            panic!(
                "B 在 A 的 tip 上必須形成衝突 ship：{:?}",
                rendered(&connection, &b)
            )
        })
        .clone();
    let builder = current_job(&connection, &b, "build");
    assert_eq!(
        builder.input.ship_candidate_input.as_ref(),
        Some(&conflicted.id),
        "解衝突 builder 綁衝突 ship"
    );
    // 解衝突 builder 的產出：以 A 的 tip 為第二父的 merge commit，只改衝突的那一行。
    let source = b_now.candidates[0].clone();
    let source_commit = fixture.cli.resolve_ref("refs/heads/p4-b").unwrap().unwrap();
    fixture
        .cli
        .run_with_timeout(
            ["checkout", "--detach", "-f", source_commit.as_ref()],
            Duration::from_secs(60),
        )
        .unwrap();
    std::fs::write(
        fixture.dir.path().join("shared.txt"),
        "one\nfrom-a-and-b\nthree\n",
    )
    .unwrap();
    git_stdout(&fixture, &["add", "shared.txt"]);
    let tree = git_stdout(&fixture, &["write-tree"]);
    let resolved = CommitId::from(git_stdout(
        &fixture,
        &[
            "commit-tree",
            &tree,
            "-p",
            source_commit.as_ref(),
            "-p",
            merged.as_ref(),
            "-m",
            "resolve shared.txt",
        ],
    ));
    fixture.branch("p4-b-resolved", &resolved);
    let CandidateIdentity::Git {
        base: source_base, ..
    } = &source.identity
    else {
        panic!("git candidate");
    };
    let identity = fixture
        .cli
        .candidate_identity_of(&b.claim.id, &resolved, source_base)
        .unwrap();
    let resolution = thala_domain::candidate::Candidate::new(
        b.claim.id.clone(),
        identity,
        b_now.spec.version,
        thala_domain::candidate::Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::ConflictResolution {
                from: source.id.clone(),
                ship_candidate: conflicted.id.clone(),
            },
        },
        Some(
            thala_domain::candidate::AcceptanceRecord::new(
                Some(builder.r#ref.clone()),
                None,
                Seq(0),
                thala_domain::candidate::CandidateChecks {
                    commit_exists: true,
                    lineage_ok: true,
                    within_allowed_scope: true,
                    branch_rules_ok: true,
                    terminal_collected: true,
                },
            )
            .unwrap(),
        ),
    );
    harvest_job(&connection, &b, &builder, Some(resolution.clone()), None);
    let resolved_tree = thala_domain::ids::TreeId::from(tree);
    ConflictFlow {
        fixture,
        connection,
        config,
        tips,
        b,
        conflicted,
        resolution,
        resolved_tree,
    }
}

#[test]
fn p4_reviewer_sees_only_conflict_resolution_diff() {
    use thala_domain::ports::GitHistoryPort;
    let mut flow = conflict_flow();
    for _ in 0..3 {
        tick(
            &flow.connection,
            &flow.config,
            &mut flow.fixture,
            &mut flow.tips,
        );
    }
    let reviewer = current_job(&flow.connection, &flow.b, "review");
    let resolution = load(&flow.connection, &flow.b)
        .candidates
        .into_iter()
        .find(|candidate| {
            matches!(
                candidate.lineage.origin,
                CandidateOrigin::ConflictResolution { .. }
            )
        })
        .expect("resolution candidate accepted");
    assert_eq!(resolution.identity, flow.resolution.identity);
    assert_eq!(
        reviewer.input.candidate_input.as_ref(),
        Some(&resolution.id),
        "reviewer 只審 resolution candidate"
    );
    assert_eq!(
        reviewer.input.expected_build,
        Some(thala_domain::ids::BuildId::of_candidate(
            &resolution.identity
        ))
    );
    // reviewer 判斷的 diff 是衝突 ship 的 auto-merge 結果 → 解衝突結果，不含 B 的其他修改。
    let diff = flow
        .fixture
        .cli
        .resolution_diff_checked(&flow.conflicted.result_tree, &flow.resolved_tree)
        .unwrap();
    let files = diff
        .regions
        .iter()
        .map(|region| region.file.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(files, BTreeSet::from(["shared.txt"]), "{diff:?}");
    let resolution_patch = git_stdout(
        &flow.fixture,
        &[
            "diff",
            flow.conflicted.result_tree.as_ref(),
            flow.resolved_tree.as_ref(),
        ],
    );
    let CandidateIdentity::Git { base, .. } = &flow.resolution.identity else {
        panic!("resolution candidate is a git candidate");
    };
    let resolved_commit = flow
        .fixture
        .cli
        .resolve_ref("refs/heads/p4-b-resolved")
        .unwrap()
        .unwrap();
    let full_candidate_patch = git_stdout(
        &flow.fixture,
        &["diff", base.as_ref(), resolved_commit.as_ref()],
    );
    assert!(
        resolution_patch.contains("from-a-and-b"),
        "{resolution_patch}"
    );
    assert!(
        !resolution_patch.contains("p4-b-only.txt"),
        "{resolution_patch}"
    );
    assert!(
        !resolution_patch.contains("only in b"),
        "{resolution_patch}"
    );
    assert!(
        full_candidate_patch.contains("only in b"),
        "counterexample must exist in the full candidate diff: {full_candidate_patch}"
    );
    assert!(
        thala_domain::ship_candidate::resolution_within_hunks(
            &diff,
            &flow.conflicted.conflict.as_ref().unwrap().hunks
        ) == thala_domain::ship_candidate::ResolutionSurface::WithinHunks
    );
    // F-P4-2：省略 resolution diff 或改送完整 diff 都必須紅。
    // Observe bytes read by the fake reviewer through production launch and wrapper, rather
    // than treating the independently computed patch above as the reviewer's actual input.
    #[cfg(all(unix, feature = "test-support"))]
    {
        let input = reviewer_launch::capture_input(&flow, &reviewer);
        assert!(
            input.contains("from-a-and-b"),
            "reviewer 未收到衝突修正：{input}"
        );
        assert!(
            !input.contains("p4-b-only.txt"),
            "reviewer 收到既有修改：{input}"
        );
        assert!(
            !input.contains("only in b"),
            "reviewer 收到既有修改內容：{input}"
        );
        assert!(
            input.contains(&resolution_patch),
            "reviewer 必須收到 auto-merge tree → resolved tree 的實際 patch：{input}"
        );
    }
}

#[cfg(all(unix, feature = "test-support"))]
mod reviewer_launch {
    use super::*;
    use crate::platform::{LaunchError, ProcessTreePort};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::job::{LaunchRecord, ProcessFacts, RuntimeRecord};

    struct ReviewerProcessTree;

    impl ProcessTreePort for ReviewerProcessTree {
        fn spawn_wrapper(
            &self,
            launch_path: &str,
            config_path: &str,
            _launch: &LaunchRecord,
        ) -> Result<Child, LaunchError> {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "core_loop::m5_wp7_tests::reviewer_launch::wrapper_child",
                    "--nocapture",
                ])
                .env_clear()
                .env("WP7_REVIEW_LAUNCH", launch_path)
                .env("WP7_REVIEW_CONFIG", config_path)
                .stdin(Stdio::null());
            crate::platform::unix::install_session_leader(&mut command);
            command
                .spawn()
                .map_err(|error| LaunchError::Spawn(error.to_string()))
        }

        fn probe(&self, runtime: &RuntimeRecord) -> ProcessFacts {
            crate::platform::unix::process_tree_port(BTreeMap::new()).probe(runtime)
        }

        fn nonce_process_exists(&self, nonce: &str, launch: &LaunchRecord) -> Option<bool> {
            crate::platform::unix::process_tree_port(BTreeMap::new())
                .nonce_process_exists(nonce, launch)
        }

        fn kill_tree(&self, runtime: &RuntimeRecord, grace_secs: u64) -> Result<(), LaunchError> {
            crate::platform::unix::process_tree_port(BTreeMap::new()).kill_tree(runtime, grace_secs)
        }

        fn kill_by_nonce(&self, launch: &LaunchRecord, grace_secs: u64) -> Result<(), LaunchError> {
            crate::platform::unix::process_tree_port(BTreeMap::new())
                .kill_by_nonce(launch, grace_secs)
        }
    }

    #[test]
    fn wrapper_child() {
        let (Some(launch_path), Some(config_path)) = (
            std::env::var_os("WP7_REVIEW_LAUNCH"),
            std::env::var_os("WP7_REVIEW_CONFIG"),
        ) else {
            return;
        };
        let launch: LaunchRecord = crate::envelope_io::read_json(&launch_path).unwrap();
        let config = crate::config::load_config(&config_path).unwrap();
        crate::platform::unix::authorize_test_wrapper_reaper(&launch.nonce);
        let args = vec![
            "job-wrapper".into(),
            "--launch".into(),
            Path::new(&launch_path).to_string_lossy().into_owned(),
            "--config".into(),
            Path::new(&config_path).to_string_lossy().into_owned(),
            format!("--thala-nonce={}", launch.nonce),
        ];
        crate::wrapper::run_wrapper(launch_path, &config, &args).unwrap();
    }

    pub(super) fn capture_input(flow: &ConflictFlow, reviewer: &Job) -> String {
        // The builder result was harvested directly by this fixture; register its real Git ref
        // through the same durable operation/reconcile path required by production launch.
        let resolved = flow
            .fixture
            .cli
            .resolve_ref("refs/heads/p4-b-resolved")
            .unwrap()
            .unwrap();
        let operation = GitOperation {
            id: OperationId::from("p4-review-candidate-ref"),
            claim: flow.b.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(resolved),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(flow.resolved_tree.clone())),
            ship_candidate: None,
            candidate: reviewer.input.candidate_input.clone(),
            child_candidate: None,
            requested_seq: next_facts_seq(&flow.connection).unwrap(),
            result: None,
        };
        thala_store::write::insert_git_operation(&flow.connection, &operation).unwrap();
        let result = flow.fixture.cli.clone().execute(&operation).unwrap();
        thala_store::write::record_git_operation_result(&flow.connection, &operation.id, &result)
            .unwrap();
        let mut config = flow.config.clone();
        config
            .inherited_env
            .insert("PATH".into(), "/usr/bin:/bin".into());
        config.same_uid_execution_enabled = true;
        let mut authorization = load(&flow.connection, &flow.b).authorization;
        authorization.version += 1;
        authorization.same_uid_opt_in = true;
        thala_store::write::insert_authorization_version(
            &flow.connection,
            &flow.b.claim.id,
            authorization.version,
            &authorization,
        )
        .unwrap();

        let executable = flow.fixture.dir.path().join("fake-reviewer");
        std::fs::write(
            &executable,
            "#!/bin/sh\n/bin/cat > \"$HOME/reviewer-input.stdin\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let harness = match reviewer.agent_model.harness.as_str() {
            "claude" => HarnessKind::Claude,
            other => panic!("unexpected fixture reviewer harness: {other}"),
        };
        config
            .harness_executables
            .insert(harness, executable.to_string_lossy().into_owned());
        config.harness_tables = vec![crate::agents::HarnessCommandTable {
            harness,
            subscription: reviewer.agent_model.harness.clone(),
            executable_env: "WP7_REVIEWER".into(),
            commands: BTreeMap::new(),
            markers: Vec::new(),
            models: vec![reviewer.agent_model.model.clone()],
            model_aliases: Vec::new(),
            launch_argv: vec!["--model".into(), "{model}".into()],
            identity_pointer: None,
            skill_support: SkillSupport::MaterializedDirectory,
            skill_usage_reporting: false,
            credential_files: Vec::new(),
            env_passthrough: Vec::new(),
            dispatch_enabled: true,
            config_files: Vec::new(),
        }];
        let discovery = DiscoveryRecord {
            harness,
            unavailable_reason: None,
            cli_present: true,
            version: Some("fake-reviewer".into()),
            available_models: vec![reviewer.agent_model.model.clone()],
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: Default::default(),
            observed_unix: unix_now(),
            login_failure_valid_until_unix: None,
        };
        let mut wrappers = Vec::new();
        let mut doctor = Vec::new();
        crate::launch::launch_ready_jobs(
            &config,
            &flow.connection,
            "runtime",
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(harness, discovery)]),
            &mut doctor,
            &mut wrappers,
            &ReviewerProcessTree,
        )
        .unwrap();
        assert!(!wrappers.is_empty(), "reviewer 未啟動：{doctor:?}");
        for mut wrapper in wrappers {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                if let Some(status) = wrapper.try_wait().unwrap() {
                    assert!(status.success(), "wrapper failed: {status}");
                    break;
                }
                if Instant::now() >= deadline {
                    wrapper.kill().unwrap();
                    wrapper.wait().unwrap();
                    panic!("reviewer wrapper 逾時");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let job_home = Path::new(&config.paths.job_home_root)
            .join(format!("{}@{}", reviewer.r#ref.job, reviewer.r#ref.attempt));
        std::fs::read_to_string(job_home.join("reviewer-input.stdin"))
            .unwrap_or_else(|error| panic!("fake reviewer 未擷取 stdin：{error}; {doctor:?}"))
    }
}

/// 收取 gate job 的 Fail evidence（terminal 退出碼 1，同 production `harvest::build_evidence`）。
#[cfg(all(unix, feature = "test-support"))]
pub(super) fn harvest_gate_fail(connection: &Connection, claim: &ClaimFacts, job: &Job) {
    let facts = load(connection, claim);
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == job.stage)
        .unwrap();
    let gate = stage
        .outputs
        .iter()
        .find_map(|output| match output {
            thala_domain::plan::StageOutput::Evidence { gate } => {
                facts.gates.iter().find(|definition| &definition.id == gate)
            }
            _ => None,
        })
        .expect("gate stage");
    let evidence = production_gate_evidence(&facts, job, gate, 1);
    harvest_job(connection, claim, job, None, Some(evidence));
}

/// 收取 gate 或 reviewer job 的 Pass evidence：gate job 直接由 production `harvest::build_evidence` 組，
/// reviewer job 依其形狀組。
pub(super) fn harvest_pass(connection: &Connection, claim: &ClaimFacts, job: &Job) {
    let facts = load(connection, claim);
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == job.stage)
        .unwrap();
    let gate = stage.outputs.iter().find_map(|output| match output {
        thala_domain::plan::StageOutput::Evidence { gate } => {
            facts.gates.iter().find(|definition| &definition.id == gate)
        }
        _ => None,
    });
    if let Some(gate) = gate {
        let evidence = production_gate_evidence(&facts, job, gate, 0);
        harvest_job(connection, claim, job, None, Some(evidence));
        return;
    }
    let spec_digest = facts
        .latest_spec
        .as_ref()
        .unwrap_or(&facts.spec)
        .content_digest();
    let (subject, surfaces, candidate_origin) = match &job.input.ship_candidate_input {
        Some(id) => {
            let ship = facts
                .ship_candidates
                .iter()
                .find(|ship| &ship.id == id)
                .unwrap();
            let source = facts
                .candidates
                .iter()
                .find(|candidate| candidate.id == ship.source)
                .unwrap();
            (
                EvidenceSubject::ShipCandidate(id.clone()),
                ship.surfaces(source, spec_digest).surfaces,
                source.lineage.origin.clone(),
            )
        }
        None => {
            let id = job.input.candidate_input.clone().expect("candidate input");
            let candidate = facts
                .candidates
                .iter()
                .find(|candidate| candidate.id == id)
                .unwrap();
            (
                EvidenceSubject::Candidate(id),
                candidate.surfaces(spec_digest).surfaces,
                candidate.lineage.origin.clone(),
            )
        }
    };
    let (producer, required_surfaces, criteria) = (
        EvidenceProducer::Reviewer {
            round: job.r#ref.attempt,
        },
        surfaces,
        facts
            .spec
            .acceptance_criteria
            .iter()
            .filter(|criterion| {
                matches!(
                    criterion.verification,
                    thala_domain::spec::VerificationKind::Review { .. }
                )
            })
            .map(|criterion| criterion.id.clone())
            .collect(),
    );
    let mut evidence = facts.evidence[0].clone();
    evidence.id = EvidenceId::from(format!(
        "e-{}",
        &Digest::of(&(&job.r#ref, &subject, &producer, Some(0_i32))).to_string()[..16]
    ));
    evidence.subject = subject;
    evidence.producer = producer;
    evidence.criteria = criteria;
    evidence.required_surfaces = required_surfaces;
    evidence.verdict = EvidenceVerdict::Pass;
    evidence.origin = job.r#ref.clone();
    evidence.provenance = thala_domain::evidence::Provenance {
        agent_model: job.agent_model.clone(),
        persona: job.persona,
        workflow_kind: facts.workflow.kind,
        candidate_origin: Some(candidate_origin),
    };
    evidence.freshness = None;
    evidence.accepted = true;
    harvest_job(connection, claim, job, None, Some(evidence));
}

#[test]
fn p4_daemon_conflict_resolution_chain_reaches_derived_approval() {
    let mut flow = conflict_flow();
    let resolution_id = flow.resolution.id.clone();
    let mut asked = false;
    let mut merged = false;
    let mut trail = Vec::new();
    for _ in 0..24 {
        tick(
            &flow.connection,
            &flow.config,
            &mut flow.fixture,
            &mut flow.tips,
        );
        let now = load(&flow.connection, &flow.b);
        let view = rendered(&flow.connection, &flow.b);
        trail.push(view.clone());
        if now
            .git_operations
            .iter()
            .any(|op| op.kind == GitOperationKind::Merge && op.result.is_some())
        {
            merged = true;
            break;
        }
        let stuck_in_conflict = now.jobs.iter().any(|job| {
            job.current && job.stage.as_ref() == "build" && matches!(job.state, JobState::Ready)
        });
        assert!(!stuck_in_conflict, "不得回到解衝突 builder：{trail:?}");
        if !asked
            && view.iter().any(|action| {
                action.contains(flow.conflicted.id.as_ref()) && action.starts_with("請主 agent")
            })
        {
            // The same daemon facts also admit the qualified scope path: the judgment stub must
            // produce a DerivedApproval bound to this resolution candidate.
            use thala_domain::judgment::{JudgmentPoint, QualificationKey};
            let qualification = QualificationKey {
                model_rev: "fixture-model".into(),
                criteria_rev: "fixture-criteria".into(),
                schema_rev: "fixture-schema".into(),
                domain: "conflict-scope".into(),
                dataset_rev: "fixture-dataset".into(),
            };
            let mut qualified_facts = now.clone();
            qualified_facts.authorization.auto_adopt_judgment.insert(
                JudgmentPoint::ConflictResolutionScope,
                qualification.clone(),
            );
            let judgment = thala_testkit::judgment_stub::JudgmentStub::answer(
                JudgmentPoint::ConflictResolutionScope,
                serde_json::json!({"scope_unchanged": true}),
                qualification,
            );
            let history = ConflictPreviewHistory::new(
                &qualified_facts,
                &flow.fixture.cli,
                Some(&flow.connection),
            );
            let Derivation::Continue(qualified_step) =
                thala_domain::next_step::derive_next_step(&qualified_facts, &history, &judgment)
            else {
                panic!("qualified conflict scope derivation must continue");
            };
            assert!(matches!(
                qualified_step.trace.derived_approval.as_ref(),
                Some(thala_domain::decision::DecisionKind::DerivedApproval {
                    new_source,
                    ..
                }) if new_source == &resolution_id
            ));
            assert!(qualified_step.trace.judgments.iter().any(|record| {
                record.request.point == JudgmentPoint::ConflictResolutionScope
                    && record.outcome == thala_domain::judgment::JudgmentOutcome::Adopted
            }));
            // scope 判斷未 qualified（DeterministicFallback）→ 規則路徑：主 agent 核准衝突範圍。
            thala_store::write::request_answer(
                &flow.connection,
                &thala_domain::decision::AnswerRequest {
                    claim: flow.b.claim.id.clone(),
                    question: thala_domain::next_step::Question::ConflictScopeNeedsApproval {
                        ship_candidate_id: flow.conflicted.id.clone(),
                        resolution_candidate: resolution_id.clone(),
                    },
                    answer: thala_domain::decision::AnswerRecord::Approve,
                    origin: DecisionOrigin::MainAgentCli,
                },
            )
            .unwrap();
            asked = true;
            continue;
        }
        for job in now
            .jobs
            .iter()
            .filter(|job| job.current && matches!(job.state, JobState::Ready))
        {
            harvest_pass(&flow.connection, &flow.b, job);
        }
    }
    assert!(asked, "未 qualified 的 scope 判斷必須交主 agent：{trail:?}");
    assert!(
        merged,
        "解衝突鏈必須走到 merge，不得卡在 conflict：{trail:?}"
    );
    let tip = main_tip(&flow.fixture);
    assert_eq!(
        git_stdout(&flow.fixture, &["show", &format!("{tip}:shared.txt")]),
        "one\nfrom-a-and-b\nthree"
    );
    let now = load(&flow.connection, &flow.b);
    let merge = now
        .git_operations
        .iter()
        .find(|op| op.kind == GitOperationKind::Merge)
        .unwrap();
    let shipped = now
        .ship_candidates
        .iter()
        .find(|ship| Some(&ship.id) == merge.ship_candidate.as_ref())
        .unwrap();
    assert_eq!(
        shipped.source, resolution_id,
        "merge 的是 resolution candidate"
    );
}
