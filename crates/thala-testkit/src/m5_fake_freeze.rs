//! M5 fake-mode measurement freeze bundle (spec §11.3, §12.4 point 2; WP17 r19 ruling 4(a)).
//!
//! `thala trial freeze install` binds a freeze to the running build: the RC build-id, the image
//! source tree, the managed repo branch tips and the loaded tier table. A static fixture cannot
//! carry those, so the ci-test image ships `thala-m5-fake-freeze`, which fills the dynamic fields
//! of the fixture templates from the container it runs in and recomputes every digest with the
//! domain functions. Release images never contain it.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};
use thala_domain::capability::CapabilityTierSetRecord;
use thala_domain::digest::Digest;
use thala_domain::ids::{BuildId, NonEmptyString, TreeId};
use thala_domain::intervention::counted_intervention_kinds;
use thala_domain::measurement::{
    freeze_digest, CohortItemKey, MeasurementFreezeRecord, OwnerSignoffRecord, PriceTableRecord,
    RegisteredIssueRecord, TAXONOMY_REVISION,
};
use thala_domain::trial::{evaluate_readiness, ReadinessCheckKind, ReadinessOutcomeKind};

/// Generator name written into `fake-bundle.json`; the trial driver's `--fake` mode requires it.
pub const GENERATOR: &str = "thala-m5-fake-freeze";
/// Registered issues in a fake bundle (at least `min_cohort_items + skip_cap`).
pub const MIN_ISSUES: u32 = 12;

/// Every §1.7 readiness item; the fake J13 evidence passes all of them.
const READINESS_ITEMS: [ReadinessCheckKind; 18] = [
    ReadinessCheckKind::RcBuildId,
    ReadinessCheckKind::SchemaVersion,
    ReadinessCheckKind::Credentials,
    ReadinessCheckKind::CopilotState,
    ReadinessCheckKind::HarnessDiscovery,
    ReadinessCheckKind::QuotaSnapshot,
    ReadinessCheckKind::Disk,
    ReadinessCheckKind::Load,
    ReadinessCheckKind::FlakyPrerequisite,
    ReadinessCheckKind::IssueSupply,
    ReadinessCheckKind::ClockSkew,
    ReadinessCheckKind::EgressSampler,
    ReadinessCheckKind::TrialBranch,
    ReadinessCheckKind::HostEgressCapture,
    ReadinessCheckKind::TierCoverage,
    ReadinessCheckKind::CredentialScope,
    ReadinessCheckKind::JudgmentProvider,
    ReadinessCheckKind::FollowUpPolicy,
];

#[cfg(windows)]
const NULL_DEVICE: &str = "NUL";
#[cfg(not(windows))]
const NULL_DEVICE: &str = "/dev/null";

