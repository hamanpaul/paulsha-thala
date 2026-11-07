#![cfg(feature = "test-support")]

#[allow(dead_code)]
#[path = "common/skills.rs"]
mod skills;

use std::io;
use std::process::{ExitStatus, Output};

use skills::retry_text_file_busy;

#[cfg(unix)]
#[test]
fn executable_retry_transient_busy_then_success() {
    let mut attempts = 0;
    let result = retry_text_file_busy(|| {
        attempts += 1;
        if attempts == 1 {
            Err(io::Error::from_raw_os_error(libc::ETXTBSY))
        } else {
            Ok("started")
        }
    });

    assert_eq!(result.unwrap(), "started");
    assert_eq!(attempts, 2);
}

#[cfg(unix)]
#[test]
fn executable_retry_busy_exhausts_after_51_attempts() {
    let mut attempts = 0;
    let error = retry_text_file_busy(|| {
        attempts += 1;
        Err::<(), _>(io::Error::from_raw_os_error(libc::ETXTBSY))
    })
    .unwrap_err();

    assert_eq!(error.raw_os_error(), Some(libc::ETXTBSY));
    assert_eq!(attempts, 51);
}

#[test]
fn executable_retry_other_error_is_not_retried() {
    let mut attempts = 0;
    let error = retry_text_file_busy(|| {
        attempts += 1;
        Err::<(), _>(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "fixture error",
        ))
    })
    .unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(attempts, 1);
}

#[test]
fn executable_retry_nonzero_output_is_not_retried() {
    let mut attempts = 0;
    let output = retry_text_file_busy(|| {
        attempts += 1;
        Ok(nonzero_output())
    })
    .unwrap();

    assert!(!output.status.success());
    assert_eq!(attempts, 1);
}

#[cfg(not(unix))]
#[test]
fn executable_retry_errno_26_is_not_text_file_busy() {
    let mut attempts = 0;
    let error = retry_text_file_busy(|| {
        attempts += 1;
        Err::<(), _>(io::Error::from_raw_os_error(26))
    })
    .unwrap_err();

    assert_eq!(error.raw_os_error(), Some(26));
    assert_eq!(attempts, 1);
}

fn nonzero_output() -> Output {
    #[cfg(unix)]
    let status = {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus::from_raw(1)
    };
    #[cfg(windows)]
    let status = {
        use std::os::windows::process::ExitStatusExt;
        ExitStatus::from_raw(1)
    };

    Output {
        status,
        stdout: Vec::new(),
        stderr: Vec::new(),
    }
}
