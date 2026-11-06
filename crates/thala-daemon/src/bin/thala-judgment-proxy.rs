//! `thala-judgment-proxy`（規格 §10.6）：容器內 judgment CONNECT 代理。
//!
//! 參數：`--port`、`--allowed-uid`、`--self-uid`、`--max-conn-secs`（皆必填）。
//! 退出碼：2＝用法錯誤或非 Linux；3＝bind 失敗或 listener 自檢不符。

#[cfg(target_os = "linux")]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(thala_daemon::judgment_provider::proxy::run_from_args(&args));
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("用法：thala-judgment-proxy 只支援 Linux（規格 §10.6）");
    std::process::exit(2);
}
