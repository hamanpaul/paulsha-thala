//! §6.5：report 只登記讀回請求，交給 forge worker 服務，再讀取快照判定。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;
use thala_domain::intervention::{
    follow_up_issue_verdict, FollowUpFetchKind, FollowUpIssueVerdict, InterventionKind,
    InterventionSourceKind,
};
use thala_domain::measurement::{CohortReportView, MeasurementFreezeRecord};
use thala_store::facts::{
    load_follow_up_issue_checks, load_forge_refresh_requests, load_intervention_follow_ups,
    load_intervention_retractions, load_interventions,
};

use crate::cli::CliError;
use crate::config::ForgeAccessRecord;

/// 寫入例外只限讀回請求；等待期間不持有交易，讓唯讀連線能看見 worker 的 commit。
pub(super) fn refresh(
    connection: &Connection,
    database: &Path,
    wait_secs: u64,
    mut clock: impl FnMut() -> Duration,
    mut sleep: impl FnMut(Duration),
) -> Result<(), CliError> {
    let mut follow_ups = load_intervention_follow_ups(connection).map_err(|_| CliError::Store)?;
    follow_ups.sort_by(|left, right| left.intervention.cmp(&right.intervention));
    if follow_ups.is_empty() {
        return Ok(());
    }
    {
        let writer = thala_store::connection::open_checked(
            database,
            &crate::cli::current_schema_range(),
            true,
        )
        .map_err(CliError::store_open)?;
        for record in &follow_ups {
            thala_store::write::request_follow_up_issue_refresh(&writer, &record.issue)
                .map_err(|_| CliError::Store)?;
        }
    }
    let keys: BTreeSet<_> = follow_ups
        .iter()
        .map(|record| format!("issue:{}#{}", record.issue.repo, record.issue.issue))
        .collect();
    let mut waiting: BTreeSet<_> = load_forge_refresh_requests(connection, true)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .filter(|request| keys.contains(&request.key.0))
        .map(|request| (request.key.0, request.requested_seq))
        .collect();
    let started = clock();
    let limit = Duration::from_secs(wait_secs);
    while !waiting.is_empty() {
        let pending: BTreeSet<_> = load_forge_refresh_requests(connection, true)
            .map_err(|_| CliError::Store)?
            .into_iter()
            .map(|request| (request.key.0, request.requested_seq))
            .collect();
        waiting.retain(|request| pending.contains(request));
        if waiting.is_empty() {
            break;
        }
        let elapsed = clock().saturating_sub(started);
        if elapsed >= limit {
            break;
        }
        sleep((limit - elapsed).min(Duration::from_secs(1)));
    }
    Ok(())
}

