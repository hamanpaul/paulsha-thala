//! Report input parsing and validation for specification §7.

use std::collections::BTreeSet;
use std::fmt::{Display, Formatter};
use std::fs;
use std::io::Read;
use std::path::Path;

use thala_domain::agent::{api_profile_for_model, ApiProfileRecord};
use thala_domain::budget::{UsageRecord, UsageSourceKind};
use thala_domain::digest::Digest;
use thala_domain::ids::JobId;
use thala_domain::job::JobRef;
use thala_domain::measurement::{
    normalized_cost, ArmKind, ControlSampleRecord, MeasurementFreezeRecord, NormalizedCostRecord,
    PriceTableRecord, RegisteredIssueRecord,
};

/// A sanitized error for reading report inputs; it never includes a path or file contents.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReportInputError {
    Read,
    Parse,
    InvalidShape,
    Refused(&'static str),
}

impl Display for ReportInputError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read => formatter.write_str("報表輸入讀取失敗"),
            Self::Parse => formatter.write_str("報表輸入解析失敗"),
            Self::InvalidShape => formatter.write_str("報表輸入形狀無效"),
            Self::Refused(reason) => write!(formatter, "REFUSED: {reason}"),
        }
    }
}

impl std::error::Error for ReportInputError {}

pub(crate) fn load_price_table(
    path: &Path,
    freeze: &MeasurementFreezeRecord,
) -> Result<PriceTableRecord, ReportInputError> {
    let contents = fs::read(path).map_err(|_| ReportInputError::Read)?;
    let table: PriceTableRecord =
        serde_json::from_slice(&contents).map_err(|_| ReportInputError::Parse)?;
    validate_price_table(&table)?;

    if Digest::of(&table) != freeze.price_table_digest {
        return Err(ReportInputError::Refused("price_table_digest"));
    }

    Ok(table)
}

