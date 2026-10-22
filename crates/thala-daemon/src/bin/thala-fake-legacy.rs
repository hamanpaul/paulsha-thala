fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--build-info")) {
        print_build_info();
        return;
    }
    #[cfg(all(unix, feature = "test-support"))]
    let code: u8 = match (std::env::current_dir(), std::env::current_exe()) {
        (Ok(current_dir), Ok(executable)) => thala_daemon::installer::run_fake_legacy(
            std::env::args_os().collect(),
            current_dir,
            executable,
        ),
        _ => {
            eprintln!("fake legacy 無法取得路徑");
            4
        }
    };
    #[cfg(not(all(unix, feature = "test-support")))]
    let code: u8 = {
        eprintln!("thala-fake-legacy 需要 Linux test-support build");
        2
    };
    std::process::exit(code.into());
}

#[cfg(feature = "test-support")]
#[used]
static THALA_TEST_SUPPORT_BUILD_MARKER: &[u8; 24] = b"THALA_TEST_SUPPORT_BUILD";

fn print_build_info() {
    let source_tree = option_env!("THALA_BUILD_SOURCE_TREE").unwrap_or("unknown");
    #[cfg(feature = "test-support")]
    let info = serde_json::json!({"build_flavor":"test_support", "source_tree":source_tree,
        "build_marker":std::str::from_utf8(THALA_TEST_SUPPORT_BUILD_MARKER).expect("ASCII build marker")});
    #[cfg(not(feature = "test-support"))]
    let info = serde_json::json!({"build_flavor":"release", "source_tree":source_tree});
    println!("{info}");
}
