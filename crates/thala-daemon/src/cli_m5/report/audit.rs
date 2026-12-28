//! §7.2 (d)(s)、§7.5：報表的 witness 欄與已沖銷區；只讀既有 store 查詢，不寫任何列。

use std::io::BufRead;

use rusqlite::Connection;
use thala_domain::intervention::{
    detection_key_for, not_counted_intervention_kinds, worktree_digest_verdict, InterventionKind,
    InterventionSourceKind, OperatorActionRecord, OperatorAuditVerdict, WitnessVerdict,
};
use thala_domain::measurement::CohortReportView;
use thala_store::facts::{
    load_active_measurement_freeze, load_intervention_retractions, load_interventions,
    load_mutation_audit_retractions, load_worktree_digests, mutation_audit_findings, witness_check,
};

use crate::cli::CliError;
use crate::cli_m5::ops::{read_ops_actions, OpsLoadError};

/// 比對 host 提供的 ops actions 與既有簽收，排除只對應到精確 ops detection key 的已沖銷 witness。
/// 呼叫端仍須先處理缺少或無效的 ops 輸入；空 findings 本身不代表 ops 鏈一致。
#[cfg(test)]
pub(crate) fn receipt_findings(
    actions: &[OperatorActionRecord],
    connection: &Connection,
) -> Result<Vec<WitnessVerdict>, CliError> {
    receipt_findings_scoped(actions, connection).map(|(findings, _)| findings)
}