/// Read only immediate JSON files; raw event verification belongs to the later report input step.
/// The frozen issues.json lives beside the control-group directory (§7.2).
pub(crate) fn load_control_samples(
    dir: &Path,
    freeze: &MeasurementFreezeRecord,
    table: Option<&PriceTableRecord>,
    profiles: &[ApiProfileRecord],
) -> Result<Vec<(ControlSampleRecord, NormalizedCostRecord)>, ReportInputError> {
    if !matches!(
        freeze.control_group_schema_revision.as_str(),
        "m5-control-1" | "m5-control-2"
    ) {
        return Err(ReportInputError::Refused("control_group_schema_revision"));
    }
    let unpriced_table = PriceTableRecord {
        revision: String::new(),
        effective_date: String::new(),
        currency: "USD".into(),
        entries: Vec::new(),
    };
    let table = if let Some(table) = table {
        validate_price_table(table)?;
        if Digest::of(table) != freeze.price_table_digest {
            return Err(ReportInputError::Refused("price_table_digest"));
        }
        table
    } else {
        &unpriced_table
    };
    if !fs::symlink_metadata(dir)
        .map_err(|_| ReportInputError::Read)?
        .is_dir()
    {
        return Err(ReportInputError::InvalidShape);
    }
    let registry_path = dir
        .parent()
        .ok_or(ReportInputError::InvalidShape)?
        .join("issues.json");
    let issues: Vec<RegisteredIssueRecord> =
        serde_json::from_slice(&read_control_input(&registry_path)?)
            .map_err(|_| ReportInputError::Parse)?;
    if Digest::of(&issues) != freeze.issue_registry_digest {
        return Err(ReportInputError::Refused("issue_registry_digest"));
    }
    let cohort: BTreeSet<_> = issues.iter().map(|issue| &issue.issue).collect();

    let mut paths = Vec::new();
    for entry in fs::read_dir(dir).map_err(|_| ReportInputError::Read)? {
        let entry = entry.map_err(|_| ReportInputError::Read)?;
        let path = entry.path();
        // DirEntry::file_type does not follow symlinks. Directories (including raw/) are skipped.
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
            && entry
                .file_type()
                .map_err(|_| ReportInputError::Read)?
                .is_file()
        {
            paths.push(path);
        }
    }
    paths.sort_unstable();

    let mut samples = Vec::new();
    for path in paths {
        let mut sample: ControlSampleRecord = serde_json::from_slice(&read_control_input(&path)?)
            .map_err(|_| ReportInputError::Parse)?;
        if !sample.evidence_contract_valid(&freeze.control_group_schema_revision) {
            return Err(ReportInputError::Refused("control_review_evidence"));
        }
        if sample.arm != ArmKind::DirectSubagent {
            return Err(ReportInputError::Refused("control_arm"));
        }
        if !cohort.contains(&sample.pair) {
            return Err(ReportInputError::Refused("control_pair"));
        }
        // This reference only joins the single usage row to its reserve; it is never stored as a job.
        let job = JobRef {
            job: JobId::from("m5-control"),
            attempt: 1,
        };
        let usage = UsageRecord {
            job: job.clone(),
            agent_model: sample.agent_model.clone(),
            source: sample.usage_source,
            input_tokens: sample.input_tokens,
            output_tokens: sample.output_tokens,
            cache_read_tokens: sample.cache_read_tokens,
            cache_write_tokens: sample.cache_write_tokens,
            cost_micros: None,
        };
        let profile = (sample.usage_source == UsageSourceKind::Unobservable)
            .then(|| api_profile_for_model(profiles, &sample.agent_model.model))
            .flatten();
        let upper: Vec<_> = profile
            .map(|profile| (job, profile.reserve_units_per_job))
            .into_iter()
            .collect();
        let mut cost = normalized_cost(&[usage], &upper, table);
        if let Some(review) = &sample.review {
            let reviewer_usage = UsageRecord {
                job: JobRef {
                    job: JobId::from("m5-control-review"),
                    attempt: 1,
                },
                agent_model: sample.reviewer.clone(),
                source: review.usage_source,
                input_tokens: review.input_tokens,
                output_tokens: review.output_tokens,
                cache_read_tokens: review.cache_read_tokens,
                cache_write_tokens: review.cache_write_tokens,
                cost_micros: None,
            };
            let reviewer_cost = normalized_cost(&[reviewer_usage], &[], table);
            cost.micros = cost.micros.saturating_add(reviewer_cost.micros);
            cost.estimated_jobs = cost
                .estimated_jobs
                .saturating_add(reviewer_cost.estimated_jobs);
            cost.unpriced_jobs = cost
                .unpriced_jobs
                .saturating_add(reviewer_cost.unpriced_jobs);
        }
        if cost.estimated_jobs > 0 {
            if let Some(profile) = profile {
                // Keep estimation provenance in the existing report notes without extending a contract.
                if !sample.notes.is_empty() {
                    sample.notes.push('\n');
                }
                sample.notes.push_str(&format!(
                    "reserve_units_per_job={}; profile={}",
                    profile.reserve_units_per_job.0, profile.profile
                ));
            }
        }
        samples.push((sample, cost));
    }
    Ok(samples)
}

/// Finalize defers unreadable or invalid control evidence to lock (u), which reports the blocker
/// with the rest of the assembled report and preserves the REFUSED exit code.
pub(crate) fn load_finalize_control_samples(
    dir: &Path,
    freeze: &MeasurementFreezeRecord,
    table: Option<&PriceTableRecord>,
    profiles: &[ApiProfileRecord],
) -> Vec<(ControlSampleRecord, NormalizedCostRecord)> {
    load_control_samples(dir, freeze, table, profiles).unwrap_or_default()
}

fn read_control_input(path: &Path) -> Result<Vec<u8>, ReportInputError> {
    if !fs::symlink_metadata(path)
        .map_err(|_| ReportInputError::Read)?
        .is_file()
    {
        return Err(ReportInputError::InvalidShape);
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = options.open(path).map_err(|_| ReportInputError::Read)?;
    if !file
        .metadata()
        .map_err(|_| ReportInputError::Read)?
        .is_file()
    {
        return Err(ReportInputError::InvalidShape);
    }
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)
        .map_err(|_| ReportInputError::Read)?;
    Ok(contents)
}

