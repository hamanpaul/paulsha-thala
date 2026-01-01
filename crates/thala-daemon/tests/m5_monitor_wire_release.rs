//! release manifest 的 monitor_wire 必須隨 NextStepView 新欄位提高，
//! 舊 daemon（monitor_wire = 2）不得被判為可熱切。

use std::collections::BTreeSet;
use thala_daemon::release::MONITOR_WIRE;
use thala_domain::digest::Digest;
use thala_domain::ids::BuildId;
use thala_domain::release::ReleaseId;
use thala_domain::release::*;

fn manifest() -> ReleaseManifestRecord {
    ReleaseManifestRecord {
        format_version: 1,
        release: ReleaseId("wire-release".into()),
        source_tree: Some(BuildId(Digest([3; 32]))),
        binary_sha256: Digest([1; 32]),
        schema_version: 5,
        daemon_protocol: 1,
        monitor_wire: MONITOR_WIRE,
        envelope_format: 1,
        terminal_contract: 1,
        stage_contract: 1,
        build_flavor: BuildFlavorKind::Release,
    }
}

fn facts(monitor_wire: u32) -> RuntimeContractFacts {
    RuntimeContractFacts {
        daemon_protocol: 1,
        monitor_wire,
        daemon_schema_min: 5,
        daemon_schema_max: 6,
        db_schema_version: 5,
        running_envelope_formats: BTreeSet::new(),
        running_terminal_contracts: BTreeSet::new(),
        current_stage_contract: 1,
        active_jobs: 0,
        pending_git_operations: 0,
        drain_gate_active: false,
        daemon_build_flavor: BuildFlavorKind::Release,
    }
}

#[test]
fn monitor_wire_was_raised_to_three() {
    assert_eq!(MONITOR_WIRE, 3);
}

#[test]
fn new_release_requires_image_upgrade_for_old_daemon() {
    assert_eq!(
        release_compat(&manifest(), &facts(2)),
        ReleaseCompatVerdict::RequiresImageUpgrade(vec![ReleaseIncompatReason::MonitorWire {
            release: 3,
            daemon: 2,
        }])
    );
}
