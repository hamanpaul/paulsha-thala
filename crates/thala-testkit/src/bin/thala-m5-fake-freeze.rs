//! `thala-m5-fake-freeze --repo-dir DIR --config FILE --preflight-stamp YYYYMMDDTHHMMSSZ`
//!
//! Test-support generator of the M5 fake J14 bundle (see `thala_testkit::m5_fake_freeze`). Reads
//! the fixture templates as one JSON object on stdin, the image source tree from
//! `THALA_BUILD_SOURCE_TREE` and the loaded tier table from the daemon config's
//! `capability_tiers`; writes `{file name: JSON}` to stdout. Exit 2: usage; 3: the container
//! cannot carry a valid freeze; 4: input could not be read.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use thala_domain::capability::CapabilityTierSetRecord;
use thala_testkit::m5_fake_freeze::fake_freeze_bundle;

const USAGE: &str =
    "usage: thala-m5-fake-freeze --repo-dir DIR --config FILE --preflight-stamp YYYYMMDDTHHMMSSZ";

fn main() -> ExitCode {
    let mut repo_dir = None;
    let mut config = None;
    let mut stamp = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(flag) = args.next() {
        let slot = match flag.to_str() {
            Some("--repo-dir") => &mut repo_dir,
            Some("--config") => &mut config,
            Some("--preflight-stamp") => &mut stamp,
            _ => return fail(2, USAGE),
        };
        match args.next() {
            Some(value) if slot.is_none() => *slot = Some(value),
            _ => return fail(2, USAGE),
        }
    }
    let (Some(repo_dir), Some(config), Some(stamp)) = (repo_dir, config, stamp) else {
        return fail(2, USAGE);
    };
    let Some(stamp) = stamp.to_str() else {
        return fail(2, USAGE);
    };
    let Ok(source_tree) = std::env::var("THALA_BUILD_SOURCE_TREE") else {
        return fail(3, "THALA_BUILD_SOURCE_TREE is not set");
    };

    let Ok(raw_config) = std::fs::read(PathBuf::from(&config)) else {
        return fail(4, "cannot read the daemon config");
    };
    let tiers = serde_json::from_slice::<serde_json::Value>(&raw_config)
        .ok()
        .and_then(|value| value.get("capability_tiers").cloned())
        .and_then(|value| serde_json::from_value::<CapabilityTierSetRecord>(value).ok());
    let Some(tiers) = tiers else {
        return fail(3, "daemon config has no capability_tiers table");
    };
    let mut input = Vec::new();
    if io::stdin().read_to_end(&mut input).is_err() {
        return fail(4, "cannot read the templates from stdin");
    }
    let Ok(templates) = serde_json::from_slice::<serde_json::Value>(&input) else {
        return fail(3, "templates on stdin are not JSON");
    };

    match fake_freeze_bundle(
        &templates,
        &PathBuf::from(repo_dir),
        &source_tree,
        &tiers,
        stamp,
    ) {
        Ok(bundle) => {
            let Ok(text) = serde_json::to_string_pretty(&bundle) else {
                return fail(4, "cannot encode the bundle");
            };
            let mut stdout = io::stdout().lock();
            if writeln!(stdout, "{text}")
                .and_then(|()| stdout.flush())
                .is_err()
            {
                return fail(4, "cannot write the bundle");
            }
            ExitCode::SUCCESS
        }
        Err(reason) => fail(3, &reason),
    }
}

fn fail(code: u8, message: &str) -> ExitCode {
    eprintln!("thala-m5-fake-freeze: {message}");
    ExitCode::from(code)
}