fn validate_price_table(table: &PriceTableRecord) -> Result<(), ReportInputError> {
    if table.revision.trim().is_empty()
        || !valid_effective_date(&table.effective_date)
        || table.currency.len() != 3
        || !table.currency.bytes().all(|byte| byte.is_ascii_uppercase())
        || table.entries.is_empty()
    {
        return Err(ReportInputError::InvalidShape);
    }

    let mut models = BTreeSet::new();
    for entry in &table.entries {
        if !models.insert(&entry.agent_model)
            || (entry.agent_model.harness != "local"
                && entry.input_micros_per_mtok == 0
                && entry.output_micros_per_mtok == 0
                && entry.cache_read_micros_per_mtok == 0
                && entry.cache_write_micros_per_mtok == 0
                && entry.per_request_micros.unwrap_or(0) == 0)
        {
            return Err(ReportInputError::InvalidShape);
        }
    }

    Ok(())
}

fn valid_effective_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }

    let (Some(year), Some(month), Some(day)) = (
        parse_ascii_number(&bytes[..4]),
        parse_ascii_number(&bytes[5..7]),
        parse_ascii_number(&bytes[8..10]),
    ) else {
        return false;
    };
    if year == 0 {
        return false;
    }

    let leap_year = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap_year => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days_in_month).contains(&day)
}

