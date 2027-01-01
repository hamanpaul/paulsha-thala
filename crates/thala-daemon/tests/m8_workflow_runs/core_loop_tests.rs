//! 從送件跑到合併：規劃用 planner 收到的骨架，派工、收取、採納、審查與 git 操作都走正式程式，
//! 只有 agent 的產出是假的。用來確認每種內建流程配上一般的驗收標準真的能完成。

use super::tests::m4_fixture_config;
use super::{run_tick, TargetTipWatch};
use crate::config::DaemonConfig;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;
use thala_domain::authorization::{AgentModel, IndependenceRequirement};
use thala_domain::budget::{
    Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, SettlementKey, Units,
};
use thala_domain::candidate::{AcceptanceRecord, Candidate, CandidateChecks, Surface};
use thala_domain::child_claim::ChildClaimAllowanceRecord;
use thala_domain::closure::Closure;
use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionOrigin};
use thala_domain::digest::Digest;
use thala_domain::evidence::EvidenceVerdict;
use thala_domain::facts::ClaimFacts;
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, BuildId, CandidateId, ClaimId, CommitId, GateId,
    LedgerEntryId, Seq,
};
use thala_domain::job::{
    Job, JobIsolation, JobOutcome, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
};
use thala_domain::next_step::Question;
use thala_domain::persona::Persona;
use thala_domain::projection::{MonitorQuery, SubmitPlacementRecord, SubmitRecord};
use thala_domain::snapshot::{Snapshot, SnapshotBody};
use thala_domain::spec::{AcceptanceCriterion, Spec, VerificationKind};
use thala_domain::workflow::WorkflowKind::{
    ClassifyChildren, CompareTournament, CrossValidation, GenerateSelect, MultiProducerIntegrate,
    SatisfyUntilDone,
};
use thala_domain::workflow::{
    child_criterion, child_workflow, reviewed_workflow, ChildClaimDeclaration, WorkflowKind,
};
use thala_git::fixture::RepoFixture;
use thala_store::connection::{open_path, StoreConnectionReceipt};
use thala_store::{facts, write};
use thala_testkit::builders::ClaimFactsBuilder;

const ROOT: &str = "root";
const ROUNDS: usize = 80;
const CHILDREN: [&str; 2] = ["store", "cli"];

struct Run {
    fixture: RepoFixture,
    db: StoreConnectionReceipt,
    config: DaemonConfig,
    tips: TargetTipWatch,
    /// 第一次審查要判為不通過的 claim。
    failing_reviews: BTreeSet<ClaimId>,
    /// 父 claim 的審查一律不通過。
    always_reject: bool,
    /// 在第幾輪把子 claim 的許可從授權移除。
    allowance_revoked_at: Option<usize>,
    /// planner 交出的父 plan 把 AC-1 也對到子 claim，並拿掉 gate 的 stage。
    drops_gate_stage: bool,
    /// 第一次整合 gate 要失敗。
    failing_gate: bool,
    /// 收到第一個審查結果後，目標分支多一個別人的 commit。
    target_moves: bool,
}

fn criterion(id: &str, statement: &str, verification: VerificationKind) -> AcceptanceCriterion {
    AcceptanceCriterion {
        id: AcceptanceCriterionId::from(id),
        statement: statement.into(),
        verification,
        gherkin: Vec::new(),
    }
}

/// 正式環境 repo 慣用的兩條：必過的整合 gate，以及不同模型的審查。
fn usual_criteria() -> Vec<AcceptanceCriterion> {
    vec![
        criterion(
            "AC-1",
            "整合測試通過",
            VerificationKind::MachineGate {
                gate: GateId::from("integration"),
            },
        ),
        criterion(
            "AC-2",
            "獨立審查通過",
            VerificationKind::Review {
                independence: IndependenceRequirement::DifferentAgentModel,
            },
        ),
    ]
}

/// 子 claim 只做自己的審查，合併前的 gate 由父 claim 執行。
fn child(parent: &Spec, name: &str) -> ChildClaimDeclaration {
    let mut spec = parent.clone();
    spec.id = "{parent_claim}+{child_name}".into();
    spec.goal = format!("完成 {name}");
    spec.acceptance_criteria = usual_criteria().split_off(1);
    ChildClaimDeclaration {
        name: name.into(),
        workflow: child_workflow().identity(),
        spec_template: serde_json::to_string(&spec).unwrap(),
    }
}

