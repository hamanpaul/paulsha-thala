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