fn parse_ascii_number(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0_u32, |number, byte| {
        if byte.is_ascii_digit() {
            Some(number * 10 + u32::from(*byte - b'0'))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::{Path, PathBuf};

    use thala_domain::agent::HarnessKind;
    use thala_domain::digest::Digest;
    use thala_domain::ids::BuildId;
    use thala_domain::intervention::counted_intervention_kinds;
    use thala_domain::measurement::{
        freeze_digest, LaneKind, MeasurementFreezeRecord, PriceRecord, PriceTableRecord,
        RouteVersionKind, StatDefinitionKind, SuspensionClockKind, WallClockPolicyKind,
        TAXONOMY_REVISION,
    };
    use thala_domain::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord};

    #[cfg(unix)]
    use super::{load_control_samples, load_finalize_control_samples};
    use super::{load_price_table, ReportInputError};

    const VALID_TABLE: &str = r#"{
        "revision": "r1",
        "effective_date": "2026-10-01",
        "currency": "USD",
        "entries": [{
            "agent_model": {"harness": "pi", "model": "gemini-4-argon"},
            "input_micros_per_mtok": 1000000,
            "output_micros_per_mtok": 4000000,
            "cache_read_micros_per_mtok": 100000,
            "cache_write_micros_per_mtok": 2000000,
            "per_request_micros": null
        }]
    }"#;

    const REORDERED_VALID_TABLE: &str = r#"{
        "entries": [{
            "per_request_micros": null,
            "cache_write_micros_per_mtok": 2000000,
            "output_micros_per_mtok": 4000000,
            "agent_model": {"model": "gemini-4-argon", "harness": "pi"},
            "cache_read_micros_per_mtok": 100000,
            "input_micros_per_mtok": 1000000
        }],
        "currency": "USD",
        "effective_date": "2026-10-01",
        "revision": "r1"
    }"#;

    fn price_table() -> PriceTableRecord {
        PriceTableRecord {
            revision: "r1".into(),
            effective_date: "2026-10-01".into(),
            currency: "USD".into(),
            entries: vec![PriceRecord {
                agent_model: thala_domain::authorization::AgentModel {
                    harness: "pi".into(),
                    model: "gemini-4-argon".into(),
                },
                input_micros_per_mtok: 1_000_000,
                output_micros_per_mtok: 4_000_000,
                cache_read_micros_per_mtok: 100_000,
                cache_write_micros_per_mtok: 2_000_000,
                per_request_micros: None,
            }],
        }
    }

    fn freeze_with_price_table_digest(price_table_digest: Digest) -> MeasurementFreezeRecord {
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
            regression_window_secs: 604_800,
            parallel_window_secs: 1_800,
            parallel_min_active_claims: 3,
            parallel_gap_tolerance_secs: 300,
            price_table_digest,
            control_group_schema_revision: "m5-control-1".into(),
            size_rule_revision: "m5-size-1".into(),
            route_version: RouteVersionKind::Full,
            tier_set_revision: "m5-owner-tier-draft".into(),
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
        freeze.freeze_digest = freeze_digest(&freeze);
        freeze
    }

    fn write_input(directory: &Path, name: &str, contents: &[u8]) -> PathBuf {
        let path = directory.join(name);
        fs::write(&path, contents).expect("write isolated fixture input");
        path
    }

    fn write_table(directory: &Path, name: &str, table: &PriceTableRecord) -> PathBuf {
        write_input(
            directory,
            name,
            &serde_json::to_vec(table).expect("serialize fixture table"),
        )
    }

    fn assert_invalid_table(directory: &Path, name: &str, table: &PriceTableRecord) {
        let freeze = freeze_with_price_table_digest(Digest::of(table));
        let path = write_table(directory, name, table);
        assert_eq!(
            load_price_table(&path, &freeze),
            Err(ReportInputError::InvalidShape),
            "{name}"
        );
    }

    fn zero_price_table(harness: &str) -> PriceTableRecord {
        let mut table = price_table();
        let entry = &mut table.entries[0];
        entry.agent_model.harness = harness.into();
        entry.agent_model.model = "gate".into();
        entry.input_micros_per_mtok = 0;
        entry.output_micros_per_mtok = 0;
        entry.cache_read_micros_per_mtok = 0;
        entry.cache_write_micros_per_mtok = 0;
        entry.per_request_micros = Some(0);
        table
    }

    #[test]
    fn m5_r28_local_zero_price_row_is_accepted() {
        let directory = tempfile::tempdir().unwrap();
        for per_request in [None, Some(0)] {
            let mut table = zero_price_table("local");
            table.entries[0].per_request_micros = per_request;
            // Exercise the same mixed local/provider table consumed by finalize.
            table.entries.extend(price_table().entries);
            let freeze = freeze_with_price_table_digest(Digest::of(&table));
            let path = write_table(directory.path(), "local-zero.json", &table);
            assert_eq!(load_price_table(&path, &freeze), Ok(table));
        }
    }

    #[test]
    fn m5_r28_provider_zero_price_row_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        for harness in ["claude", "pi", "copilot", "codex", "agy", "Local", "local "] {
            for per_request in [None, Some(0)] {
                let mut table = zero_price_table(harness);
                table.entries[0].per_request_micros = per_request;
                assert_invalid_table(directory.path(), "provider-zero.json", &table);
            }
        }
    }

    #[test]
    fn m5_r28_duplicate_local_zero_price_row_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let mut table = zero_price_table("local");
        table.entries.push(table.entries[0].clone());
        assert_invalid_table(directory.path(), "duplicate-local-zero.json", &table);
    }

    /// F-BM1: malformed tables are refused, while equivalent JSON field orders share the frozen digest.
    #[test]
    fn x7_price_table_schema_and_digest() {
        let directory = tempfile::tempdir().expect("isolated fixture directory");
        let valid_freeze = freeze_with_price_table_digest(Digest::of(&price_table()));

        let mut missing_currency: serde_json::Value =
            serde_json::from_str(VALID_TABLE).expect("valid table JSON");
        missing_currency
            .as_object_mut()
            .expect("top-level table object")
            .remove("currency");
        let missing_currency = write_input(
            directory.path(),
            "missing-currency.json",
            &serde_json::to_vec(&missing_currency).expect("serialize malformed table"),
        );
        let error = load_price_table(&missing_currency, &valid_freeze).unwrap_err();
        assert_eq!(error, ReportInputError::Parse);
        assert!(!error
            .to_string()
            .contains(directory.path().to_str().expect("fixture path is UTF-8")));

        let mut duplicate_model = price_table();
        let duplicate_entry = duplicate_model.entries[0].clone();
        duplicate_model.entries.push(duplicate_entry);
        assert_invalid_table(directory.path(), "duplicate-model.json", &duplicate_model);

        let mut invalid_revision = price_table();
        invalid_revision.revision = "  ".into();
        let invalid_date = {
            let mut table = price_table();
            table.effective_date = "2026-02-29".into();
            table
        };
        let invalid_currency = {
            let mut table = price_table();
            table.currency = "usd".into();
            table
        };
        let empty_entries = {
            let mut table = price_table();
            table.entries.clear();
            table
        };
        let zero_pricing = {
            let mut table = price_table();
            table.entries[0].input_micros_per_mtok = 0;
            table.entries[0].output_micros_per_mtok = 0;
            table.entries[0].cache_read_micros_per_mtok = 0;
            table.entries[0].cache_write_micros_per_mtok = 0;
            table.entries[0].per_request_micros = Some(0);
            table
        };
        for (name, table) in [
            ("invalid-revision", invalid_revision),
            ("invalid-date", invalid_date),
            ("invalid-currency", invalid_currency),
            ("empty-entries", empty_entries),
            ("zero-pricing", zero_pricing),
        ] {
            assert_invalid_table(directory.path(), name, &table);
        }

        let first = write_input(directory.path(), "valid-a.json", VALID_TABLE.as_bytes());
        let reordered = write_input(
            directory.path(),
            "valid-b.json",
            REORDERED_VALID_TABLE.as_bytes(),
        );
        let first = load_price_table(&first, &valid_freeze).expect("load valid frozen price table");
        let reordered = load_price_table(&reordered, &valid_freeze)
            .expect("load equivalent table with reordered JSON fields");
        assert_eq!(Digest::of(&first), Digest::of(&reordered));
        assert_eq!(Digest::of(&first), valid_freeze.price_table_digest);
    }

    /// F-BM2: a table whose content differs from the frozen digest cannot be used for reporting.
    #[test]
    fn x7_normalized_cost_uses_frozen_price_table_digest() {
        let directory = tempfile::tempdir().expect("isolated fixture directory");
        let table_a = price_table();
        let freeze = freeze_with_price_table_digest(Digest::of(&table_a));

        let mut table_b = table_a.clone();
        table_b.entries[0].output_micros_per_mtok += 1;
        let table_b_path = write_table(directory.path(), "table-b.json", &table_b);
        assert_eq!(
            load_price_table(&table_b_path, &freeze),
            Err(ReportInputError::Refused("price_table_digest"))
        );

        let table_a_path = write_table(directory.path(), "table-a.json", &table_a);
        assert_eq!(
            load_price_table(&table_a_path, &freeze).expect("load frozen table A"),
            table_a
        );
    }

    /// F-BM5: the external schema must describe every serialized control sample field.
    #[cfg(unix)]
    #[test]
    fn x7_control_sample_schema_matches_record() {
        let sample: thala_domain::measurement::ControlSampleRecord =
            serde_json::from_value(control_sample_json()).expect("control sample contract");
        let mut sample = sample;
        sample.review = Some(
            serde_json::from_value(serde_json::json!({
                "candidate_commit":"a".repeat(40),"reviewed_commit":"a".repeat(40),
                "raw_usage_digest":"b".repeat(64),"usage_source":"harness_events",
                "started_unix":1,"finished_unix":2,"input_tokens":1,"output_tokens":1,
                "cache_read_tokens":0,"cache_write_tokens":0,"requests":1
            }))
            .unwrap(),
        );
        let schema: serde_json::Value = serde_json::from_slice(
            &fs::read(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../docs/m5-control-group.schema.json"),
            )
            .expect("control sample schema exists"),
        )
        .expect("valid JSON schema");
        let serialized = serde_json::to_value(sample).unwrap();
        assert_eq!(
            schema["properties"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<BTreeSet<_>>(),
            serialized
                .as_object()
                .unwrap()
                .keys()
                .collect::<BTreeSet<_>>()
        );
        assert_eq!(
            schema["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        assert!(schema["$id"].as_str().unwrap().contains("m5-control-2"));
        assert_eq!(schema["additionalProperties"], false);
    }

    #[cfg(unix)]
    fn control_sample_json() -> serde_json::Value {
        serde_json::json!({
            "pair": {"repo": "owner/repo", "issue": "9"},
            "arm": "direct_subagent",
            "agent_model": {"harness": "pi", "model": "gemini-4-argon"},
            "reviewer": {"harness": "claude", "model": "sonnet"},
            "usage_source": "harness_events",
            "raw_usage_digest": "a".repeat(64),
            "size_bucket": "small", "harness_version": "1.3.0",
            "image_id": "rc", "base_commit": "a".repeat(40),
            "started_unix": 100, "finished_unix": 200,
            "input_tokens": 1000, "output_tokens": 2000,
            "cache_read_tokens": 3000, "cache_write_tokens": 4000,
            "requests": 1, "first_review_passed": true, "mergeable": true,
            "integration_gate_passed": true, "scratch_merged": true,
            "regression_found": false, "rework_rounds": 0,
            "interventions": 0, "load_avg_start_milli": 500, "notes": "fixture"
        })
    }

    #[cfg(unix)]
    fn control_fixture() -> (
        tempfile::TempDir,
        PathBuf,
        MeasurementFreezeRecord,
        PriceTableRecord,
    ) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("control-group");
        fs::create_dir(&dir).unwrap();
        let issues: Vec<thala_domain::measurement::RegisteredIssueRecord> =
            serde_json::from_value(serde_json::json!([{
                "issue": {"repo": "owner/repo", "issue": "9"},
                "title": "cli", "created_date": "2026-10-01", "base_commit": "a".repeat(40),
                "reproduction": "reproduced at base"
            }, {
                "issue": {"repo": "owner/repo", "issue": "7"},
                "title": "ctl", "created_date": "2026-10-01", "base_commit": "a".repeat(40),
                "reproduction": "reproduced at base"
            }]))
            .unwrap();
        fs::write(
            root.path().join("issues.json"),
            serde_json::to_vec(&issues).unwrap(),
        )
        .unwrap();
        let table = price_table();
        let mut freeze = freeze_with_price_table_digest(Digest::of(&table));
        freeze.issue_registry_digest = Digest::of(&issues);
        freeze.freeze_digest = freeze_digest(&freeze);
        (root, dir, freeze, table)
    }

    /// F-BM5: missing/extra fields must fail, and control costs must use the frozen Thala table.
    #[cfg(unix)]
    #[test]
    fn control_cost_includes_reviewer_model() {
        let (_root, dir, freeze, table) = control_fixture();
        let mut sample = control_sample_json();
        write_input(&dir, "pair.json", &serde_json::to_vec(&sample).unwrap());
        let builder = load_control_samples(&dir, &freeze, Some(&table), &[]).unwrap()[0]
            .1
            .micros;
        sample["reviewer"] = sample["agent_model"].clone();
        sample["review"] = serde_json::json!({
            "candidate_commit":"a".repeat(40),"reviewed_commit":"a".repeat(40),
            "raw_usage_digest":"b".repeat(64),"usage_source":"harness_events",
            "started_unix":150,"finished_unix":180,
            "input_tokens":1000000,"output_tokens":1000000,"cache_read_tokens":0,"cache_write_tokens":0,"requests":1
        });
        write_input(&dir, "pair.json", &serde_json::to_vec(&sample).unwrap());
        let reviewed = load_control_samples(&dir, &freeze, Some(&table), &[]).unwrap()[0]
            .1
            .micros;
        assert!(reviewed > builder);
        sample["reviewer"]["model"] = serde_json::json!("unpriced-reviewer");
        write_input(&dir, "pair.json", &serde_json::to_vec(&sample).unwrap());
        assert_eq!(
            load_control_samples(&dir, &freeze, Some(&table), &[]).unwrap()[0]
                .1
                .unpriced_jobs,
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn x7_control_sample_schema_validates_and_costs_with_same_table() {
        use thala_domain::budget::{UsageRecord, UsageSourceKind};
        use thala_domain::ids::JobId;
        use thala_domain::job::JobRef;
        use thala_domain::measurement::normalized_cost;

        let (_root, dir, freeze, table) = control_fixture();
        let mut sample = control_sample_json();
        for (key, value) in [
            ("scratch_merged", None),
            ("extra", Some(serde_json::json!(true))),
        ] {
            let mut malformed = sample.clone();
            match value {
                Some(value) => {
                    malformed[key] = value;
                }
                None => {
                    malformed.as_object_mut().unwrap().remove(key);
                }
            }
            write_input(
                &dir,
                "sample.json",
                &serde_json::to_vec(&malformed).unwrap(),
            );
            assert_eq!(
                load_control_samples(&dir, &freeze, Some(&table), &[]),
                Err(ReportInputError::Parse)
            );
        }

        sample["control_issue"] = serde_json::json!(15);
        write_input(&dir, "sample.json", &serde_json::to_vec(&sample).unwrap());
        let loaded = load_control_samples(&dir, &freeze, Some(&table), &[]).unwrap();
        assert_eq!(loaded.len(), 1);
        let (record, cost) = &loaded[0];
        assert_eq!(serde_json::to_value(record).unwrap()["control_issue"], 15);
        assert_eq!(cost.micros, 17_300);
        assert_eq!(cost.unpriced_jobs, 0);
        let thala_usage = UsageRecord {
            job: JobRef {
                job: JobId::from("thala-job"),
                attempt: 1,
            },
            agent_model: record.agent_model.clone(),
            source: UsageSourceKind::HarnessEvents,
            input_tokens: 1000,
            output_tokens: 2000,
            cache_read_tokens: 3000,
            cache_write_tokens: 4000,
            cost_micros: None,
        };
        assert_eq!(*cost, normalized_cost(&[thala_usage], &[], &table));

        sample["agent_model"]["model"] = serde_json::json!("unknown");
        write_input(&dir, "sample.json", &serde_json::to_vec(&sample).unwrap());
        let loaded = load_control_samples(&dir, &freeze, Some(&table), &[]).unwrap();
        assert_eq!(loaded[0].1.micros, 0);
        assert_eq!(loaded[0].1.unpriced_jobs, 1);
    }

    /// Review2: cohort reports must keep valid control samples when pricing was not requested.
    #[cfg(unix)]
    #[test]
    fn x7_control_sample_without_price_table_remains_loaded_and_unpriced() {
        let (_root, dir, freeze, _table) = control_fixture();
        write_input(
            &dir,
            "sample.json",
            &serde_json::to_vec(&control_sample_json()).unwrap(),
        );

        let loaded = load_control_samples(&dir, &freeze, None, &[])
            .expect("unpriced report still loads control samples");

        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].1.micros, 0);
        assert_eq!(loaded[0].1.estimated_jobs, 0);
        assert_eq!(loaded[0].1.unpriced_jobs, 1);
    }

    /// Review2: an invalid finalize input is deferred to the finalize lock as a missing-sample blocker.
    #[cfg(unix)]
    #[test]
    fn x7_finalize_control_input_failure_is_deferred_to_lock() {
        let (_root, dir, freeze, table) = control_fixture();
        write_input(&dir, "sample.json", b"not-json");

        let loaded = load_finalize_control_samples(&dir, &freeze, Some(&table), &[]);

        assert!(loaded.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn x7_control_sample_requires_frozen_inputs_and_registered_direct_arm() {
        let (root, dir, mut freeze, table) = control_fixture();
        let sample = control_sample_json();
        write_input(&dir, "sample.json", &serde_json::to_vec(&sample).unwrap());
        freeze.control_group_schema_revision = "m5-control-2".into();
        assert!(load_control_samples(&dir, &freeze, Some(&table), &[]).is_err());
        freeze.control_group_schema_revision = "m5-control-1".into();
        let mut other_table = table.clone();
        other_table.entries[0].output_micros_per_mtok *= 2;
        assert!(load_control_samples(&dir, &freeze, Some(&other_table), &[]).is_err());
        for (field, value) in [
            ("arm", serde_json::json!("thala")),
            (
                "pair",
                serde_json::json!({"repo": "owner/repo", "issue": "99"}),
            ),
        ] {
            let mut invalid = sample.clone();
            invalid[field] = value;
            write_input(&dir, "sample.json", &serde_json::to_vec(&invalid).unwrap());
            assert!(load_control_samples(&dir, &freeze, Some(&table), &[]).is_err());
        }
        write_input(&dir, "sample.json", &serde_json::to_vec(&sample).unwrap());
        let loaded = load_control_samples(&dir, &freeze, Some(&table), &[]).unwrap();
        assert_eq!(
            serde_json::to_value(&loaded[0].0).unwrap()["control_issue"],
            serde_json::Value::Null
        );
        fs::write(root.path().join("issues.json"), b"[]").unwrap();
        assert_eq!(
            load_control_samples(&dir, &freeze, Some(&table), &[]),
            Err(ReportInputError::Refused("issue_registry_digest"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn x7_control_sample_reads_sorted_json_files_without_recursion_or_symlinks() {
        let (root, dir, freeze, table) = control_fixture();
        let sample = control_sample_json();
        let mut later = sample.clone();
        later["pair"]["issue"] = serde_json::json!("7");
        write_input(&dir, "z.json", &serde_json::to_vec(&later).unwrap());
        write_input(&dir, "a.json", &serde_json::to_vec(&sample).unwrap());
        write_input(&dir, "ignored.txt", b"invalid");
        fs::create_dir(dir.join("raw")).unwrap();
        write_input(&dir.join("raw"), "events.json", b"invalid");
        fs::create_dir(dir.join("directory.json")).unwrap();
        let outside = write_input(root.path(), "outside.json", b"invalid");
        std::os::unix::fs::symlink(outside, dir.join("link.json")).unwrap();
        let loaded = load_control_samples(&dir, &freeze, Some(&table), &[]).unwrap();
        assert_eq!(
            loaded
                .iter()
                .map(|(record, _)| record.pair.issue.as_str())
                .collect::<Vec<_>>(),
            ["9", "7"]
        );
        let linked_dir = root.path().join("linked");
        std::os::unix::fs::symlink(&dir, &linked_dir).unwrap();
        assert!(load_control_samples(&linked_dir, &freeze, Some(&table), &[]).is_err());
    }

    /// F-BM4 input half: an absent/ambiguous profile must remain unpriced for the later finalize lock.
    #[cfg(unix)]
    #[test]
    fn x7_control_sample_unobservable_reserve_cost_and_output() {
        use thala_domain::agent::{ApiEndpointKind, ApiProfileRecord};
        use thala_domain::budget::{BudgetUnitKind, Units};

        let (_root, dir, freeze, table) = control_fixture();
        let mut sample = control_sample_json();
        sample["usage_source"] = serde_json::json!("unobservable");
        write_input(&dir, "sample.json", &serde_json::to_vec(&sample).unwrap());
        let profile = ApiProfileRecord {
            profile: "vertex".into(),
            endpoint: ApiEndpointKind::GoogleVertex,
            base_url: "https://example.invalid".into(),
            models: vec!["gemini-4-argon".into()],
            key_file: "vertex.json".into(),
            unit_kind: BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(32),
            budget_version: 1,
            provider_env: BTreeMap::new(),
        };
        let loaded =
            load_control_samples(&dir, &freeze, Some(&table), std::slice::from_ref(&profile))
                .unwrap();
        assert_eq!(loaded[0].1.micros, 128_000);
        assert_eq!(loaded[0].1.estimated_jobs, 1);
        assert_eq!(loaded[0].1.unpriced_jobs, 0);
        let output = serde_json::to_value(&loaded[0].0).unwrap();
        let note = output["notes"].as_str().unwrap();
        assert!(note.starts_with("fixture\n"));
        assert!(note.contains("reserve_units_per_job=32"));
        assert!(note.contains("profile=vertex"));
        assert!(!note.contains("vertex.json"));
        assert!(!note.contains("https://"));
        for profiles in [vec![], vec![profile.clone(), profile]] {
            let loaded = load_control_samples(&dir, &freeze, Some(&table), &profiles).unwrap();
            assert_eq!(loaded[0].1.unpriced_jobs, 1);
            assert_eq!(loaded[0].1.micros, 0);
            assert_eq!(loaded[0].1.estimated_jobs, 0);
            assert_eq!(loaded[0].0.notes, "fixture");
        }
    }
}