/// Builds the J14 bundle as `{file name: JSON}`.
///
/// `templates` is `{"freeze": MeasurementFreezeRecord, "price_table": PriceTableRecord,
/// "signoffs": [OwnerSignoffRecord]}` (docker/tests/fixtures/m5-fault-gate). The freeze template's
/// `trial_branch` and `inject_branch` must both exist in `repo_dir` at one commit whose tree is
/// `source_tree`; that commit becomes `base_commit`. Filled from the build: `rc_build_id`,
/// `taxonomy_revision`, `counted_kinds`, the tier binding and every digest. Output files:
/// `freeze.json`, `price-table.json`, `issues.json`, `signoffs.json`,
/// `preflight-<preflight_stamp>.json` (ready, build-id = `rc_build_id`) and `fake-bundle.json`.
pub fn fake_freeze_bundle(
    templates: &Value,
    repo_dir: &Path,
    source_tree: &str,
    tiers: &CapabilityTierSetRecord,
    preflight_stamp: &str,
) -> Result<BTreeMap<String, Value>, String> {
    if !is_hex_id(source_tree, &[40, 64]) {
        return Err("THALA_BUILD_SOURCE_TREE is not a Git tree id".into());
    }
    if !is_preflight_stamp(preflight_stamp) {
        return Err("preflight stamp must be YYYYMMDDTHHMMSSZ".into());
    }
    let mut freeze: MeasurementFreezeRecord =
        serde_json::from_value(template(templates, "freeze")?).map_err(invalid("freeze"))?;
    let price: PriceTableRecord = serde_json::from_value(template(templates, "price_table")?)
        .map_err(invalid("price_table"))?;
    let mut signoffs: Vec<OwnerSignoffRecord> =
        serde_json::from_value(template(templates, "signoffs")?).map_err(invalid("signoffs"))?;
    let base = managed_repo_base(
        repo_dir,
        &freeze.trial_branch,
        &freeze.inject_branch,
        source_tree,
    )?;

    let issue_count = MIN_ISSUES.max(freeze.min_cohort_items.saturating_add(freeze.skip_cap));
    let reproduction =
        NonEmptyString::new("fake registered issue; reproducible at the base commit")
            .map_err(|_| "empty reproduction".to_owned())?;
    let issues: Vec<RegisteredIssueRecord> = (1..=issue_count)
        .map(|number| RegisteredIssueRecord {
            issue: CohortItemKey {
                repo: freeze.target_repo.clone(),
                issue: number.to_string(),
            },
            title: format!("fake registered issue {number}"),
            created_date: "2026-10-01".into(),
            base_commit: base.clone(),
            reproduction: reproduction.clone(),
        })
        .collect();

    freeze.rc_build_id = BuildId::of_integration_tree(&TreeId::from(source_tree));
    freeze.base_commit = base;
    freeze.taxonomy_revision = TAXONOMY_REVISION.into();
    freeze.counted_kinds = counted_intervention_kinds();
    freeze.issue_registry_digest = Digest::of(&issues);
    freeze.price_table_digest = Digest::of(&price);
    freeze.tier_set_revision = tiers.revision.clone();
    freeze.tier_set_digest = Digest::of(&tiers.entries);
    let mut input = freeze
        .measurement_input
        .clone()
        .ok_or("fake template requires explicit measurement roles")?;
    input.tier_set = tiers.clone();
    input.validate()?;
    crate::m5_input::attach(&mut freeze, input);
    freeze.freeze_digest = freeze_digest(&freeze);
    signoffs.push(OwnerSignoffRecord {
        signoff_id: "so-f10-routes".into(),
        subject: thala_domain::measurement::SignoffSubjectKind::MeasurementRoutes,
        subject_ref: freeze.freeze_digest.to_string(),
        note: NonEmptyString::new("fake measurement routes").unwrap(),
        signed_date: "2026-11-29".into(),
    });

    let mut preflight = evaluate_readiness(
        READINESS_ITEMS
            .iter()
            .map(|kind| (*kind, ReadinessOutcomeKind::Pass, "fake".to_owned()))
            .collect(),
    );
    if !preflight.ready {
        return Err("fake preflight evidence is not ready".into());
    }
    preflight.build_id = Some(freeze.rc_build_id);
    preflight.freeze_digest = Some(freeze.freeze_digest);

    let encoded = |value: serde_json::Result<Value>| value.map_err(|error| error.to_string());
    Ok(BTreeMap::from([
        (
            "freeze.json".to_owned(),
            encoded(serde_json::to_value(&freeze))?,
        ),
        (
            "price-table.json".to_owned(),
            encoded(serde_json::to_value(&price))?,
        ),
        (
            "issues.json".to_owned(),
            encoded(serde_json::to_value(&issues))?,
        ),
        (
            "signoffs.json".to_owned(),
            encoded(serde_json::to_value(&signoffs))?,
        ),
        (
            format!("preflight-{preflight_stamp}.json"),
            encoded(serde_json::to_value(&preflight))?,
        ),
        (
            "fake-bundle.json".to_owned(),
            json!({"generator": GENERATOR, "freeze_digest": freeze.freeze_digest}),
        ),
    ]))
}

/// Shared tip of the trial and inject branches, checked against the image source tree.
fn managed_repo_base(
    repo_dir: &Path,
    trial_branch: &str,
    inject_branch: &str,
    source_tree: &str,
) -> Result<String, String> {
    let trial = rev_parse(repo_dir, &format!("refs/heads/{trial_branch}"))?;
    let inject = rev_parse(repo_dir, &format!("refs/heads/{inject_branch}"))?;
    if trial != inject {
        return Err(format!(
            "branches {trial_branch} and {inject_branch} must point at one base commit"
        ));
    }
    if !is_hex_id(&trial, &[40]) {
        return Err("base commit is not a 40-hex commit id".into());
    }
    if rev_parse(repo_dir, &format!("{trial}^{{tree}}"))? != source_tree {
        return Err("base commit tree differs from the image source tree".into());
    }
    Ok(trial)
}

fn rev_parse(repo_dir: &Path, name: &str) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(["rev-parse", "--verify", "--quiet", name])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", NULL_DEVICE)
        .output()
        .map_err(|_| "cannot run git".to_owned())?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || text.is_empty() {
        return Err(format!("{name} does not resolve in the managed repo"));
    }
    Ok(text)
}

fn template(templates: &Value, key: &str) -> Result<Value, String> {
    templates
        .get(key)
        .cloned()
        .ok_or_else(|| format!("templates lack {key}"))
}

fn invalid(key: &'static str) -> impl Fn(serde_json::Error) -> String {
    move |error| format!("template {key}: {error}")
}

fn is_hex_id(text: &str, lengths: &[usize]) -> bool {
    lengths.contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `YYYYMMDDTHHMMSSZ`, the J13 evidence file stamp that freeze install selects by name.
fn is_preflight_stamp(stamp: &str) -> bool {
    let bytes = stamp.as_bytes();
    bytes.len() == 16
        && bytes[8] == b'T'
        && bytes[15] == b'Z'
        && bytes[..8]
            .iter()
            .chain(&bytes[9..15])
            .all(u8::is_ascii_digit)
}
