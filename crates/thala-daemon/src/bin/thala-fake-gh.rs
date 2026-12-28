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
    // 先組好一整筆記錄，縮短建立檔案到寫入之間的空檔。
    let line = format!("{invocation}\n");
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    log.write_all(line.as_bytes())?;
    print_response(response);
    Ok(())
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
