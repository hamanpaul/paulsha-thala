//! Report input parsing and validation for specification §7.

use std::collections::BTreeSet;
use std::fmt::{Display, Formatter};
use std::fs;
use std::path::Path;

use thala_domain::digest::Digest;
use thala_domain::measurement::{MeasurementFreezeRecord, PriceTableRecord};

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
            Self::Read => formatter.write_str("價格表讀取失敗"),
            Self::Parse => formatter.write_str("價格表解析失敗"),
            Self::InvalidShape => formatter.write_str("價格表形狀無效"),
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
            || (entry.input_micros_per_mtok == 0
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
}
