mod common;

use common::{assert_paths, fixture};
use thala_domain::job::{LaunchRecheck, LaunchRefusal};
use thala_testkit::judgment_stub::JudgmentStub;

#[test]
fn s11_launch_recheck() {
    let conditions = [
        (
            LaunchRecheck {
                job_current: false,
                authorization_applies: true,
                agent_model_eligible: true,
                reservation_valid: true,
                pinned_snapshots_present: true,
            },
            LaunchRefusal::JobNotCurrent,
        ),
        (
            LaunchRecheck {
                job_current: true,
                authorization_applies: false,
                agent_model_eligible: true,
                reservation_valid: true,
                pinned_snapshots_present: true,
            },
            LaunchRefusal::AuthorizationDoesNotApply,
        ),
        (
            LaunchRecheck {
                job_current: true,
                authorization_applies: true,
                agent_model_eligible: false,
                reservation_valid: true,
                pinned_snapshots_present: true,
            },
            LaunchRefusal::AgentModelIneligible,
        ),
        (
            LaunchRecheck {
                job_current: true,
                authorization_applies: true,
                agent_model_eligible: true,
                reservation_valid: false,
                pinned_snapshots_present: true,
            },
            LaunchRefusal::ReservationInvalid,
        ),
        (
            LaunchRecheck {
                job_current: true,
                authorization_applies: true,
                agent_model_eligible: true,
                reservation_valid: true,
                pinned_snapshots_present: false,
            },
            LaunchRefusal::PinnedSnapshotMissing,
        ),
    ];

    for (recheck, refusal) in conditions {
        let fixture = fixture();
        let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
        assert!(matches!(
            derivation,
            thala_domain::next_step::Derivation::Continue(_)
        ));
        assert_eq!(recheck.may_launch(), Err(vec![refusal]));
    }
}
