#![cfg(windows)]
// Harness executables resolved for the daemon config are stored in display form on Windows.
// `canonicalize` returns `\\?\` verbatim paths, which differ textually from launch records and
// Cargo output, so the stored value must not carry the prefix (m3 WP6 display-path rule).

use std::collections::BTreeMap;
use std::path::Path;

#[test]
fn resolved_harness_executables_are_stored_without_verbatim_prefix() {
    let tables = thala_daemon::agents::load_harness_command_tables(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness"
    ))
    .unwrap();
    let current = std::env::current_exe().unwrap();
    let environment: BTreeMap<String, String> = tables
        .iter()
        .map(|table| {
            (
                table.executable_env.clone(),
                current.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let resolved =
        thala_daemon::config::resolve_harness_executables(&tables, &environment).unwrap();
    assert_eq!(resolved.len(), tables.len());
    for executable in resolved.values() {
        assert!(
            !executable.starts_with(r"\\?\"),
            "harness executable keeps the verbatim prefix: {executable}"
        );
        assert!(Path::new(executable).is_absolute(), "{executable}");
    }
}
