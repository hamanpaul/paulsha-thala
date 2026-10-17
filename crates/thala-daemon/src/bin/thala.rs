use std::collections::BTreeMap;

fn main() {
    #[cfg(feature = "test-support")]
    if let Err(error) = thala_daemon::release::arm_pause(
        std::env::var("THALA_TEST_RELEASE_PAUSE").ok(),
        std::env::var_os("THALA_TEST_RELEASE_PAUSE_DIR").map(std::path::PathBuf::from),
    ) {
        eprintln!("{error}");
        std::process::exit(2);
    }
    let mut arguments = std::env::args_os().skip(1);
    let first_argument = arguments.next();
    if first_argument.as_deref() == Some(std::ffi::OsStr::new("--build-info")) {
        print_build_info();
        return;
    }
    let config = std::env::var_os("THALA_CONFIG");
    let environment = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect::<BTreeMap<_, _>>();
    let code = thala_daemon::cli::run(
        first_argument.into_iter().chain(arguments),
        config,
        environment,
    );
    std::process::exit(i32::from(code));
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
