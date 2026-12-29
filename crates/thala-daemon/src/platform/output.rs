use super::child_exit_waiter;
use std::convert::Infallible;
use std::io;
use std::process::{Child, ExitStatus};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

// 讀取執行緒結束（包括 panic）就釋放自己的 sender。兩端都結束才喚醒等待者。
pub fn pipe_reader<T: Send + 'static>(
    pending: Sender<Infallible>,
    read: impl FnOnce() -> T + Send + 'static,
) -> std::thread::JoinHandle<T> {
    std::thread::spawn(move || {
        let _pending = pending;
        read()
    })
}

pub fn wait_for_output(
    child: &mut Child,
    timeout: Duration,
    interval: Duration,
    done: Receiver<Infallible>,
) -> io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + timeout;
    let wait = child_exit_waiter(child);
    loop {
        if let Some(status) = child.try_wait()? {
            // 後代可能仍持有管線。沿用同一期限，不輪詢已就緒的 pidfd。
            let remaining = deadline.saturating_duration_since(Instant::now());
            if done.recv_timeout(remaining) == Err(RecvTimeoutError::Disconnected) {
                return Ok(Some(status));
            }
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        wait(interval);
    }
    reap_descendants(child);
    Ok(None)
}

fn reap_descendants(child: &std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id();
        let _ = std::process::Command::new("/bin/kill")
            .args(["-s", "KILL", "--", &format!("-{pid}")])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .or_else(|_| {
                std::process::Command::new("kill")
                    .args(["-s", "KILL", "--", &format!("-{pid}")])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
            });
    }
    #[cfg(windows)]
    {
        let pid = child.id();
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}