/// 同 `receipt_findings`，只稽核生效凍結稽核窗內的簽收（R60），並回傳窗外簽收筆數供報表揭露。
pub(crate) fn receipt_findings_scoped(
    actions: &[OperatorActionRecord],
    connection: &Connection,
) -> Result<(Vec<WitnessVerdict>, usize), CliError> {
    let audit = crate::cli_m5::ops::audit_ops_receipts_scoped(actions, connection)
        .map_err(|_| CliError::Store)?;
    let outside_window = audit.outside_window;
    let mut findings = audit.mismatches;
    let interventions = load_interventions(connection).map_err(|_| CliError::Store)?;
    let retracted: std::collections::BTreeSet<_> = load_intervention_retractions(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .map(|record| record.intervention)
        .collect();

    if !findings.is_empty() && !retracted.is_empty() {
        let keys = interventions
            .iter()
            .filter(|record| {
                record.source == InterventionSourceKind::DetectedByWitness
                    && retracted.contains(&record.id)
            })
            .filter_map(|record| record.detection_key.as_deref())
            .collect::<std::collections::BTreeSet<_>>();
        findings.retain(|finding| {
            !detection_key_for(finding, 0, None).is_some_and(|key| keys.contains(key.as_str()))
        });
    }
    findings.sort_by_cached_key(|finding| format!("{finding:?}"));
    findings.dedup();
    Ok((findings, outside_window))
}

/// 簽收一致性稽核範圍的報表揭露行（窗外簽收不判 mismatch，但不得靜默丟棄）。
pub(super) fn render_receipt_scope_text(outside_window: usize) -> String {
    format!("稽核窗外的簽收筆數：{outside_window}（早於生效凍結安裝時刻，不判 mismatch）")
}

/// WP6's read-only operator audit result. The two not-counted lists have separate evidence sources:
/// automatic classifications come from WP5's audit, while manual classifications come from active
/// freeze interventions.
pub(crate) struct OperatorAuditReport {
    pub(crate) verdict: OperatorAuditVerdict,
    pub(crate) not_counted_auto_ops: Vec<String>,
    pub(crate) not_counted_ops: Vec<(String, InterventionKind)>,
    pub(crate) idle_ops: Vec<crate::cli_m5::ops::IdleOp>,
}

/// Reuse WP5's store-backed classification, decision mapping, frozen audit window, and idle rules.
/// Invalid/missing host input is fail-closed; a broken chain retains the offending op_id.
pub(crate) fn audit_operator_actions(
    input: &Result<Vec<OperatorActionRecord>, OpsLoadError>,
    connection: &Connection,
) -> Result<OperatorAuditReport, CliError> {
    let actions = match input {
        Ok(actions) => actions,
        Err(OpsLoadError::ChainBroken { at_op_id }) => {
            return Ok(OperatorAuditReport {
                verdict: OperatorAuditVerdict::ChainBroken {
                    at_op_id: at_op_id.clone(),
                },
                not_counted_auto_ops: Vec::new(),
                not_counted_ops: Vec::new(),
                idle_ops: Vec::new(),
            });
        }
        Err(OpsLoadError::Missing | OpsLoadError::Unreadable | OpsLoadError::Malformed) => {
            return Ok(OperatorAuditReport {
                verdict: OperatorAuditVerdict::Missing,
                not_counted_auto_ops: Vec::new(),
                not_counted_ops: Vec::new(),
                idle_ops: Vec::new(),
            });
        }
    };

    let active_freeze = load_active_measurement_freeze(connection).map_err(|_| CliError::Store)?;
    let interventions = load_interventions(connection).map_err(|_| CliError::Store)?;
    let classified_op_ids = interventions
        .iter()
        .filter(|record| record.source == InterventionSourceKind::ClassifiedFromOperatorAction)
        .filter_map(|record| record.op_id.clone())
        .collect();
    let empty_map = Vec::new();
    let command_map = active_freeze
        .as_ref()
        .map(|(freeze, _)| &freeze.command_map)
        .unwrap_or(&empty_map);
    let audit = crate::cli_m5::ops::audit_actions_with_store(
        actions,
        connection,
        &classified_op_ids,
        command_map,
    )
    .map_err(|_| CliError::Store)?;

    let freeze_digest = active_freeze.map(|(freeze, _)| freeze.freeze_digest);
    let mut not_counted_ops: Vec<_> = interventions
        .into_iter()
        .filter(|record| freeze_digest.is_some_and(|digest| record.freeze == Some(digest)))
        .filter(|record| {
            record.source == InterventionSourceKind::ClassifiedFromOperatorAction
                && not_counted_intervention_kinds().contains(&record.kind)
        })
        .filter_map(|record| record.op_id.map(|op_id| (op_id, record.kind)))
        .collect();
    not_counted_ops.sort_unstable();
    let not_counted_auto_ops = audit.not_counted_ops.into_iter().collect();
    let mut idle_ops = audit.idle_ops;
    idle_ops.sort_by(|left, right| left.op_id.cmp(&right.op_id));

    Ok(OperatorAuditReport {
        verdict: audit.verdict,
        not_counted_auto_ops,
        not_counted_ops,
        idle_ops,
    })
}

/// Stable plain-text appendix for WP5's automatic not-counted and idle classifications.
/// Manual classifications remain in the report's existing not-counted rendering.
pub(super) fn render_ops_text(
    auto_ops: &[String],
    idle_ops: &[crate::cli_m5::ops::IdleOp],
) -> String {
    let mut auto_ops = auto_ops.iter().collect::<Vec<_>>();
    auto_ops.sort_unstable();
    let mut idle_ops = idle_ops.iter().collect::<Vec<_>>();
    idle_ops.sort_by(|left, right| left.op_id.cmp(&right.op_id));
    let mut output = String::from("自動不計入 op：");
    for op_id in auto_ops {
        output.push_str("\n  ");
        output.push_str(op_id);
    }
    output.push_str("\nIdle op：");
    for op in idle_ops {
        output.push_str("\n  ");
        output.push_str(&op.op_id);
        output.push_str(" (");
        output.push_str(op.reason);
        output.push(')');
    }
    output
}

/// 解析 host 交付的 ops.jsonl；未啟用、空輸入或任何解析錯誤皆 fail-closed。
pub(super) fn parse_ops_input(
    enabled: bool,
    reader: impl BufRead,
) -> Result<Vec<OperatorActionRecord>, OpsLoadError> {
    if !enabled {
        return Err(OpsLoadError::Missing);
    }

    let actions = read_ops_actions(reader)?;
    if actions.is_empty() {
        return Err(OpsLoadError::Missing);
    }
    Ok(actions)
}

/// 填入 `report.witness`：state witness（含 rowid_gap、觸發器集合）∪ 扣除沖銷後的 mutation 殘差
/// ∪ worktree 摘要不符，依 Debug 字串排序去重；空＝全部 `Consistent`。回傳已沖銷區的文字列。
pub(super) fn populate(
    connection: &Connection,
    report: &mut CohortReportView,
) -> Result<Vec<String>, CliError> {
    let mut verdicts = witness_check(connection).map_err(|_| CliError::Store)?;
    verdicts.extend(mutation_audit_findings(connection).map_err(|_| CliError::Store)?);
    let digests = load_worktree_digests(connection, None).map_err(|_| CliError::Store)?;
    verdicts.extend(worktree_digest_verdict(&digests));
    verdicts.retain(|verdict| *verdict != WitnessVerdict::Consistent);
    verdicts.sort_by_cached_key(|verdict| format!("{verdict:?}"));
    verdicts.dedup();
    report.witness = verdicts;
    retracted_lines(connection)
}

/// 已沖銷區：原介入列與沖銷旁表都保留，報表只是另列出來（F-WIT7、F-MUT6）。
fn retracted_lines(connection: &Connection) -> Result<Vec<String>, CliError> {
    let mut lines = Vec::new();
    for record in load_intervention_retractions(connection).map_err(|_| CliError::Store)? {
        lines.push(format!(
            "已沖銷：介入 {}（簽註 {}）：{}",
            record.intervention,
            record.signoff,
            record.reason.as_str()
        ));
    }
    for record in load_mutation_audit_retractions(connection).map_err(|_| CliError::Store)? {
        lines.push(format!(
            "已沖銷：變更稽核 {}#{}（至 audit {}，簽註 {}，介入 {}）",
            record.table,
            record.row_id,
            record.through_audit_id,
            record.signoff,
            record.intervention
        ));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::{self, BufRead, Cursor};

    use super::*;
    use crate::cli_m5::ops::OpsLoadError;
    use sha2::{Digest as _, Sha256};
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::digest::Digest;
    use thala_domain::ids::{BudgetId, BuildId, ClaimId, NonEmptyString};
    use thala_domain::intervention::{
        counted_intervention_kinds, CommandClassRecord, InterventionActionKind, InterventionRecord,
        OperatorAuditVerdict,
    };
    use thala_domain::measurement::{
        freeze_digest, CohortItemKey, MeasurementFreezeRecord, RegisteredIssueRecord,
        RouteVersionKind, StatDefinitionKind, SuspensionClockKind, WallClockPolicyKind,
        TAXONOMY_REVISION,
    };
    use thala_domain::projection::{SubmitPlacementRecord, SubmitRecord};
    use thala_domain::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord};
    use thala_store::connection::{open_path, StoreConnectionReceipt};
    use thala_store::write;
    use thala_testkit::builders::ClaimFactsBuilder;

    const FIRST_HASH: &str = "e29f683f4b9e667bb2e503611408c72bae37de42621e53886614bebab4b254bb";
    const SECOND_HASH: &str = "3414220e5c2c23b9a94bcebaf6fd0135937d079163a3e919fa507d0865f5c91d";

    struct AuditFixture {
        _root: tempfile::TempDir,
        store: StoreConnectionReceipt,
        freeze: thala_domain::measurement::MeasurementFreezeRecord,
    }

    impl AuditFixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let store = open_path(&root.path().join("state.sqlite")).unwrap();
            let mut freeze = MeasurementFreezeRecord {
                measurement_input: None,
                freeze_digest: Digest([0; 32]),
                schema_version: 1,
                source_repo: "owner/repo".into(),
                rc_build_id: BuildId(Digest([9; 32])),
                target_repo: "owner/repo".into(),
                trial_branch: "m5-trial".into(),
                inject_branch: "m5-inject".into(),
                evidence_branch: "m5-evidence".into(),
                base_commit: "a".repeat(40),
                issue_registry_digest: Digest([1; 32]),
                taxonomy_revision: TAXONOMY_REVISION.into(),
                counted_kinds: counted_intervention_kinds(),
                min_cohort_items: 1,
                wall_limit_secs: 172_800,
                wall_clock_policy: WallClockPolicyKind::ExcludeFinalApprovalWait,
                suspension_clock: SuspensionClockKind::ExcludeSuspended,
                approval_wait_cap_secs: 43_200,
                deduction_total_cap_secs: 86_400,
                mean_intervention_max_milli: 1_000,
                zero_intervention_min_milli: 750,
                cost_ratio_max_milli: 1_500,
                statistic: StatDefinitionKind::NearestRank,
                regression_window_secs: 0,
                parallel_window_secs: 1_800,
                parallel_min_active_claims: 3,
                parallel_gap_tolerance_secs: 300,
                price_table_digest: Digest([2; 32]),
                control_group_schema_revision: "m5-control-1".into(),
                size_rule_revision: "m5-size-1".into(),
                route_version: RouteVersionKind::Full,
                tier_set_revision: "tier-1".into(),
                tier_set_digest: Digest([3; 32]),
                command_map: vec![
                    CommandClassRecord {
                        command: "exec submit".into(),
                        flag_names: Vec::new(),
                        kinds: BTreeSet::from([InterventionKind::Submission]),
                    },
                    CommandClassRecord {
                        command: "custom action".into(),
                        flag_names: Vec::new(),
                        kinds: BTreeSet::from([InterventionKind::ManualRetry]),
                    },
                ],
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
                lane_caps: BTreeMap::new(),
                skip_cap: 1,
                break_glass_readiness_threshold: 2,
                rc_subset_fixtures: vec!["F-RC1".into()],
                follow_up_issue_authors: BTreeSet::new(),
                follow_up_check_max_age_secs: 86_400,
                break_glass_event_gap_secs: 1_800,
                child_allowance_cap: None,
                judgment_outbound_revision: "m5-outbound-1".into(),
            };
            thala_testkit::m5_input::attach(&mut freeze, thala_testkit::m5_input::claim_builder());
            freeze.freeze_digest = freeze_digest(&freeze);
            write::install_measurement_freeze(&store, &freeze, 100).unwrap();
            Self {
                _root: root,
                store,
                freeze,
            }
        }

        fn submit_active_claim(&self) -> ClaimId {
            let facts = ClaimFactsBuilder::new("claim-a").build();
            let mut authorization = facts.authorization;
            authorization.measurement_freeze = Some(self.freeze.freeze_digest);
            let workflow = facts.workflow;
            let claim = ClaimId::from("claim-a");
            let record = SubmitRecord {
                claim: claim.clone(),
                issue: Some("1".into()),
                repo: self.freeze.target_repo.clone(),
                target_branch: self.freeze.trial_branch.clone(),
                spec: facts.spec,
                authorization,
                budget: Budget::new(
                    BudgetId::from("budget-a"),
                    BudgetScope::Claim,
                    BudgetOwner::Claim(claim.clone()),
                    Units(100),
                )
                .unwrap(),
                workflow: workflow.kind,
            };
            let registry = [RegisteredIssueRecord {
                issue: CohortItemKey {
                    repo: self.freeze.target_repo.clone(),
                    issue: "1".into(),
                },
                title: "fixture".into(),
                created_date: "2026-10-26".into(),
                base_commit: self.freeze.base_commit.clone(),
                reproduction: NonEmptyString::new("reproduce").unwrap(),
            }];
            write::submit_claim_m5(
                &self.store,
                &record,
                &workflow,
                &SubmitPlacementRecord::default(),
                &registry,
                200,
            )
            .unwrap();
            claim
        }

        fn classified_intervention(&self, claim: &ClaimId, op_id: &str, kind: InterventionKind) {
            write::record_intervention(
                &self.store,
                &InterventionRecord {
                    id: String::new(),
                    claim: Some(claim.clone()),
                    freeze: Some(self.freeze.freeze_digest),
                    taxonomy_revision: TAXONOMY_REVISION.into(),
                    kind,
                    source: InterventionSourceKind::ClassifiedFromOperatorAction,
                    actions: BTreeSet::<InterventionActionKind>::new(),
                    detail: NonEmptyString::new("fixture classification").unwrap(),
                    decision: None,
                    op_id: Some(op_id.into()),
                    signoff: Some("owner-signoff".into()),
                    detection_key: None,
                    occurred_unix: 250,
                    recorded_unix: 250,
                    recorded_seq: thala_domain::ids::Seq(0),
                },
                None,
            )
            .unwrap();
        }
    }

    fn action(
        op_id: &str,
        at_unix_ms: u64,
        command: &str,
        mutating: bool,
        prev_hash: &str,
        hash: &str,
    ) -> OperatorActionRecord {
        OperatorActionRecord {
            op_id: op_id.into(),
            at_unix_ms,
            command: command.into(),
            flag_names: Vec::new(),
            mutating,
            claim: None,
            declared_purpose: None,
            preflight_digest: None,
            prev_hash: prev_hash.into(),
            hash: hash.into(),
        }
    }

    fn valid_actions() -> String {
        let first = serde_json::json!({
            "op_id": "1700000000000-1",
            "at_unix_ms": 1700000000000_u64,
            "command": "exec submit",
            "flag_names": [],
            "mutating": true,
            "claim": null,
            "declared_purpose": null,
            "prev_hash": "0".repeat(64),
            "hash": FIRST_HASH,
        });
        let second = serde_json::json!({
            "op_id": "1700000000000-2",
            "at_unix_ms": 1700000001000_u64,
            "command": "exec decide",
            "flag_names": [],
            "mutating": true,
            "claim": null,
            "declared_purpose": null,
            "prev_hash": FIRST_HASH,
            "hash": SECOND_HASH,
        });
        format!("{first}\n{second}\n")
    }

    fn rehashed_action(op_id: &str, command: &str, prev_hash: &str) -> OperatorActionRecord {
        let mut record = action(op_id, 1_700_000_000_000, command, true, prev_hash, "");
        let payload = serde_json::json!({
            "at_unix_ms": record.at_unix_ms,
            "claim": record.claim,
            "command": record.command,
            "declared_purpose": record.declared_purpose,
            "flag_names": record.flag_names,
            "mutating": record.mutating,
            "op_id": record.op_id,
            "prev_hash": record.prev_hash,
        });
        let mut hash = Sha256::new();
        hash.update(record.prev_hash.as_bytes());
        hash.update(b"\n");
        hash.update(serde_json::to_string(&payload).unwrap().as_bytes());
        record.hash = format!("{:x}", hash.finalize());
        record
    }

    fn parsed_ops_chain(actions: &[OperatorActionRecord]) -> Vec<OperatorActionRecord> {
        let input = actions
            .iter()
            .map(|record| serde_json::to_string(record).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        crate::cli_m5::ops::read_ops_actions(Cursor::new(input)).unwrap()
    }

    fn detected_receipt_intervention(fixture: &AuditFixture, detection_key: &str) -> String {
        write::record_intervention(
            &fixture.store,
            &InterventionRecord {
                id: String::new(),
                claim: None,
                freeze: Some(fixture.freeze.freeze_digest),
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind: InterventionKind::BreakGlass,
                source: InterventionSourceKind::DetectedByWitness,
                actions: BTreeSet::from([InterventionActionKind::DirectDb]),
                detail: NonEmptyString::new("receipt mismatch fixture").unwrap(),
                decision: None,
                op_id: None,
                signoff: None,
                detection_key: Some(detection_key.into()),
                occurred_unix: 300,
                recorded_unix: 300,
                recorded_seq: thala_domain::ids::Seq(0),
            },
            None,
        )
        .unwrap()
        .id
    }

    #[test]
    fn m5_aud9_receipt_findings_match_rewrite_and_missing_row() {
        let fixture = AuditFixture::new();
        let original = rehashed_action("op-a", "exec submit", &"0".repeat(64));
        let original_tail = rehashed_action("op-b", "exec decide", &original.hash);
        write::record_ops_chain_receipt(&fixture.store, "op-a", &original.hash, 301).unwrap();
        let valid_original = parsed_ops_chain(&[original.clone(), original_tail]);
        assert!(receipt_findings(&valid_original, &fixture.store)
            .unwrap()
            .is_empty());

        let rewritten = rehashed_action("op-a", "exec submit --changed", &"0".repeat(64));
        let rewritten_tail = rehashed_action("op-b", "exec decide", &rewritten.hash);
        let valid_rewrite = parsed_ops_chain(&[rewritten, rewritten_tail]);
        assert_eq!(
            receipt_findings(&valid_rewrite, &fixture.store).unwrap(),
            vec![WitnessVerdict::OpsReceiptMismatch {
                op_id: "op-a".into()
            }]
        );
        let valid_chain_without_signed_row =
            parsed_ops_chain(&[rehashed_action("op-b", "exec decide", &"0".repeat(64))]);
        assert_eq!(
            receipt_findings(&valid_chain_without_signed_row, &fixture.store).unwrap(),
            vec![WitnessVerdict::OpsReceiptMismatch {
                op_id: "op-a".into()
            }]
        );
    }

    #[test]
    fn m5_aud9_receipt_retraction_matches_exact_detection_key() {
        let fixture = AuditFixture::new();
        write::record_ops_chain_receipt(&fixture.store, "op-a", &"a".repeat(64), 301).unwrap();
        write::record_ops_chain_receipt(&fixture.store, "op-b", &"b".repeat(64), 302).unwrap();
        let mismatches = receipt_findings(&[], &fixture.store).unwrap();
        assert_eq!(mismatches.len(), 2);

        let matching = detected_receipt_intervention(&fixture, "ops:op-a");
        write::retract_intervention(
            &fixture.store,
            &matching,
            "owner-signoff",
            "false positive",
            303,
        )
        .unwrap();
        assert_eq!(
            receipt_findings(&[], &fixture.store).unwrap(),
            vec![WitnessVerdict::OpsReceiptMismatch {
                op_id: "op-b".into()
            }]
        );

        let other_op = detected_receipt_intervention(&fixture, "ops:other");
        write::retract_intervention(
            &fixture.store,
            &other_op,
            "owner-signoff",
            "false positive",
            304,
        )
        .unwrap();
        detected_receipt_intervention(&fixture, "ops:op-b");
        assert_eq!(
            receipt_findings(&[], &fixture.store).unwrap(),
            vec![WitnessVerdict::OpsReceiptMismatch {
                op_id: "op-b".into()
            }]
        );
        let claim = fixture.submit_active_claim();
        fixture.classified_intervention(&claim, "op-b", InterventionKind::Submission);
        assert_eq!(
            receipt_findings(&[], &fixture.store).unwrap(),
            vec![WitnessVerdict::OpsReceiptMismatch {
                op_id: "op-b".into()
            }]
        );
    }

    struct UnreadableReader;

    impl io::Read for UnreadableReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            panic!("disabled ops stdin must not read")
        }
    }

    impl BufRead for UnreadableReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            panic!("disabled ops stdin must not inspect input")
        }

        fn consume(&mut self, _amount: usize) {}
    }

    struct IoFailureReader;

    impl io::Read for IoFailureReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("fixture read failure"))
        }
    }

    impl BufRead for IoFailureReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            Err(io::Error::other("fixture read failure"))
        }

        fn consume(&mut self, _amount: usize) {}
    }

    #[test]
    fn m5_aud9_ops_input_missing_empty_malformed_and_chain_fail_closed() {
        assert!(matches!(
            parse_ops_input(false, UnreadableReader),
            Err(OpsLoadError::Missing)
        ));
        assert!(matches!(
            parse_ops_input(true, Cursor::new(Vec::<u8>::new())),
            Err(OpsLoadError::Missing)
        ));
        assert!(matches!(
            parse_ops_input(true, Cursor::new(b"not-json\n")),
            Err(OpsLoadError::Malformed)
        ));
        assert!(matches!(
            parse_ops_input(true, IoFailureReader),
            Err(OpsLoadError::Unreadable)
        ));

        let changed_content = valid_actions().replacen("exec submit", "exec changed", 1);
        assert!(matches!(
            parse_ops_input(true, Cursor::new(changed_content)),
            Err(OpsLoadError::ChainBroken { at_op_id }) if at_op_id == "1700000000000-1"
        ));

        let non_genesis = valid_actions()
            .lines()
            .nth(1)
            .expect("second fixture action")
            .to_owned();
        assert!(matches!(
            parse_ops_input(true, Cursor::new(non_genesis)),
            Err(OpsLoadError::ChainBroken { at_op_id }) if at_op_id == "1700000000000-2"
        ));

        let broken_adjacent = valid_actions().replacen(
            &format!("\"prev_hash\":\"{FIRST_HASH}\""),
            &format!("\"prev_hash\":\"{}\"", "2".repeat(64)),
            1,
        );
        assert!(matches!(
            parse_ops_input(true, Cursor::new(broken_adjacent)),
            Err(OpsLoadError::ChainBroken { at_op_id }) if at_op_id == "1700000000000-2"
        ));

        let valid = parse_ops_input(true, Cursor::new(valid_actions())).unwrap();
        assert_eq!(valid.len(), 2);
        assert_eq!(valid[0].hash, FIRST_HASH);
        assert_eq!(valid[1].hash, SECOND_HASH);
    }

    #[test]
    fn m5_aud9_operator_audit_uses_wp5_store_facts() {
        let fixture = AuditFixture::new();
        let claim = fixture.submit_active_claim();
        let first = valid_actions().lines().next().unwrap().to_owned();
        let valid = parse_ops_input(true, Cursor::new(first)).unwrap();
        let report = audit_operator_actions(&Ok(valid), &fixture.store).unwrap();
        assert!(matches!(report.verdict, OperatorAuditVerdict::Clean));
        assert_eq!(report.not_counted_auto_ops, ["1700000000000-1"]);

        for input in [OpsLoadError::Missing, OpsLoadError::Malformed] {
            let report = audit_operator_actions(&Err(input), &fixture.store).unwrap();
            assert_eq!(report.verdict, OperatorAuditVerdict::Missing);
        }
        let changed_content = valid_actions().replacen("exec submit", "exec changed", 1);
        let broken = parse_ops_input(true, Cursor::new(changed_content)).unwrap_err();
        let report = audit_operator_actions(&Err(broken), &fixture.store).unwrap();
        assert_eq!(
            report.verdict,
            OperatorAuditVerdict::ChainBroken {
                at_op_id: "1700000000000-1".into()
            }
        );

        let unclassified = vec![action(
            "unclassified",
            250_000,
            "custom action",
            true,
            "0",
            "hash-1",
        )];
        let report = audit_operator_actions(&Ok(unclassified), &fixture.store).unwrap();
        assert_eq!(
            report.verdict,
            OperatorAuditVerdict::Unclassified {
                op_ids: vec!["unclassified".into()]
            }
        );
        assert_eq!(claim, ClaimId::from("claim-a"));

        let connection = thala_store::connection::open_in_memory().unwrap();
        connection.execute("DROP TABLE interventions", []).unwrap();
        let first = valid_actions().lines().next().unwrap().to_owned();
        let valid = parse_ops_input(true, Cursor::new(first)).unwrap();
        assert!(matches!(
            audit_operator_actions(&Ok(valid), &connection),
            Err(CliError::Store)
        ));
    }

    #[test]
    fn m5_aud9_not_counted_lists_split_and_sorted() {
        let fixture = AuditFixture::new();
        let claim = fixture.submit_active_claim();
        fixture.classified_intervention(&claim, "manual-z", InterventionKind::SpecQuestionAnswer);
        fixture.classified_intervention(&claim, "manual-a", InterventionKind::Submission);
        let actions = vec![
            action("auto", 120_000, "exec submit", true, "0", "hash-1"),
            action("idle", 150_000, "custom action", true, "hash-1", "hash-2"),
            action(
                "manual-z",
                250_000,
                "custom action",
                true,
                "hash-2",
                "hash-3",
            ),
            action(
                "manual-a",
                260_000,
                "custom action",
                true,
                "hash-3",
                "hash-4",
            ),
            action("readonly", 270_000, "help", false, "hash-4", "hash-5"),
        ];
        let report = audit_operator_actions(&Ok(actions), &fixture.store).unwrap();
        assert!(matches!(report.verdict, OperatorAuditVerdict::Clean));
        assert_eq!(report.not_counted_auto_ops, ["auto"]);
        assert_eq!(
            report.not_counted_ops,
            vec![
                ("manual-a".into(), InterventionKind::Submission),
                ("manual-z".into(), InterventionKind::SpecQuestionAnswer),
            ]
        );
        assert_eq!(report.idle_ops.len(), 1);
        assert_eq!(report.idle_ops[0].op_id, "idle");
    }

    #[test]
    fn ops_text_keeps_duplicates_and_equal_id_order() {
        use crate::cli_m5::ops::IdleOp;
        let idle = [
            IdleOp {
                op_id: "b".into(),
                reason: "first",
            },
            IdleOp {
                op_id: "a".into(),
                reason: "middle",
            },
            IdleOp {
                op_id: "b".into(),
                reason: "last",
            },
        ];
        let auto = ["b".into(), "a".into(), "a".into()];
        let expected =
            "自動不計入 op：\n  a\n  a\n  b\nIdle op：\n  a (middle)\n  b (first)\n  b (last)";
        assert_eq!(render_ops_text(&auto, &idle), expected);
        assert_eq!(
            render_ops_text(
                &["a".into(), "a".into(), "b".into()],
                &[idle[1].clone(), idle[0].clone(), idle[2].clone()]
            ),
            expected
        );
        assert_eq!(render_ops_text(&[], &[]), "自動不計入 op：\nIdle op：");
    }

    #[test]
    fn m5_aud9_ops_text_lists_auto_and_idle_stably() {
        let idle = vec![
            crate::cli_m5::ops::IdleOp {
                op_id: "idle-b".into(),
                reason: crate::cli_m5::ops::IDLE_NO_ACTIVE_COHORT_CLAIM,
            },
            crate::cli_m5::ops::IdleOp {
                op_id: "idle-a".into(),
                reason: crate::cli_m5::ops::IDLE_NO_ACTIVE_COHORT_CLAIM,
            },
        ];
        let output = render_ops_text(&["op-b".into(), "op-a".into()], &idle);
        assert_eq!(
            output,
            "自動不計入 op：\n  op-a\n  op-b\nIdle op：\n  idle-a (idle_no_active_cohort_claim)\n  idle-b (idle_no_active_cohort_claim)"
        );
    }
}