/// 判定只用同一份報表唯讀交易內的快照；暫時故障不覆蓋最近一次 HTTP 回應。
pub(super) fn populate(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    access: Option<&ForgeAccessRecord>,
    now: u64,
    report: &mut CohortReportView,
) -> Result<(), CliError> {
    let follow_ups: BTreeMap<_, _> = load_intervention_follow_ups(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .map(|record| (record.intervention.clone(), record))
        .collect();
    let checks = load_follow_up_issue_checks(connection).map_err(|_| CliError::Store)?;
    let retracted: BTreeSet<_> = load_intervention_retractions(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .map(|record| record.intervention)
        .collect();
    let pending: BTreeSet<_> = load_forge_refresh_requests(connection, true)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .map(|request| request.key.0)
        .collect();
    let mut interventions: Vec<_> = load_interventions(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .filter(|record| {
            record.freeze == Some(freeze.freeze_digest)
                && record.kind == InterventionKind::BreakGlass
        })
        .collect();
    interventions.sort_by(|left, right| left.id.cmp(&right.id));
    for intervention in interventions {
        let record = follow_ups.get(&intervention.id);
        let verdict = follow_up_issue_verdict(
            record,
            &intervention,
            &checks,
            &freeze.follow_up_issue_authors,
            freeze.follow_up_check_max_age_secs,
            now,
        );
        let is_retracted = intervention.source == InterventionSourceKind::DetectedByWitness
            && retracted.contains(&intervention.id);
        if verdict != FollowUpIssueVerdict::Verified && !is_retracted {
            report
                .break_glass_without_follow_up
                .push(intervention.id.clone());
        }
        let mut notes = Vec::new();
        if let Some(record) = record {
            if let Some(check) = checks
                .iter()
                .filter(|check| {
                    check.issue == record.issue
                        && check.fetch != FollowUpFetchKind::ForgeUnavailable
                })
                .max_by_key(|check| check.recorded_seq)
            {
                notes.push(format!("check_id={}", check.check_id));
            }
            if pending.contains(&format!(
                "issue:{}#{}",
                record.issue.repo, record.issue.issue
            )) {
                notes.push("pending".to_owned());
                if let Some(access) = access {
                    if let Some(doctor) =
                        crate::github::forge_doctor_from_store(connection, access, now)
                    {
                        notes.push(format!("{:?}: {}", doctor.kind, doctor.detail));
                    }
                    notes.push("憑證狀態未由 report 檢查（report 不持有 token）".to_owned());
                }
            }
        }
        if is_retracted {
            notes.push("owner 已沖銷 witness 自動列".to_owned());
        }
        report.follow_up_issues.push((
            intervention.id,
            record.map(|record| record.issue.clone()),
            verdict,
            (!notes.is_empty()).then(|| notes.join("；")),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, BTreeSet, VecDeque};
    use std::time::Duration;

    use thala_domain::agent::HarnessKind;
    use thala_domain::digest::Digest;
    use thala_domain::forge::{ForgeObjectKey, ForgeResponseKind};
    use thala_domain::ids::{BuildId, ClaimId, NonEmptyString, Seq};
    use thala_domain::intervention::{
        counted_intervention_kinds, follow_up_issue_marker, FollowUpIssueVerdict, ForgeIssueRecord,
        InterventionActionKind, InterventionKind, InterventionRecord, InterventionSourceKind,
    };
    use thala_domain::measurement::{
        BuildCohortView, CohortItemKey, CohortItemView, CohortOutcomeKind, CohortReportView,
        LaneKind, MeasurementFreezeRecord, MergeBypassVerdict, NormalizedCostRecord,
        ParallelWindowView, RouteVersionKind, StatDefinitionKind, StatSummaryView,
        SuspensionClockKind, WallClockPolicyKind, TAXONOMY_REVISION,
    };
    use thala_domain::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord};
    use thala_store::{facts, write};

    use crate::config::ForgeAccessRecord;
    use crate::github::{service_pending, ForgeError, ForgeFetchRecord, ForgePort};

    fn fixture() -> (
        tempfile::TempDir,
        thala_store::connection::StoreConnectionReceipt,
        CohortItemKey,
    ) {
        let root = tempfile::tempdir().unwrap();
        let store = thala_store::connection::open_path(&root.path().join("state.db")).unwrap();
        let record = write::record_intervention(
            &store,
            &InterventionRecord {
                id: String::new(),
                claim: None,
                freeze: None,
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind: InterventionKind::BreakGlass,
                source: InterventionSourceKind::MainAgentDeclared,
                actions: BTreeSet::from([InterventionActionKind::CliOnly]),
                detail: NonEmptyString::new("wait fixture").unwrap(),
                decision: None,
                op_id: None,
                signoff: None,
                detection_key: None,
                occurred_unix: 100,
                recorded_unix: 100,
                recorded_seq: Seq(0),
            },
            None,
        )
        .unwrap();
        let issue = CohortItemKey {
            repo: "owner/repo".into(),
            issue: "42".into(),
        };
        write::record_intervention_follow_up(&store, &record.id, &issue, 101).unwrap();
        (root, store, issue)
    }

    #[test]
    fn m5_report_follow_up_waits_for_worker_with_injected_clock() {
        let (root, store, _) = fixture();
        let path = root.path().join("state.db");
        let read = thala_store::connection::open_read_only(&path).unwrap();
        let elapsed = Cell::new(Duration::ZERO);
        super::refresh(
            &read,
            &path,
            2,
            || elapsed.get(),
            |duration| {
                elapsed.set(elapsed.get() + duration);
                let request = facts::load_forge_refresh_requests(&store, true)
                    .unwrap()
                    .pop()
                    .unwrap();
                write::reserve_forge_api_request(&store, 102, 100, 3_600).unwrap();
                write::record_forge_issue_response(
                    &store,
                    &ForgeObjectKey("issue:owner/repo#42".into()),
                    request.requested_seq,
                    0,
                    102,
                    100,
                    3_600,
                    &ForgeResponseKind::NotFound,
                    None,
                    None,
                )
                .unwrap();
                // Another object's pending work must not extend report's wait.
                write::request_follow_up_issue_refresh(
                    &store,
                    &CohortItemKey {
                        repo: "owner/repo".into(),
                        issue: "99".into(),
                    },
                )
                .unwrap();
            },
        )
        .unwrap();
        assert_eq!(elapsed.get(), Duration::from_secs(1));
        assert_eq!(facts::load_follow_up_issue_checks(&read).unwrap().len(), 1);
    }

    #[test]
    fn m5_report_follow_up_timeout_only_leaves_request_pending() {
        let (root, store, _) = fixture();
        let path = root.path().join("state.db");
        let read = thala_store::connection::open_read_only(&path).unwrap();
        let elapsed = Cell::new(Duration::ZERO);
        for wait_secs in [0, 2] {
            elapsed.set(Duration::ZERO);
            super::refresh(
                &read,
                &path,
                wait_secs,
                || elapsed.get(),
                |duration| {
                    elapsed.set(elapsed.get() + duration);
                },
            )
            .unwrap();
            assert_eq!(elapsed.get(), Duration::from_secs(wait_secs));
            assert_eq!(
                facts::load_forge_refresh_requests(&store, false)
                    .unwrap()
                    .len(),
                1
            );
            assert_eq!(
                facts::load_forge_refresh_requests(&store, true)
                    .unwrap()
                    .len(),
                1
            );
            assert!(facts::load_follow_up_issue_checks(&store)
                .unwrap()
                .is_empty());
        }
    }

    struct Int16ForgePort(RefCell<VecDeque<Result<ForgeFetchRecord, ForgeError>>>);

    impl ForgePort for Int16ForgePort {
        fn fetch(
            &self,
            _key: &ForgeObjectKey,
            _etag: Option<&str>,
        ) -> Result<ForgeFetchRecord, ForgeError> {
            self.0
                .borrow_mut()
                .pop_front()
                .expect("F-INT16 unexpected forge request")
        }
    }

    fn int16_freeze() -> MeasurementFreezeRecord {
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
            command_map: Vec::new(),
            envelope: TrialEnvelopeRecord {
                tokens_per_job_p90: None,
                tokens_per_job_p90_by_route: None,
                claude_kilo_tokens_per_basis_point: Default::default(),
                per_harness: vec![HarnessEnvelopeRecord {
                    harness: HarnessKind::Pi,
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
        freeze.freeze_digest = thala_domain::measurement::freeze_digest(&freeze);
        freeze
    }

    fn int16_report(freeze: &MeasurementFreezeRecord) -> CohortReportView {
        let items = (1..=8)
            .map(|issue| CohortItemView {
                item: CohortItemKey {
                    repo: "owner/repo".into(),
                    issue: issue.to_string(),
                },
                claims: vec![ClaimId::from(format!("claim-{issue}"))],
                child_claims: Vec::new(),
                outcome: CohortOutcomeKind::Merged,
                first_claim_outcome: CohortOutcomeKind::Merged,
                reopen_count: 0,
                clocks: Vec::new(),
                raw_wall_secs: Some(1),
                adjusted_wall_secs: Some(1),
                interventions: Vec::new(),
                counted_interventions: 0,
                distinct_counted_kinds: 0,
                first_review_pass: None,
                review_rounds: 0,
                rework_attempts: 0,
                cost: NormalizedCostRecord {
                    micros: 0,
                    estimated_jobs: 0,
                    unpriced_jobs: 0,
                },
                regression_found: Some(false),
            })
            .collect();
        let empty_summary = StatSummaryView {
            n: 0,
            mean_milli: 0,
            median_milli: 0,
            p90: 0,
            worst_decile: Vec::new(),
            worst_decile_mean_milli: 0,
            max: 0,
        };
        CohortReportView {
            freeze: freeze.freeze_digest,
            superseded_freezes: Vec::new(),
            superseded_cohorts: Vec::new(),
            rc_build_ids: vec![freeze.rc_build_id],
            build_cohorts: vec![BuildCohortView {
                build: freeze.rc_build_id,
                promoted_unix: 0,
                items: Vec::new(),
                rc_subset_passed: Some(true),
            }],
            items,
            lanes: Vec::new(),
            issue_events: Vec::new(),
            denominator: 8,
            merged: 8,
            merged_first_claim: 8,
            interventions: empty_summary.clone(),
            zero_intervention_milli: 1_000,
            unattributed_break_glass: Vec::new(),
            follow_up_issues: Vec::new(),
            unattributed_non_direct: 0,
            break_glass_events: 0,
            not_counted_ops: Vec::new(),
            not_counted_auto_ops: Vec::new(),
            signoff_gaps: Vec::new(),
            raw_wall_secs: empty_summary.clone(),
            adjusted_wall_secs: empty_summary.clone(),
            cost_micros: empty_summary,
            control: Vec::new(),
            cost_ratio_milli: Some(1_000),
            judgment_provider_cost_micros: 0,
            cost_ratio_with_judgment_milli: Some(1_000),
            historical_parallel_windows: Vec::new(),
            parallel_windows: vec![ParallelWindowView {
                repo: "owner/repo".into(),
                start_unix: 0,
                end_unix: 1,
                claims: BTreeSet::new(),
                min_concurrent_claims: 3,
                gap_tolerance_secs: 300,
                isolation_violations: 0,
                certified: true,
            }],
            reservation_audit: Vec::new(),
            queue: Vec::new(),
            shadow: Vec::new(),
            model_evidence: Vec::new(),
            operator_audit: thala_domain::intervention::OperatorAuditVerdict::Clean,
            witness: Vec::new(),
            direct_rescue_violations: Vec::new(),
            break_glass_without_follow_up: Vec::new(),
            bypass: Some(MergeBypassVerdict::Clean { checked_commits: 0 }),
            target_identity_mismatches: 0,
            restart_lost_jobs: 0,
            throttle_events: 0,
            suspended_secs_total: 0,
            finalizable: false,
            blockers: Vec::new(),
        }
    }

    fn int16_fetched(repository_url: &str) -> ForgeFetchRecord {
        ForgeFetchRecord {
            response: ForgeResponseKind::Fresh,
            etag: None,
            body: None,
            issue: Some(ForgeIssueRecord {
                http_status: 200,
                repository_url: Some(repository_url.into()),
                number: Some(42),
                is_pull_request: Some(false),
                created_unix: Some(999_900),
                author_login: Some("owner".into()),
                state: Some("open".into()),
                markers: BTreeSet::new(),
                body_digest: Some(Digest([4; 32])),
            }),
            rate_limited: false,
        }
    }

    fn int16_not_found(http_status: u16) -> ForgeFetchRecord {
        ForgeFetchRecord {
            response: ForgeResponseKind::NotFound,
            etag: None,
            body: None,
            issue: Some(ForgeIssueRecord {
                http_status,
                repository_url: None,
                number: None,
                is_pull_request: None,
                created_unix: None,
                author_login: None,
                state: None,
                markers: BTreeSet::new(),
                body_digest: None,
            }),
            rate_limited: false,
        }
    }

    fn int16_case(
        responses: Vec<(u64, Result<ForgeFetchRecord, ForgeError>)>,
        now: u64,
    ) -> (FollowUpIssueVerdict, Vec<String>) {
        const OCCURRED: u64 = 1_000_000;
        let root = tempfile::tempdir().unwrap();
        let store = thala_store::connection::open_path(&root.path().join("state.db")).unwrap();
        let freeze = int16_freeze();
        write::install_measurement_freeze(&store, &freeze, OCCURRED - 1).unwrap();
        let intervention = write::record_intervention(
            &store,
            &InterventionRecord {
                id: String::new(),
                claim: None,
                freeze: Some(freeze.freeze_digest),
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind: InterventionKind::BreakGlass,
                source: InterventionSourceKind::MainAgentDeclared,
                actions: BTreeSet::from([InterventionActionKind::CliOnly]),
                detail: NonEmptyString::new("F-INT16 fixture").unwrap(),
                decision: None,
                op_id: None,
                signoff: None,
                detection_key: None,
                occurred_unix: OCCURRED,
                recorded_unix: OCCURRED,
                recorded_seq: Seq(0),
            },
            None,
        )
        .unwrap();
        let issue = CohortItemKey {
            repo: "owner/repo".into(),
            issue: "42".into(),
        };
        write::record_intervention_follow_up(&store, &intervention.id, &issue, OCCURRED + 1)
            .unwrap();
        let port = Int16ForgePort(RefCell::new(VecDeque::from(
            responses
                .iter()
                .map(|(_, response)| match response {
                    Ok(record) => {
                        let mut record = record.clone();
                        if let Some(issue_record) = record.issue.as_mut() {
                            issue_record.markers =
                                BTreeSet::from([follow_up_issue_marker(&intervention.id)]);
                        }
                        Ok(record)
                    }
                    Err(ForgeError::Timeout) => Err(ForgeError::Timeout),
                    Err(ForgeError::Spawn(message)) => Err(ForgeError::Spawn(message.clone())),
                })
                .collect::<Vec<_>>(),
        )));
        let access = ForgeAccessRecord {
            repo_slug: "owner/repo".into(),
            token_file: "forge/token".into(),
            hourly_request_limit: 100,
            periodic_secs: 0,
        };
        for (index, (checked_unix, _)) in responses.iter().enumerate() {
            if index > 0 {
                write::request_follow_up_issue_refresh(&store, &issue).unwrap();
            }
            service_pending(&store, &access, *checked_unix, &port).unwrap();
        }
        let mut report = int16_report(&freeze);
        super::populate(&store, &freeze, None, now, &mut report).unwrap();
        let verdict = report.follow_up_issues[0].2;
        let blockers = thala_domain::measurement::finalize_blockers(&report, &freeze, now);
        (verdict, blockers)
    }

    #[test]
    fn m5_int16_follow_up_check_history_and_freshness() {
        const NOW: u64 = 1_100_000;
        const API_REPO: &str = "https://api.github.com/repos/owner/repo";

        // (a) A current forge outage is recorded but does not shadow the fresh two-hour-old HTTP check.
        let (verdict, blockers) = int16_case(
            vec![
                (NOW - 7_200, Ok(int16_fetched(API_REPO))),
                (NOW, Err(ForgeError::Timeout)),
            ],
            NOW,
        );
        assert_eq!(verdict, FollowUpIssueVerdict::Verified);
        assert!(
            blockers.is_empty(),
            "fresh verification must allow finalization: {blockers:?}"
        );

        // (b) 25 hours exceeds the frozen 86,400-second freshness limit.
        let (verdict, blockers) =
            int16_case(vec![(NOW - 90_000, Ok(int16_fetched(API_REPO)))], NOW);
        assert_eq!(verdict, FollowUpIssueVerdict::Stale);
        assert!(blockers.iter().any(|line| line.starts_with("(i)")));

        // (c) A later 404 supersedes an earlier successful readback.
        let (verdict, blockers) = int16_case(
            vec![
                (NOW - 7_200, Ok(int16_fetched(API_REPO))),
                (NOW, Ok(int16_not_found(404))),
            ],
            NOW,
        );
        assert_eq!(verdict, FollowUpIssueVerdict::NotFound);
        assert!(blockers.iter().any(|line| line.starts_with("(i)")));

        // (d) gh follows a 301; the response's repository_url is authoritative.
        let (verdict, blockers) = int16_case(
            vec![(
                NOW,
                Ok(int16_fetched("https://api.github.com/repos/other/repo")),
            )],
            NOW,
        );
        assert_eq!(verdict, FollowUpIssueVerdict::Moved);
        assert!(blockers.iter().any(|line| line.starts_with("(i)")));

        // (e) A 410 response is an issue NotFound, not a transport failure.
        let (verdict, blockers) = int16_case(vec![(NOW, Ok(int16_not_found(410)))], NOW);
        assert_eq!(verdict, FollowUpIssueVerdict::NotFound);
        assert!(blockers.iter().any(|line| line.starts_with("(i)")));
    }
}
