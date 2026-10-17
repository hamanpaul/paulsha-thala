use std::path::PathBuf;
use std::process::ExitCode;

use thala_daemon::config::load_config;
use thala_domain::job::JobIsolation;
use thala_domain::release::VolumeSetKey;

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--build-info") {
        print_build_info();
        return ExitCode::SUCCESS;
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("thala-core failed: {error}");
            ExitCode::FAILURE
        }
    }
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
    let arguments = parse_args()?;
    arm_core_crash_point_from_environment();
    #[cfg(feature = "test-support")]
    arm_core_pause_from_environment()?;
    let (config_path, isolation, runtime_instance_id) = match arguments {
        CoreArguments::Init { config_path, key } => {
            let config = load_config(config_path)?;
            config.validate()?;
            return thala_daemon::db::initialize(&config, &key);
        }
        CoreArguments::Run {
            config_path,
            isolation,
            runtime_instance_id,
        } => (config_path, isolation, runtime_instance_id),
    };
    let config = load_config(config_path)?;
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
        "core_init_before_commit" => Some(C::CoreInitBeforeCommit),
        _ => None,
    }
}

enum CoreArguments {
    Init {
        config_path: PathBuf,
        key: VolumeSetKey,
    },
    Run {
        config_path: PathBuf,
        isolation: String,
        runtime_instance_id: String,
    },
}

fn parse_args() -> std::io::Result<CoreArguments> {
    parse_args_from(
        std::env::args().skip(1),
        std::env::var_os("THALA_CONFIG").map(PathBuf::from),
    )
}

fn parse_args_from(
    arguments: impl IntoIterator<Item = String>,
    config_from_environment: Option<PathBuf>,
) -> std::io::Result<CoreArguments> {
    let mut args = arguments.into_iter();
    let mut config = None;
    let mut isolation = None;
    let mut runtime_instance = None;
    let mut initialize = false;
    let mut volume_set_key = None;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--init" => initialize = true,
            "--config" | "--isolation" | "--runtime-instance" | "--volume-set-key" => {
                let value = args
                    .next()
                    .ok_or_else(|| invalid_input(format!("missing value after {argument}")))?;
                match argument.as_str() {
                    "--config" => config = Some(PathBuf::from(value)),
                    "--isolation" => isolation = Some(value),
                    "--runtime-instance" => runtime_instance = Some(value),
                    "--volume-set-key" => volume_set_key = Some(value),
                    _ => unreachable!(),
                }
            }
            _ => return Err(invalid_input(format!("unknown argument {argument:?}"))),
        }
    }
    let config = config
        .or(config_from_environment)
        .ok_or_else(|| invalid_input("--config or THALA_CONFIG is required"))?;
    if initialize {
        if isolation.is_some() || runtime_instance.is_some() {
            return Err(invalid_input(
                "--init cannot be combined with --isolation or --runtime-instance",
            ));
        }
        let key = volume_set_key
            .ok_or_else(|| invalid_input("--volume-set-key is required with --init"))?;
        if key.len() != 32
            || !key
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(invalid_input(
                "--volume-set-key must be 32 lowercase hexadecimal characters",
            ));
        }
        return Ok(CoreArguments::Init {
            config_path: config,
            key: VolumeSetKey(key),
        });
    }
    if volume_set_key.is_some() {
        return Err(invalid_input("--volume-set-key requires --init"));
    }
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
    Ok(CoreArguments::Run {
        config_path: config,
        isolation,
        runtime_instance_id: runtime_instance,
    })
}

fn invalid_input(message: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message.into())
}

#[cfg(test)]
mod tests {
    use super::{parse_args_from, parse_core_crash_point, CoreArguments};
    use std::path::Path;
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

    #[test]
    fn wp4a2_core_init_accepts_volume_set_key() {
        assert_eq!(
            parse_core_crash_point("core_init_before_commit"),
            Some(CrashPoint::CoreInitBeforeCommit)
        );
    }

    #[test]
    fn s17c_2_thala_core_accepts_atomic_init_arguments() {
        let parsed = parse_args_from(
            [
                "--config".to_owned(),
                "daemon.json".to_owned(),
                "--init".to_owned(),
                "--volume-set-key".to_owned(),
                "00112233445566778899aabbccddeeff".to_owned(),
            ],
            None,
        )
        .unwrap();
        assert!(matches!(
            parsed,
            CoreArguments::Init { config_path, key }
                if config_path.as_path() == Path::new("daemon.json")
                    && key.0 == "00112233445566778899aabbccddeeff"
        ));
        assert!(parse_args_from(
            [
                "--init".to_owned(),
                "--config".to_owned(),
                "daemon.json".to_owned()
            ],
            None,
        )
        .is_err());
    }
}
