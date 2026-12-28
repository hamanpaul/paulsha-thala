//! Test-support `gh api --include` substitute for offline forge fixtures.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::ExitCode;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    #[serde(default)]
    responses: Vec<Response>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    status: u16,
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    retry_after_secs: Option<u64>,
    #[serde(default)]
    reset_unix: Option<u64>,
    #[serde(default)]
    body: Option<serde_json::Value>,
    #[serde(default)]
    raw_body: Option<String>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("thala-fake-gh: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    let scenario_path = std::env::var_os("THALA_FAKE_GH_SCENARIO").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "THALA_FAKE_GH_SCENARIO is required",
        )
    })?;
    let scenario: Scenario = serde_json::from_slice(&fs::read(scenario_path)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let log_path = std::env::var_os("THALA_FAKE_GH_LOG").ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "THALA_FAKE_GH_LOG is required")
    })?;
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let invocation = serde_json::json!({
        "args": arguments,
        "if_none_match": header_from_args(&arguments, "If-None-Match"),
        "token_present": std::env::var_os("GH_TOKEN").is_some(),
    });
    let index = invocation_count(Path::new(&log_path))?;
    let response = scenario
        .responses
        .get(index)
        .or_else(|| scenario.responses.last())
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "scenario requires responses")
        })?;
    let line = format!("{invocation}\n");
    append_invocation(Path::new(&log_path), line.as_bytes(), index == 0)?;
    print_response(response);
    Ok(())
}

fn append_invocation(path: &Path, line: &[u8], first: bool) -> io::Result<()> {
    // 監控端在檔案出現時就會讀取。先寫好首筆再連結，避免覆蓋其他程序的記錄。
    if first && !path.exists() {
        let pending = path.with_file_name(format!(".thala-fake-gh-{}", std::process::id()));
        if pending != path {
            if let Ok(mut file) = fs::File::create_new(&pending) {
                let written = file.write_all(line);
                drop(file);
                let linked = written.and_then(|_| fs::hard_link(&pending, path));
                let _ = fs::remove_file(pending);
                if linked.is_ok() {
                    return Ok(());
                }
            }
        }
    }
    // 已有記錄或檔案系統不支援硬連結時，沿用附加寫入。
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line)
}

fn invocation_count(log_path: &Path) -> io::Result<usize> {
    let mut log = match fs::File::open(log_path) {
        Ok(file) => BufReader::new(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    let mut count = 0;
    let mut line = String::new();
    while log.read_line(&mut line)? != 0 {
        count += 1;
        line.clear();
    }
    Ok(count)
}

fn header_from_args(arguments: &[String], name: &str) -> Option<String> {
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        if argument == "-H" || argument == "--header" {
            let value = arguments.next()?;
            let (key, value) = value.split_once(':')?;
            if key.trim().eq_ignore_ascii_case(name) {
                return Some(value.trim().to_owned());
            }
        }
    }
    None
}

fn print_response(response: &Response) {
    let phrase = match response.status {
        200 => "OK",
        304 => "Not Modified",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        _ => "Fixture Response",
    };
    print!("HTTP/1.1 {} {phrase}\r\n", response.status);
    if let Some(etag) = &response.etag {
        print!("ETag: {etag}\r\n");
    }
    if let Some(retry_after) = response.retry_after_secs {
        print!("Retry-After: {retry_after}\r\n");
    }
    if let Some(reset) = response.reset_unix {
        print!("X-RateLimit-Reset: {reset}\r\n");
    }
    print!("\r\n");
    if let Some(body) = &response.raw_body {
        print!("{body}");
    } else if let Some(body) = &response.body {
        print!(
            "{}",
            serde_json::to_string(body).expect("fixture response serializes")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::header_from_args;

    #[test]
    fn invocation_index_preserves_empty_lines_and_checks_the_entire_log() {
        let directory = tempfile::tempdir().unwrap();
        let log = directory.path().join("calls");
        assert_eq!(super::invocation_count(&log).unwrap(), 0);
        for text in ["", "\n", "\n{}\n", "{}\r\n{}\r", "一\n二", "{}\n\n{}"] {
            std::fs::write(&log, text).unwrap();
            assert_eq!(super::invocation_count(&log).unwrap(), text.lines().count());
        }
        std::fs::write(&log, b"{}\n{}\n\xff").unwrap();
        assert_eq!(
            super::invocation_count(&log).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn first_invocation_preserves_existing_records_and_unrelated_files() {
        let directory = tempfile::tempdir().unwrap();
        let log = directory.path().join("calls");
        let pending = directory
            .path()
            .join(format!(".thala-fake-gh-{}", std::process::id()));
        super::append_invocation(&log, b"1\n", true).unwrap();
        assert_eq!(std::fs::read(&log).unwrap(), b"1\n");
        assert!(!pending.exists());
        super::append_invocation(&log, b"2\n", true).unwrap();
        assert_eq!(std::fs::read(&log).unwrap(), b"1\n2\n");
        std::fs::remove_file(&log).unwrap();
        std::fs::write(&pending, b"other").unwrap();
        super::append_invocation(&log, b"3\n", true).unwrap();
        assert_eq!(std::fs::read(&log).unwrap(), b"3\n");
        assert_eq!(std::fs::read(&pending).unwrap(), b"other");
    }

    #[test]
    fn gh_header_parser_accepts_the_conditional_request_shape() {
        let arguments = vec![
            "api".into(),
            "--include".into(),
            "-H".into(),
            "If-None-Match: etag-one".into(),
            "rate_limit".into(),
        ];
        assert_eq!(
            header_from_args(&arguments, "if-none-match").as_deref(),
            Some("etag-one")
        );
    }
}
