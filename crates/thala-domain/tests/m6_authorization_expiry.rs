use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};

#[test]
fn authorization_expiry_json_shape() {
    let expiry = AuthorizationExpiryRecord {
        expires_at_unix: 1800000000,
        restore: AuthorizationRestoreKind::Version(1),
    };
    assert_eq!(
        serde_json::to_string(&expiry).unwrap(),
        r#"{"expires_at_unix":1800000000,"restore":{"version":1}}"#
    );
}

use thala_domain::authorization::{AgentModel, Authorization};
use thala_domain::budget::Units;
use thala_domain::child_claim::{
    authorization_within, derive_child_authorization, rederive_child_authorization,
    ChildClaimAllowanceRecord,
};
use thala_domain::ids::DomainError;
use thala_testkit::builders::ClaimFactsBuilder;

fn auth() -> Authorization {
    ClaimFactsBuilder::new("expiry").build().authorization
}
fn expiry(time: u64, restore: AuthorizationRestoreKind) -> Option<AuthorizationExpiryRecord> {
    Some(AuthorizationExpiryRecord {
        expires_at_unix: time,
        restore,
    })
}

#[test]
fn expiry_validation_and_json() {
    let mut a = auth();
    a.version = 3;
    let baseline = a.content_digest();
    for restore in [
        AuthorizationRestoreKind::Version(1),
        AuthorizationRestoreKind::Version(2),
        AuthorizationRestoreKind::WithParent,
    ] {
        a.expiry = expiry(100, restore);
        assert_eq!(a.validate(), Ok(()));
        let text = serde_json::to_string(&a).unwrap();
        assert_eq!(serde_json::from_str::<Authorization>(&text).unwrap(), a);
        assert_ne!(a.content_digest(), baseline);
    }
    for restore in [
        AuthorizationRestoreKind::Version(0),
        AuthorizationRestoreKind::Version(3),
        AuthorizationRestoreKind::Version(4),
    ] {
        a.expiry = expiry(100, restore);
        assert_eq!(a.validate(), Err(DomainError::AuthorizationExpiryInvalid));
    }
    a.expiry = expiry(0, AuthorizationRestoreKind::WithParent);
    assert_eq!(a.validate(), Err(DomainError::AuthorizationExpiryInvalid));
    a.allowed_agent_models = vec![
        AgentModel {
            harness: "a".into(),
            model: "b".into()
        };
        2
    ];
    assert_eq!(a.validate(), Err(DomainError::DuplicateAgentModel));
    for bad in [
        r#"{"expires_at_unix":1}"#,
        r#"{"restore":"with_parent"}"#,
        r#"{"expires_at_unix":1,"restore":null}"#,
        r#"{"expires_at_unix":-1,"restore":"with_parent"}"#,
        r#"{"expires_at_unix":1,"restore":"with_parent","extra":1}"#,
        r#"{"expires_at_unix":1,"restore":"unknown"}"#,
    ] {
        assert!(
            serde_json::from_str::<AuthorizationExpiryRecord>(bad).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn child_expiry_tracks_parent_and_never_widens_models() {
    let mut parent = auth();
    parent.version = 3;
    parent.child_claim_allowance = Some(ChildClaimAllowanceRecord {
        allowed_children: Default::default(),
        budget_units_per_child: Units(1),
        total_budget_units: Units(2),
        max_children: 2,
    });
    parent.allowed_agent_models = vec![AgentModel {
        harness: "a".into(),
        model: "a".into(),
    }];
    let old_child = derive_child_authorization(&parent).unwrap();
    parent.allowed_agent_models.push(AgentModel {
        harness: "b".into(),
        model: "b".into(),
    });
    parent.expiry = expiry(100, AuthorizationRestoreKind::Version(2));
    let child = derive_child_authorization(&parent).unwrap();
    assert_eq!(
        child.expiry,
        expiry(100, AuthorizationRestoreKind::WithParent)
    );
    assert_eq!(child.validate(), Ok(()));
    assert!(authorization_within(&child, &parent));
    for bad in [
        None,
        expiry(99, AuthorizationRestoreKind::WithParent),
        expiry(101, AuthorizationRestoreKind::WithParent),
        expiry(100, AuthorizationRestoreKind::Version(2)),
    ] {
        let mut altered = child.clone();
        altered.expiry = bad;
        assert!(!authorization_within(&altered, &parent));
    }
    let mut old_child = rederive_child_authorization(&parent, &old_child);
    assert_eq!(old_child.allowed_agent_models.len(), 1);
    assert_eq!(child.allowed_agent_models.len(), 2);
    for t in [200, 50] {
        parent.expiry = expiry(t, AuthorizationRestoreKind::Version(2));
        old_child = rederive_child_authorization(&parent, &old_child);
        assert_eq!(
            old_child.expiry,
            expiry(t, AuthorizationRestoreKind::WithParent)
        );
        assert!(authorization_within(&old_child, &parent));
    }
    parent.expiry = None;
    parent.allowed_agent_models.pop();
    let restored = rederive_child_authorization(&parent, &child);
    assert_eq!(restored.expiry, None);
    assert_eq!(restored.allowed_agent_models.len(), 1);
    assert!(authorization_within(&restored, &parent));
    assert!(!authorization_within(&child, &parent));
}

#[test]
fn legacy_authorization_bytes_and_digests_remain_stable() {
    for (json, digest) in [
        (
            r#"{"version":1,"allowed_agent_models":[],"retry_limit":2,"adversarial_review_limit":8,"allowed_git_operations":[],"api_fallback":"forbidden","auto_adopt_judgment":{},"independence":"none","max_concurrent_jobs_global":1,"max_concurrent_jobs_per_subscription":1,"cancel_running_on_tighten":false,"require_plan_review_on_risk":false,"blocked_ask_after_secs":null}"#,
            "600dab0c6743e40da1ed4369f5f8711eea8a68940a224a50aba89b8fec7578e7",
        ),
        (
            r#"{"version":1,"allowed_agent_models":[],"retry_limit":2,"adversarial_review_limit":8,"allowed_git_operations":[],"api_fallback":"forbidden","auto_adopt_judgment":{},"independence":"none","max_concurrent_jobs_global":1,"max_concurrent_jobs_per_subscription":1,"cancel_running_on_tighten":false,"require_plan_review_on_risk":false,"blocked_ask_after_secs":null,"same_uid_opt_in":true,"measurement_freeze":"0000000000000000000000000000000000000000000000000000000000000000","child_claim_allowance":{"allowed_children":[],"budget_units_per_child":1,"total_budget_units":2,"max_children":2}}"#,
            "d3d6ea2c6fb4eb227a152ac18ba5f4afa8397305e219d93807e12698e3be58d2",
        ),
    ] {
        let a: Authorization = serde_json::from_str(json).unwrap();
        assert_eq!(a.expiry, None);
        assert_eq!(serde_json::to_string(&a).unwrap(), json);
        assert_eq!(a.content_digest().to_string(), digest);
    }
}

#[test]
fn expiry_changes_digest_for_time_version_and_restore_kind() {
    let mut a = auth();
    a.version = 3;
    let without = a.content_digest();
    let mut digests = vec![without];
    for value in [
        expiry(100, AuthorizationRestoreKind::Version(1)),
        expiry(101, AuthorizationRestoreKind::Version(1)),
        expiry(100, AuthorizationRestoreKind::Version(2)),
        expiry(100, AuthorizationRestoreKind::WithParent),
    ] {
        a.expiry = value;
        let digest = a.content_digest();
        assert!(!digests.contains(&digest));
        digests.push(digest);
    }
    a.version = 1;
    a.expiry = expiry(100, AuthorizationRestoreKind::Version(1));
    assert_eq!(a.validate(), Err(DomainError::AuthorizationExpiryInvalid));
    a.expiry = None;
    assert_eq!(a.validate(), Ok(()));
}