impl Run {
    fn submit(kind: WorkflowKind) -> Self {
        Self::submit_with_gate(kind, true)
    }

    fn submit_with_gate(kind: WorkflowKind, ship_required: bool) -> Self {
        let fixture = RepoFixture::init(false);
        let tip = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
        let (mut claim, mut gates) = ClaimFactsBuilder::new(ROOT).build_with_gate_records();
        claim.spec.acceptance_criteria = usual_criteria();
        let children = match kind {
            WorkflowKind::MultiProducerIntegrate | WorkflowKind::ClassifyChildren => {
                CHILDREN.map(|name| child(&claim.spec, name)).to_vec()
            }
            _ => Vec::new(),
        };
        for child in &children {
            claim.spec.acceptance_criteria.push(AcceptanceCriterion {
                id: child_criterion(&child.name),
                statement: format!("整合 {} 的成果", child.name),
                ..usual_criteria()[0].clone()
            });
        }
        if !children.is_empty() {
            claim.authorization.child_claim_allowance = Some(ChildClaimAllowanceRecord {
                allowed_children: children.iter().map(|child| child.name.clone()).collect(),
                budget_units_per_child: Units(40),
                total_budget_units: Units(80),
                max_children: 2,
            });
        }
        let workflow = &reviewed_workflow(kind, children)
            .unwrap_or_else(|| crate::cli::built_in_workflow(&kind).unwrap_or_else(|_| panic!()));
        workflow.validate().unwrap();
        claim
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::CreateCandidateRef);
        claim.authorization.allowed_agent_models.push(AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        });
        let config = m4_fixture_config(&fixture, &claim);
        std::fs::create_dir_all(&config.paths.skills_root).unwrap();
        std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
        std::fs::create_dir_all(&config.paths.state_dir).unwrap();
        let db = open_path(Path::new(&config.paths.state_db)).unwrap();
        let record = SubmitRecord {
            claim: ROOT.into(),
            issue: Some("1".into()),
            repo: claim.claim.repo.to_string(),
            target_branch: claim.claim.target_branch.to_string(),
            spec: claim.spec.clone(),
            authorization: claim.authorization.clone(),
            budget: Budget::new(
                BudgetId::from("budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(ROOT.into()),
                Units(200),
            )
            .unwrap(),
            workflow: workflow.kind,
        };
        write::insert_workflow(&db, &child_workflow()).unwrap();
        write::submit_claim(&db, &record, workflow).unwrap();
        for snapshot in claim.snapshots.values_mut() {
            if let SnapshotBody::GitTargetTip(target) = &snapshot.body {
                let mut target = target.clone();
                target.commit = tip.clone();
                *snapshot = Snapshot::new(
                    snapshot.kind,
                    snapshot.observed_seq,
                    SnapshotBody::GitTargetTip(target),
                )
                .unwrap();
            }
            write::insert_snapshot_without_sequence_advance(&db, snapshot).unwrap();
        }
        gates.retain(|record| record.gate.id == GateId::from("integration"));
        for record in &mut gates {
            // 正式環境的 integration gate 是合併前必過的，驗證合併後的結果。
            if ship_required {
                record.gate.ship_required = true;
                record.gate.evidence_surfaces =
                    [Surface::IntegrationTree, Surface::Base, Surface::Spec].into();
                record.gate.implementation_paths = ["scripts/".to_owned()].into();
            } else {
                record.gate.evidence_surfaces = [Surface::WorkDiff, Surface::Spec].into();
            }
            record.content_digest = Digest::of(&record.gate);
            record.source_commit = tip.clone();
            write::insert_gate(&db, record).unwrap();
        }
        Self {
            fixture,
            db,
            config,
            tips: TargetTipWatch::default(),
            failing_reviews: BTreeSet::new(),
            always_reject: false,
            allowance_revoked_at: None,
            drops_gate_stage: false,
            failing_gate: false,
            target_moves: false,
        }
    }

    fn load(&self, claim: &ClaimId) -> ClaimFacts {
        facts::load_claim_facts(&self.db, claim).unwrap()
    }

    fn open_claims(&self) -> Vec<ClaimId> {
        self.db
            .prepare("SELECT claim_id FROM claims WHERE closure_kind IS NULL ORDER BY created_seq")
            .unwrap()
            .query_map([], |row| Ok(ClaimId::from(row.get::<_, String>(0)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn rows(&self) -> i64 {
        self.db
            .query_row(
                "SELECT (SELECT count(*) FROM jobs)+(SELECT count(*) FROM job_results)+(SELECT count(*) FROM candidates)
                      +(SELECT count(*) FROM evidence)+(SELECT count(*) FROM decisions)+(SELECT count(*) FROM claims)
                      +(SELECT count(*) FROM git_operations)+(SELECT count(*) FROM git_operations WHERE result_kind IS NOT NULL)
                      +(SELECT count(*) FROM answer_requests)+(SELECT count(*) FROM plans)",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    /// 跑到結案，或連續幾輪都沒有進展。回傳目前狀態。
    fn finish(mut self) -> Result<Self, String> {
        let mut idle = 0;
        for round in 0..ROUNDS {
            if self.allowance_revoked_at == Some(round) {
                let mut authorization = self.load(&ROOT.into()).authorization;
                authorization.version += 1;
                authorization.child_claim_allowance = None;
                write::insert_authorization(&self.db, &ROOT.into(), &authorization).unwrap();
            }
            let before = self.rows();
            super::m5_hold_checkpoint(&self.db, super::unix_now()).unwrap();
            run_tick(
                &self.db,
                &self.config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut self.fixture.cli,
                &mut self.tips,
            )
            .unwrap();
            for claim in self.open_claims() {
                let ready: Vec<Job> = self
                    .load(&claim)
                    .jobs
                    .into_iter()
                    .filter(|job| job.current && matches!(job.state, JobState::Ready))
                    .collect();
                for job in ready {
                    self.work(&job);
                }
                self.answer(&claim);
            }
            let root = self.load(&ROOT.into());
            if let Some(Closure::Done(_)) = root.claim.closure {
                return Ok(self);
            }
            idle = if self.rows() == before { idle + 1 } else { 0 };
            if idle == 4 {
                break;
            }
        }
        let state: Vec<_> = self
            .open_claims()
            .iter()
            .map(|claim| {
                let view = facts::load_derived_view(&self.db, claim).unwrap();
                let jobs: Vec<_> = self
                    .load(claim)
                    .jobs
                    .iter()
                    .map(|job| format!("{}@{}", job.stage, job.r#ref.attempt))
                    .collect();
                format!(
                    "{claim}: {:?} jobs {jobs:?}",
                    view.map(|view| view.rendered.actions)
                )
            })
            .collect();
        Err(state.join("\n"))
    }

    fn answer(&self, claim: &ClaimId) {
        let questions = facts::load_derived_view(&self.db, claim)
            .unwrap()
            .map(|view| view.questions)
            .unwrap_or_default();
        for question in questions {
            let answer = match &question {
                Question::FinalApproval(_) | Question::ApproveChildClaim(_) => {
                    AnswerRecord::Approve
                }
                Question::SelectCandidate { considered } => AnswerRecord::Select {
                    candidate: {
                        let pick = self.pick(&self.load(claim));
                        self.check_choices(claim, considered, &pick);
                        pick
                    },
                },
                _ => continue,
            };
            write::request_answer(
                &self.db,
                &AnswerRequest {
                    claim: claim.clone(),
                    question,
                    answer,
                    origin: DecisionOrigin::MainAgentCli,
                },
            )
            .unwrap();
        }
    }

    fn work(&mut self, job: &Job) {
        let facts = self.load(&job.claim);
        let (payload, candidate) = match job.persona {
            Persona::Planner => {
                let mut plan = crate::launch::planner_skeleton_for_test(&facts);
                if self.drops_gate_stage && job.claim.as_ref() == ROOT {
                    let child =
                        plan.acceptance_mapping[&child_criterion(&CHILDREN[0].into())].clone();
                    plan.acceptance_mapping.insert("AC-1".into(), child);
                    plan.stages
                        .retain(|stage| stage.id.as_ref() != "gate-integration");
                }
                (serde_json::to_value(plan).unwrap(), None)
            }
            Persona::Builder => (
                serde_json::json!({"summary": format!("{}@{}", job.stage, job.r#ref.attempt)}),
                Some(self.build(&facts, job)),
            ),
            Persona::Reviewer => (self.review(&facts, job), None),
        };
        let gate = job.agent_model == AgentModel::local_gate();
        let exit = i32::from(gate && std::mem::take(&mut self.failing_gate));
        self.harvest(job, payload, candidate, exit);
    }

    fn review(&mut self, facts: &ClaimFacts, job: &Job) -> serde_json::Value {
        let seeds = &job.input.seed_inputs;
        if crate::harvest::selector_selection(facts, job).is_some() {
            return serde_json::json!({"recommended": self.pick(facts)});
        }
        if let Some([Some(left), Some(right)]) = crate::harvest::comparison_seed_pair(facts, job) {
            assert_eq!(seeds["left"], BuildId::of_candidate(&left.identity).0);
            assert_ne!(left.id, right.id);
            return serde_json::json!({"preferred": self.pick(facts)});
        }
        if job.agent_model == AgentModel::local_gate() {
            return serde_json::json!({});
        }
        if std::mem::take(&mut self.target_moves) {
            self.git(&["checkout", "-f", "main"]);
            self.fixture.commit_file("other.md", b"other", "別人的變更");
            self.git(&["checkout", "--detach", "-f"]);
        }
        if self.failing_reviews.remove(&job.claim)
            || (self.always_reject && job.claim.as_ref() == ROOT)
        {
            return serde_json::json!({"findings": [{
                "id": "修正內容", "disposition": "repair"
            }]});
        }
        serde_json::json!({"findings": []})
    }

    /// 主 agent 看得到每個方案的 ref、說明，以及推薦的是哪一個。
    fn check_choices(
        &self,
        claim: &ClaimId,
        considered: &BTreeSet<CandidateId>,
        pick: &CandidateId,
    ) {
        // 與 `thala next-step --claim` 同一條路徑。
        let query = MonitorQuery::NextStepWithPauses {
            claim: claim.clone(),
        };
        let output = crate::cli::monitor_projection(&self.config, query, false)
            .unwrap_or_else(|error| panic!("{error:?}"));
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        let choices = output["choices"].as_array().unwrap();
        assert_eq!(choices.len(), considered.len());
        for choice in choices {
            let id = CandidateId::from(choice["candidate"].as_str().unwrap());
            assert_eq!(choice["recommended"], id == *pick, "{choices:?}");
            assert!(choice["summary"].as_str().unwrap().starts_with("gen"));
            assert_eq!(
                self.git(&["rev-parse", choice["ref"].as_str().unwrap()]),
                self.commit_of(claim, &id)
            );
        }
    }

    /// 擇優挑最後一個 stage 的方案，比較挑同一個 stage 較早的方案，兩者都不是負責修復的 stage 最新的產出。
    fn pick(&self, facts: &ClaimFacts) -> CandidateId {
        let mut done: Vec<_> = facts.candidates.iter().collect();
        done.sort_by_key(|candidate| candidate.accepted.as_ref().unwrap().seq);
        let picked = match facts.workflow.kind {
            GenerateSelect => done.last(),
            _ => done.first(),
        };
        picked.unwrap().id.clone()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self
            .fixture
            .cli
            .run_with_timeout(args.iter().copied(), Duration::from_secs(10))
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit_of(&self, claim: &ClaimId, candidate: &CandidateId) -> String {
        let facts = self.load(claim);
        let reference = facts
            .candidate_refs
            .iter()
            .find(|reference| &reference.candidate == candidate)
            .unwrap_or_else(|| panic!("{candidate} 沒有 ref"));
        self.git(&["rev-parse", &reference.ref_name])
    }

    /// 修復以輸入的 candidate 為底，整合則合併每個子 claim 的產出。
    fn build(&self, facts: &ClaimFacts, job: &Job) -> (Candidate, BTreeSet<String>) {
        let base = self.git(&["rev-parse", "refs/heads/main"]);
        let start = job
            .input
            .candidate_input
            .as_ref()
            .map_or(base.clone(), |id| self.commit_of(&job.claim, id));
        let prompt = crate::launch::builder_prompt_for_test(facts, job, |candidate| {
            Some(CommitId::from(self.commit_of(&job.claim, &candidate.id)))
        });
        if let Some(id) = &job.input.candidate_input {
            // 修復時要看到退回這個 candidate 的意見，不論它出自哪個 stage。
            let failed = facts
                .evidence
                .iter()
                .rfind(|item| matches!(item.verdict, EvidenceVerdict::Fail { .. }))
                .unwrap();
            assert!(prompt.contains("# SemanticRepair"), "{id}：{prompt}");
            assert!(prompt.contains(failed.id.as_ref()), "{id}：{prompt}");
            assert!(!prompt.contains("# 多個方案"));
        } else if let Some(total) = alternatives(facts.workflow.kind) {
            let index = facts.candidates.len() + 1;
            assert!(prompt.contains(&format!("{total} 個方案")), "{prompt}");
            assert!(prompt.contains(&format!("第 {index} 個方案")), "{prompt}");
            for earlier in &facts.candidates {
                assert!(prompt.contains(&self.commit_of(&job.claim, &earlier.id)));
            }
        }
        self.git(&["checkout", "--detach", "-f", &start]);
        for (name, candidate) in &job.input.child_inputs {
            let child = thala_domain::child_claim::child_claim_id(&job.claim, name).unwrap();
            let commit = self.commit_of(&child, candidate);
            self.git(&["merge", "--no-ff", "--no-edit", &commit]);
        }
        let file = format!("{}-{}-{}.md", job.claim, job.stage, job.r#ref.attempt);
        let head = self.fixture.commit_file(&file, file.as_bytes(), &file);
        self.fixture
            .branch(&format!("thala/{}", job.r#ref.job), &head);
        let identity = self
            .fixture
            .cli
            .candidate_identity_of(&job.claim, &head, &CommitId::from(base.clone()))
            .unwrap();
        let lineage = crate::harvest::builder_candidate_lineage(
            facts,
            job.input.ship_candidate_input.as_ref(),
            &job.r#ref,
        )
        .unwrap();
        let accepted = AcceptanceRecord::new(
            Some(job.r#ref.clone()),
            None,
            Seq(0),
            CandidateChecks {
                commit_exists: true,
                lineage_ok: true,
                within_allowed_scope: true,
                branch_rules_ok: true,
                terminal_collected: true,
            },
        )
        .unwrap();
        let touched = self
            .git(&["diff", "--name-only", &base, head.as_ref()])
            .lines()
            .map(str::to_owned)
            .collect();
        let candidate = Candidate::new(
            job.claim.clone(),
            identity,
            facts.spec.version,
            lineage,
            Some(accepted),
        );
        (candidate, touched)
    }

    fn harvest(
        &self,
        job: &Job,
        payload: serde_json::Value,
        candidate: Option<(Candidate, BTreeSet<String>)>,
        exit: i32,
    ) {
        let (candidate, touched) = candidate.unzip();
        assert!(write::begin_launch(&self.db, &job.r#ref, JobIsolation::UidSeparated).unwrap());
        let envelope = RuntimeEnvelope {
            runtime_instance_id: "runtime".into(),
            pid: 801,
            process_start_time: 802,
            process_group_id: 803,
            nonce: format!("nonce-{}-{}", job.r#ref.job, job.r#ref.attempt),
        };
        write::launch_job(&self.db, &job.r#ref, &envelope, 12).unwrap();
        let result = JobResult {
            binding: JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: envelope.runtime_instance_id.clone(),
                resolved_agent_model: job.agent_model.clone(),
                actual_build: job.input.expected_build,
            },
            outcome: JobOutcome::Completed { payload },
            used_skills: Vec::new(),
            result_seq: Seq(0),
            terminal_exit: Some(exit),
        };
        let facts = self.load(&job.claim);
        let launch = super::m5_wp16_workflow_tests::launch_record(&facts, job, &envelope);
        let evidence = crate::harvest::build_evidence(&facts, job, &launch, &result);
        let reserve = facts
            .ledger
            .iter()
            .find(|entry| entry.reservation == job.reservation && entry.kind == LedgerKind::Reserve)
            .expect("job reservation");
        let spent = Units(1).min(reserve.amount);
        let name = format!("{}-{}", job.r#ref.job, job.r#ref.attempt);
        let entry = |suffix: &str, kind, amount, settled: bool| LedgerEntry {
            id: LedgerEntryId::from(format!("{name}-{suffix}")),
            budget: reserve.budget.clone(),
            reservation: job.reservation.clone(),
            kind,
            amount,
            job: settled.then(|| job.r#ref.clone()),
            settlement_key: settled.then(|| {
                SettlementKey::new(format!("{}:{}:terminal", job.r#ref.job, job.r#ref.attempt))
            }),
            seq: Seq(0),
        };
        let record = write::HarvestRecord {
            quality: None,
            job: job.r#ref.clone(),
            result,
            isolation: JobIsolation::UidSeparated,
            candidate,
            evidence,
            settle: Some(entry("settle", LedgerKind::Settle, spent, true)),
            release: Some(entry(
                "release",
                LedgerKind::Release,
                Units(reserve.amount.0 - spent.0),
                false,
            )),
            quota: None,
        };
        let outcome = write::harvest_job_result_with_capability_before_commit_and_touched_paths(
            &self.db,
            &record,
            None,
            touched,
            13,
            || {},
        )
        .unwrap_or_else(|error| panic!("{} {name}: {error}", job.stage));
        assert!(
            matches!(outcome, write::HarvestOutcome::Collected(_)),
            "{outcome:?}"
        );
    }
}

fn alternatives(kind: WorkflowKind) -> Option<usize> {
    match kind {
        WorkflowKind::GenerateSelect => Some(3),
        WorkflowKind::CompareTournament => Some(2),
        _ => None,
    }
}

/// 每個 stage 派出的次數，略過每種都有一次的規劃。
fn stages(run: &Run) -> Vec<(String, usize)> {
    let mut stages = BTreeMap::new();
    for job in run.load(&ROOT.into()).jobs {
        *stages.entry(job.stage.to_string()).or_default() += 1;
    }
    assert_eq!(stages.remove("planning"), Some(1));
    stages.into_iter().collect()
}

/// 合併到目標分支的檔案，不含 repo 原有的。
fn merged(run: &Run) -> BTreeSet<String> {
    run.git(&["log", "--format=", "--name-only", "main", "--", "*.md"])
        .lines()
        .filter(|line| line.contains('-'))
        .map(str::to_owned)
        .collect()
}

fn finish(run: Run) -> Run {
    run.finish()
        .unwrap_or_else(|state| panic!("沒有完成：\n{state}"))
}

fn counts(expected: &[(&str, usize)]) -> Vec<(String, usize)> {
    expected
        .iter()
        .map(|(stage, count)| ((*stage).to_owned(), *count))
        .collect()
}

const INTEGRATED: [&str; 3] = [
    "root+cli-build-1.md",
    "root+store-build-1.md",
    "root-integrate-1.md",
];

#[test]
fn every_kind_merges_when_everything_passes() {
    for (kind, expected, files) in [
        (
            SatisfyUntilDone,
            [("build", 1), ("gate-integration", 1), ("review", 1)].as_slice(),
            ["root-build-1.md"].as_slice(),
        ),
        (
            CrossValidation,
            &[
                ("build", 1),
                ("gate-integration", 1),
                ("review", 1),
                ("review-2", 1),
            ],
            &["root-build-1.md"],
        ),
        // 只有選定的方案合併。
        (
            GenerateSelect,
            &[
                ("gate-integration", 1),
                ("gen", 1),
                ("gen-2", 1),
                ("gen-3", 1),
                ("review", 1),
                ("select", 1),
            ],
            &["root-gen-3-1.md"],
        ),
        (
            CompareTournament,
            &[
                ("compare", 1),
                ("gate-integration", 1),
                ("gen", 2),
                ("review", 1),
            ],
            &["root-gen-1.md"],
        ),
        (
            MultiProducerIntegrate,
            &[("gate-integration", 1), ("integrate", 1), ("review", 1)],
            &INTEGRATED,
        ),
        (
            ClassifyChildren,
            &[("gate-integration", 1), ("integrate", 1), ("review", 1)],
            &INTEGRATED,
        ),
    ] {
        let run = finish(Run::submit(kind));
        assert_eq!(stages(&run), counts(expected), "{kind:?}");
        assert_eq!(
            merged(&run),
            files.iter().map(|file| (*file).to_owned()).collect(),
            "{kind:?}"
        );
    }
}

/// 每種流程各自的修復次數：第一次退回後，只重做負責修復的 stage 與它的審查。
fn repaired(fail: impl Fn(&mut Run), gates: usize) {
    for (kind, expected) in [
        (SatisfyUntilDone, [("build", 2), ("review", 2)].as_slice()),
        (
            GenerateSelect,
            &[
                ("gen", 2),
                ("gen-2", 1),
                ("gen-3", 1),
                ("review", 2),
                ("select", 1),
            ],
        ),
        (
            CompareTournament,
            &[("compare", 1), ("gen", 3), ("review", 2)],
        ),
        (MultiProducerIntegrate, &[("integrate", 2), ("review", 2)]),
        (ClassifyChildren, &[("integrate", 2), ("review", 2)]),
    ] {
        let mut run = Run::submit(kind);
        fail(&mut run);
        let run = finish(run);
        let mut expected = counts(expected);
        expected.push(("gate-integration".into(), gates));
        expected.sort();
        assert_eq!(stages(&run), expected, "{kind:?}");
    }
}

#[test]
fn a_rejected_review_is_repaired_from_the_same_candidate() {
    repaired(|run| assert!(run.failing_reviews.insert(ROOT.into())), 1);
}

#[test]
fn a_failed_gate_is_repaired_from_the_same_candidate() {
    repaired(|run| run.failing_gate = true, 2);
}

#[test]
fn a_child_repairs_its_own_work_before_integration() {
    for kind in [MultiProducerIntegrate, ClassifyChildren] {
        let mut run = Run::submit(kind);
        run.failing_reviews.insert("root+cli".into());
        let run = finish(run);
        assert_eq!(
            stages(&run),
            counts(&[("gate-integration", 1), ("integrate", 1), ("review", 1)])
        );
        assert!(merged(&run).contains("root+cli-build-2.md"), "{kind:?}");
    }
}

#[test]
fn every_kind_survives_a_moved_target() {
    for kind in [
        CrossValidation,
        GenerateSelect,
        CompareTournament,
        MultiProducerIntegrate,
        ClassifyChildren,
    ] {
        let mut run = Run::submit(kind);
        run.target_moves = true;
        let run = finish(run);
        assert!(!run.target_moves);
        assert!(run
            .git(&["ls-tree", "--name-only", "main"])
            .contains("other.md"));
    }
}

/// 一直修不好時要停下來問主 agent，不再派工。
#[test]
fn endless_rejection_stops_and_asks() {
    for kind in [
        SatisfyUntilDone,
        GenerateSelect,
        CompareTournament,
        MultiProducerIntegrate,
    ] {
        let mut run = Run::submit(kind);
        run.always_reject = true;
        let state = run.finish().err().expect("不可能完成");
        assert!(state.contains("審查"), "{kind:?}：{state}");
        assert!(!state.contains("啟動 job"), "{kind:?}：{state}");
    }
}

/// 不要求合併前通過的 gate 直接驗證 candidate，父 claim 一樣只整合一次。
#[test]
fn children_work_with_a_gate_on_the_candidate() {
    for fails in [false, true] {
        let mut run = Run::submit_with_gate(MultiProducerIntegrate, false);
        run.failing_gate = fails;
        let times = 1 + usize::from(fails);
        assert_eq!(
            stages(&finish(run)),
            counts(&[
                ("gate-integration", times),
                ("integrate", times),
                ("review", times)
            ])
        );
    }
}

/// 修訂授權漏掉子 claim 的許可時，不能拿沒有成果的父 claim 一直派審查。
#[test]
fn revoking_the_child_allowance_never_reviews_nothing() {
    for round in 0..6 {
        let mut run = Run::submit(ClassifyChildren);
        run.allowance_revoked_at = Some(round);
        match run.finish() {
            Ok(run) => assert_eq!(merged(&run).len(), INTEGRATED.len(), "{round}"),
            Err(state) => {
                let root = state.lines().next().unwrap();
                assert!(!root.contains("review@"), "{round}：{state}");
                assert!(!root.contains("啟動 job"), "{round}：{state}");
                println!("{round}: {root}");
            }
        }
    }
}

/// Core 建立的子 claim 是 `<父 claim>+<子名稱>`，worktree 路徑只有 claim 這一段可以這樣寫。
#[test]
fn child_claims_may_have_worktrees() {
    let refusal = |path: &str| {
        crate::launch::unsafe_worktree_path_detail("wt-root", &format!("wt-root/{path}"))
    };
    assert_eq!(refusal("claim-1+cli/job-1/1"), None);
    for path in ["claim-1+/job-1/1", "a+b+c/job-1/1", "claim-1/job+1/1"] {
        assert!(refusal(path).is_some(), "{path}");
    }
}

/// planner 漏掉驗收子 claim 成果的 gate 時，整合後停下來問，不能略過驗收或重複整合。
#[test]
fn integrated_children_without_a_gate_are_never_accepted() {
    for ship_required in [true, false] {
        let mut run = Run::submit_with_gate(ClassifyChildren, ship_required);
        run.drops_gate_stage = true;
        let state = run.finish().err().expect("沒有 gate 不能合併");
        let root = state.lines().next().unwrap();
        assert!(root.contains("spec 定義尚未解決"), "{root}");
        assert!(!root.contains("integrate@2"), "{root}");
        assert!(!root.contains("review@"), "{root}");
    }
}

/// 子 claim 的 worktree 要能對回原本的 claim，否則會被當成沒有主人而清掉。
#[test]
fn child_worktrees_belong_to_their_claim() {
    let root = Path::new("/managed");
    let owner = |path: &str| crate::worktree::claim_for_managed_path(root, &root.join(path));
    assert_eq!(owner("root+cli/job-1/1"), Some("root+cli".into()));
    assert_eq!(owner("root/job-1/1"), Some("root".into()));
    for path in ["root+/job-1/1", "a+b+c/job-1/1", "+cli/job-1/1"] {
        assert_eq!(owner(path), None, "{path}");
    }
}

/// 調查完成後，結論可以登記為下一張開發 claim 的依據。還沒完成的調查不行。
#[test]
fn a_finished_survey_can_back_the_next_claim() {
    let next = |run: &Run| {
        let survey = run.load(&ROOT.into());
        let mut spec = survey.spec.clone();
        spec.id = "spec-next".into();
        spec.acceptance_criteria = usual_criteria();
        let mut authorization = survey.authorization.clone();
        authorization.child_claim_allowance = None;
        let record = SubmitRecord {
            claim: "next".into(),
            issue: None,
            repo: survey.claim.repo.to_string(),
            target_branch: survey.claim.target_branch.to_string(),
            spec,
            authorization,
            budget: Budget::new(
                BudgetId::from("budget-next"),
                BudgetScope::Claim,
                BudgetOwner::Claim("next".into()),
                Units(20),
            )
            .unwrap(),
            workflow: SatisfyUntilDone,
        };
        write::submit_claim_m5(
            &run.db,
            &record,
            &crate::cli::built_in_workflow(&SatisfyUntilDone).unwrap_or_else(|_| panic!()),
            &SubmitPlacementRecord {
                lane: None,
                spec_inputs: vec![ROOT.into()],
            },
            &[],
            1_000,
        )
    };
    let run = Run::submit(MultiProducerIntegrate);
    assert!(next(&run).is_err());
    let run = finish(run);
    assert_eq!(next(&run).unwrap(), "next".into());
}
