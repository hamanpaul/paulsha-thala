#![cfg(feature = "test-support")]

use thala_domain::job::{inspect_outcome, InspectOutcome, ProcessFacts};

#[test]
fn c8_pid_reuse_start_time_mismatch_is_foreign_and_never_signalled() {
    let reused = ProcessFacts {
        readable: true,
        leader_present: true,
        leader_start_time_matches: Some(false),
        nonce_matches: None,
        tree_member_count: Some(1),
    };
    assert_eq!(inspect_outcome(&reused), InspectOutcome::Alive);
    let absent = ProcessFacts {
        tree_member_count: Some(0),
        ..reused
    };
    assert_eq!(inspect_outcome(&absent), InspectOutcome::ForeignProcess);
    let unreadable = ProcessFacts {
        readable: false,
        leader_present: false,
        leader_start_time_matches: None,
        nonce_matches: None,
        tree_member_count: None,
    };
    assert_eq!(inspect_outcome(&unreadable), InspectOutcome::Unreadable);
}

#[test]
fn c8_pid_reuse_nonce_mismatch_is_foreign() {
    let facts = ProcessFacts {
        readable: true,
        leader_present: true,
        leader_start_time_matches: Some(true),
        nonce_matches: Some(false),
        tree_member_count: Some(0),
    };
    assert_eq!(inspect_outcome(&facts), InspectOutcome::ForeignProcess);
}

#[test]
fn c8_pid_reused_tree_nonempty_or_unreadable_never_confirms_exit() {
    let reused_with_members = ProcessFacts {
        readable: true,
        leader_present: true,
        leader_start_time_matches: Some(false),
        nonce_matches: None,
        tree_member_count: Some(1),
    };
    assert_eq!(inspect_outcome(&reused_with_members), InspectOutcome::Alive);
    let unreadable = ProcessFacts {
        readable: false,
        leader_present: false,
        leader_start_time_matches: None,
        nonce_matches: None,
        tree_member_count: None,
    };
    assert_eq!(inspect_outcome(&unreadable), InspectOutcome::Unreadable);
}
