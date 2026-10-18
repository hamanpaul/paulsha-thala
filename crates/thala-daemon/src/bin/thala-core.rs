use std::path::PathBuf;
use std::process::ExitCode;

use thala_daemon::config::load_config;
use thala_domain::job::JobIsolation;

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--build-info") {
        print_build_info();
        return ExitCode::SUCCESS;
    }
    let code = match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("thala-core failed: {error}");
            ExitCode::FAILURE
        }
    };
    thala_daemon::retention::finish_log_file();
    code
}

#[cfg(feature = "test-support")]
#[used]
static THALA_TEST_SUPPORT_BUILD_MARKER: &[u8; 24] = b"THALA_TEST_SUPPORT_BUILD";

fn print_build_info() {
    let build_flavor = if cfg!(feature = "test-support") {
        "test_support"
    } else {
        "release"
    };
    let source_tree = option_env!("THALA_BUILD_SOURCE_TREE").unwrap_or("unknown");
    #[cfg(feature = "test-support")]
    let info = serde_json::json!({
        "build_flavor": build_flavor,
        "source_tree": source_tree,
        "build_marker": std::str::from_utf8(THALA_TEST_SUPPORT_BUILD_MARKER)
            .expect("build marker is valid UTF-8"),
    });
    #[cfg(not(feature = "test-support"))]
    let info = serde_json::json!({
        "build_flavor": build_flavor,
        "source_tree": source_tree,
    });
    println!("{info}");
}

fn run() -> std::io::Result<()> {
    let (config_path, isolation, runtime_instance_id, log_file) = parse_args()?;
    arm_core_crash_point_from_environment();
    #[cfg(feature = "test-support")]
    arm_core_pause_from_environment()?;
    let config = load_config(config_path)?;
    if let Some(log_file) = log_file {
        thala_daemon::retention::install_log_file(&log_file, config.log_file_max_bytes)?;
    }
    #[cfg(feature = "test-support")]
    let config = {
        let mut config = config;
        if let Some(path) = std::env::var_os("THALA_TEST_CORE_PAUSE_BEFORE_HARVEST") {
            config.inherited_env.insert(
                "THALA_TEST_CORE_PAUSE_BEFORE_HARVEST".into(),
                path.to_string_lossy().into_owned(),
            );
        }
        config
    };
    config.validate()?;
    let isolation = match isolation.as_str() {
        "uid_separated" => JobIsolation::UidSeparated,
        "same_uid_opt_in" => JobIsolation::SameUidOptIn,
        "observe" => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "observe mode does not start Core",
            ));
        }
        _ => unreachable!("parse_args validates isolation mode"),
    };
    thala_daemon::core_loop::run_core(config, runtime_instance_id, isolation)
}

fn arm_core_crash_point_from_environment() {
    let configured =
        std::env::var("THALA_CRASH_POINT").or_else(|_| std::env::var("THALA_TEST_CRASH_AT"));
    let point = configured.ok().and_then(|configured| {
        let name = serde_json::from_str::<String>(&configured).unwrap_or(configured);
        parse_core_crash_point(&name)
    });
    thala_daemon::crash_point::arm(point);
}

#[cfg(feature = "test-support")]
fn arm_core_pause_from_environment() -> std::io::Result<()> {
    let Some(name) = std::env::var_os("THALA_TEST_PAUSE_AT") else {
        return Ok(());
    };
    let point = serde_json::from_value::<thala_daemon::crash_point::CrashPoint>(
        serde_json::Value::String(name.to_string_lossy().into_owned()),
    )
    .map_err(|_| invalid_input("unknown THALA_TEST_PAUSE_AT value"))?;
    let directory = std::env::var_os("THALA_TEST_PAUSE_DIR").ok_or_else(|| {
        invalid_input("THALA_TEST_PAUSE_DIR is required with THALA_TEST_PAUSE_AT")
    })?;
    thala_daemon::crash_point::arm_pause(point, PathBuf::from(directory));
    Ok(())
}

fn parse_core_crash_point(name: &str) -> Option<thala_daemon::crash_point::CrashPoint> {
    use thala_daemon::crash_point::CrashPoint as C;
    match name {
        "core_harvest_before_commit" => Some(C::CoreHarvestBeforeCommit),
        "core_dispatch_after_commit" => Some(C::CoreDispatchAfterCommit),
        "git_after_ref_update_before_result" => Some(C::GitAfterRefUpdateBeforeResult),
        "core_candidate_accepted_before_ref_intent" => {
            Some(C::CoreCandidateAcceptedBeforeRefIntent)
        }
        _ => None,
    }
}

fn parse_args() -> std::io::Result<(PathBuf, String, String, Option<PathBuf>)> {
    let mut args = std::env::args().skip(1);
    let mut config = None;
    let mut isolation = None;
    let mut runtime_instance = None;
    let mut log_file = None;
    while let Some(argument) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| invalid_input(format!("missing value after {argument}")))?;
        match argument.as_str() {
            "--config" => config = Some(PathBuf::from(value)),
            "--isolation" => isolation = Some(value),
            "--runtime-instance" => runtime_instance = Some(value),
            "--log-file" => log_file = Some(PathBuf::from(value)),
            _ => return Err(invalid_input(format!("unknown argument {argument:?}"))),
        }
    }
    let config = config
        .or_else(|| std::env::var_os("THALA_CONFIG").map(PathBuf::from))
        .ok_or_else(|| invalid_input("--config or THALA_CONFIG is required"))?;
    let isolation = isolation.ok_or_else(|| invalid_input("--isolation is required"))?;
    if !matches!(
        isolation.as_str(),
        "uid_separated" | "same_uid_opt_in" | "observe"
    ) {
        return Err(invalid_input("unsupported isolation mode"));
    }
    let runtime_instance = runtime_instance
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid_input("--runtime-instance is required"))?;
    Ok((config, isolation, runtime_instance, log_file))
}

fn invalid_input(message: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message.into())
}

#[cfg(test)]
mod tests {
    use super::parse_core_crash_point;
    use thala_daemon::crash_point::CrashPoint;

    #[test]
    fn wp12b_core_candidate_crash_points_are_accepted() {
        assert_eq!(
            parse_core_crash_point("git_after_ref_update_before_result"),
            Some(CrashPoint::GitAfterRefUpdateBeforeResult)
        );
        assert_eq!(
            parse_core_crash_point("core_candidate_accepted_before_ref_intent"),
            Some(CrashPoint::CoreCandidateAcceptedBeforeRefIntent)
        );
    }
}
