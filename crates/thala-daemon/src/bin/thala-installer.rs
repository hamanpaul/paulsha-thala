fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--build-info")) {
        print_build_info();
        return;
    }
    #[cfg(unix)]
    let code: u8 = {
        let arguments = std::env::args_os().collect();
        let environment = std::env::vars().collect();
        match std::env::current_dir() {
            Ok(current_dir) => {
                thala_daemon::installer::run_cli(arguments, environment, current_dir)
            }
            Err(error) => {
                eprintln!("FAILED 工作目錄：{error}");
                4
            }
        }
    };
    #[cfg(not(unix))]
    let code: u8 = {
        eprintln!("C9 installer 僅支援 Linux");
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
    #[cfg(all(not(feature = "test-support"), not(feature = "replacement-install")))]
    let info = serde_json::json!({"build_flavor":"release", "source_tree":source_tree});
    #[cfg(all(feature = "replacement-install", not(feature = "test-support")))]
    let info = serde_json::json!({"build_flavor":"replacement_install", "source_tree":source_tree});
    println!("{info}");
}
