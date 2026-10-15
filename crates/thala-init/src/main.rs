//! thala-init：容器內的 PID 1 初始化程式（規格 §5.1）。

#[cfg(any(target_os = "linux", test))]
use std::time::{Duration, Instant};

#[cfg(any(target_os = "linux", test))]
const RESTART_WINDOW: Duration = Duration::from_secs(600);
#[cfg(any(target_os = "linux", test))]
const MAX_RESTARTS_PER_WINDOW: u32 = 10;
#[cfg(target_os = "linux")]
const MAX_DAEMON_STOP: Duration = Duration::from_secs(50);

#[cfg(any(target_os = "linux", test))]
fn restart_delay(completed_restarts: u32) -> Duration {
    let seconds = match completed_restarts {
        0 => 1,
        1 => 2,
        2 => 4,
        3 => 8,
        4 => 16,
        5 => 32,
        _ => 60,
    };
    Duration::from_secs(seconds)
}

#[cfg(any(target_os = "linux", test))]
fn restart_limit_reached(upcoming_restart: u32) -> bool {
    upcoming_restart >= MAX_RESTARTS_PER_WINDOW
}

#[cfg(any(target_os = "linux", test))]
fn restart_count_in_window(restarts: &[Instant], now: Instant) -> u32 {
    restarts
        .iter()
        .filter(|restart| now.saturating_duration_since(**restart) <= RESTART_WINDOW)
        .count() as u32
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{restart_count_in_window, restart_delay, restart_limit_reached, MAX_DAEMON_STOP};
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Write};
    use std::os::unix::fs::OpenOptionsExt;
    use std::process::{Child, Command, ExitStatus};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const INIT_DIR: &str = "/run/thala";
    const DEFAULT_PATH: &str = "/opt/thala/bin:/opt/harness/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
    const DEFAULT_LANG: &str = "C.UTF-8";
    const POLL_INTERVAL: Duration = Duration::from_millis(50);
    static TERMINATION_SIGNALS: AtomicU32 = AtomicU32::new(0);
    static HANGUP_SIGNAL: AtomicBool = AtomicBool::new(false);

    struct HealthState {
        runtime_instance_id: String,
        state: &'static str,
        daemon_starts: u32,
        window_restarts: u32,
        last_exit: Option<String>,
    }

    enum ChildAction {
        Exited(ExitStatus, Duration),
        Reloaded(ExitStatus),
        Terminated,
    }

    enum ChildStop {
        Exited(ExitStatus),
        TimedOut(ExitStatus),
        SecondTermination,
    }

    enum WaitAction {
        Reload,
        Terminate,
    }

    pub fn run() -> io::Result<()> {
        let run_dir = std::path::Path::new(INIT_DIR);
        fs::create_dir_all(run_dir)?;
        let runtime_instance_id = new_runtime_instance_id()?;
        write_atomic(&run_dir.join("instance-id"), runtime_instance_id.as_bytes())?;
        install_signal_handlers()?;

        let mut health = HealthState {
            runtime_instance_id,
            state: "running",
            daemon_starts: 0,
            window_restarts: 0,
            last_exit: None,
        };
        write_health(run_dir, &health)?;
        supervise(run_dir, &mut health)
    }

    fn supervise(run_dir: &std::path::Path, health: &mut HealthState) -> io::Result<()> {
        let mut restart_times = VecDeque::new();
        let mut started_once = false;
        let mut next_delay = Duration::ZERO;

        loop {
            if let Some(action) = take_signal_action() {
                match action {
                    WaitAction::Reload => {
                        reset_after_hangup(run_dir, health, &mut restart_times)?;
                        started_once = false;
                        next_delay = Duration::ZERO;
                    }
                    WaitAction::Terminate => {
                        health.state = "stopping";
                        write_health(run_dir, health)?;
                        return Ok(());
                    }
                }
            }

            if !next_delay.is_zero() {
                health.state = "backoff";
                health.window_restarts =
                    restart_count_in_window(restart_times.make_contiguous(), Instant::now());
                write_health(run_dir, health)?;
                match wait_interruptibly(next_delay) {
                    Some(WaitAction::Terminate) => {
                        health.state = "stopping";
                        write_health(run_dir, health)?;
                        return Ok(());
                    }
                    Some(WaitAction::Reload) => {
                        reset_after_hangup(run_dir, health, &mut restart_times)?;
                        started_once = false;
                        next_delay = Duration::ZERO;
                        continue;
                    }
                    None => {}
                }
            }
            next_delay = Duration::ZERO;

            if started_once {
                let now = Instant::now();
                while restart_times.front().is_some_and(|restart| {
                    now.saturating_duration_since(*restart) > super::RESTART_WINDOW
                }) {
                    restart_times.pop_front();
                }
                restart_times.push_back(now);
                health.window_restarts = restart_times.len() as u32;
            }

            health.state = "running";
            health.daemon_starts = health.daemon_starts.saturating_add(1);
            write_health(run_dir, health)?;

            match spawn_daemon(&health.runtime_instance_id) {
                Ok(mut child) => match wait_for_daemon(&mut child, run_dir, health)? {
                    ChildAction::Exited(status, uptime) => {
                        health.last_exit = Some(exit_description(status));
                        let now = Instant::now();
                        while restart_times.front().is_some_and(|restart| {
                            now.saturating_duration_since(*restart) > super::RESTART_WINDOW
                        }) {
                            restart_times.pop_front();
                        }
                        if uptime >= super::RESTART_WINDOW {
                            restart_times.clear();
                        }
                        health.window_restarts =
                            restart_count_in_window(restart_times.make_contiguous(), now);
                        if restart_limit_reached(health.window_restarts.saturating_add(1)) {
                            health.state = "restarts_exhausted";
                            write_health(run_dir, health)?;
                            match wait_for_reset_or_stop(run_dir, health)? {
                                WaitAction::Reload => {
                                    reset_after_hangup(run_dir, health, &mut restart_times)?;
                                    started_once = false;
                                }
                                WaitAction::Terminate => return Ok(()),
                            }
                        } else {
                            next_delay = restart_delay(restart_times.len() as u32);
                            health.state = "backoff";
                            write_health(run_dir, health)?;
                            started_once = true;
                        }
                    }
                    ChildAction::Reloaded(status) => {
                        health.last_exit = Some(exit_description(status));
                        restart_times.clear();
                        health.window_restarts = 0;
                        health.state = "running";
                        write_health(run_dir, health)?;
                        started_once = false;
                    }
                    ChildAction::Terminated => {
                        health.state = "stopping";
                        write_health(run_dir, health)?;
                        return Ok(());
                    }
                },
                Err(error) => {
                    eprintln!("thala-init: cannot start thala-daemon: {error}");
                    health.last_exit = Some("spawn_failed".into());
                    health.window_restarts =
                        restart_count_in_window(restart_times.make_contiguous(), Instant::now());
                    if restart_limit_reached(health.window_restarts.saturating_add(1)) {
                        health.state = "restarts_exhausted";
                        write_health(run_dir, health)?;
                        match wait_for_reset_or_stop(run_dir, health)? {
                            WaitAction::Reload => {
                                reset_after_hangup(run_dir, health, &mut restart_times)?;
                                started_once = false;
                            }
                            WaitAction::Terminate => return Ok(()),
                        }
                    } else {
                        next_delay = restart_delay(restart_times.len() as u32);
                        health.state = "backoff";
                        write_health(run_dir, health)?;
                        started_once = true;
                    }
                }
            }
        }
    }

    fn spawn_daemon(runtime_instance_id: &str) -> io::Result<Child> {
        let path = std::env::var_os("PATH").unwrap_or_else(|| OsString::from(DEFAULT_PATH));
        let lang = std::env::var_os("LANG").unwrap_or_else(|| OsString::from(DEFAULT_LANG));
        let config = std::env::var_os("THALA_CONFIG").unwrap_or_else(|| {
            let image_default = std::path::Path::new("/opt/thala/daemon.default.json");
            if image_default.is_file() {
                image_default.as_os_str().to_owned()
            } else {
                OsString::new()
            }
        });
        let mut command = Command::new("thala-daemon");
        command.env_clear().env("PATH", path).env("LANG", lang);
        if !config.is_empty() {
            command.env("THALA_CONFIG", config);
        }
        command
            .env("THALA_RUNTIME_INSTANCE_ID", runtime_instance_id)
            .spawn()
    }

    fn wait_for_daemon(
        child: &mut Child,
        run_dir: &std::path::Path,
        health: &mut HealthState,
    ) -> io::Result<ChildAction> {
        let started_at = Instant::now();
        loop {
            match take_signal_action() {
                Some(WaitAction::Terminate) => {
                    health.state = "stopping";
                    write_health(run_dir, health)?;
                    let _ = send_signal(child.id(), libc::SIGTERM);
                    let _ = wait_for_child_stop(child, MAX_DAEMON_STOP)?;
                    return Ok(ChildAction::Terminated);
                }
                Some(WaitAction::Reload) => {
                    let _ = send_signal(child.id(), libc::SIGTERM);
                    return match wait_for_child_stop(child, MAX_DAEMON_STOP)? {
                        ChildStop::Exited(status) | ChildStop::TimedOut(status) => {
                            Ok(ChildAction::Reloaded(status))
                        }
                        ChildStop::SecondTermination => Ok(ChildAction::Terminated),
                    };
                }
                None => {}
            }
            if let Some(status) = child.try_wait()? {
                return Ok(ChildAction::Exited(status, started_at.elapsed()));
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn wait_for_child_stop(child: &mut Child, timeout: Duration) -> io::Result<ChildStop> {
        let deadline = Instant::now() + timeout;
        loop {
            if termination_signal_count() > 0 {
                return Ok(ChildStop::SecondTermination);
            }
            if let Some(status) = child.try_wait()? {
                return Ok(ChildStop::Exited(status));
            }
            if Instant::now() >= deadline {
                let _ = send_signal(child.id(), libc::SIGKILL);
                return child.wait().map(ChildStop::TimedOut);
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn wait_interruptibly(duration: Duration) -> Option<WaitAction> {
        let deadline = Instant::now() + duration;
        loop {
            if let Some(action) = take_signal_action() {
                return Some(action);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            thread::sleep((deadline - now).min(POLL_INTERVAL));
        }
    }

    fn wait_for_reset_or_stop(
        run_dir: &std::path::Path,
        health: &mut HealthState,
    ) -> io::Result<WaitAction> {
        loop {
            if let Some(action) = take_signal_action() {
                match action {
                    WaitAction::Reload => return Ok(WaitAction::Reload),
                    WaitAction::Terminate => {
                        health.state = "stopping";
                        write_health(run_dir, health)?;
                        return Ok(WaitAction::Terminate);
                    }
                }
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn reset_after_hangup(
        run_dir: &std::path::Path,
        health: &mut HealthState,
        restart_times: &mut VecDeque<Instant>,
    ) -> io::Result<()> {
        restart_times.clear();
        health.window_restarts = 0;
        health.state = "running";
        write_health(run_dir, health)
    }

    fn termination_signal_count() -> u32 {
        TERMINATION_SIGNALS.load(Ordering::Relaxed)
    }

    fn take_signal_action() -> Option<WaitAction> {
        if TERMINATION_SIGNALS.swap(0, Ordering::Relaxed) > 0 {
            Some(WaitAction::Terminate)
        } else if HANGUP_SIGNAL.swap(false, Ordering::Relaxed) {
            Some(WaitAction::Reload)
        } else {
            None
        }
    }

    fn exit_description(status: ExitStatus) -> String {
        if let Some(code) = status.code() {
            format!("exited {code}")
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                format!("signaled {}", status.signal().unwrap_or_default())
            }
            #[cfg(not(unix))]
            {
                "signaled 0".into()
            }
        }
    }

    #[allow(unsafe_code)]
    fn new_runtime_instance_id() -> io::Result<String> {
        let mut bytes = [0_u8; 16];
        let mut filled = 0;
        while filled < bytes.len() {
            // SAFETY: `bytes[filled..]` is a valid writable buffer for the requested length.
            let result = unsafe {
                libc::getrandom(bytes[filled..].as_mut_ptr().cast(), bytes.len() - filled, 0)
            };
            if result < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if result == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "getrandom returned no bytes",
                ));
            }
            filled += result as usize;
        }
        let mut id = String::from("ci-");
        for byte in bytes {
            use std::fmt::Write as _;
            write!(&mut id, "{byte:02x}").expect("writing to a string cannot fail");
        }
        Ok(id)
    }

    fn write_health(run_dir: &std::path::Path, health: &HealthState) -> io::Result<()> {
        let last_exit = health
            .last_exit
            .as_deref()
            .map(json_string)
            .unwrap_or_else(|| "null".into());
        let json = format!(
            "{{\"format_version\":1,\"runtime_instance_id\":{},\"state\":{},\"daemon_starts\":{},\"window_restarts\":{},\"last_exit\":{},\"updated_unix\":{}}}\n",
            json_string(&health.runtime_instance_id),
            json_string(health.state),
            health.daemon_starts,
            health.window_restarts,
            last_exit,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        );
        write_atomic(&run_dir.join("init-health.json"), json.as_bytes())
    }

    fn json_string(value: &str) -> String {
        let mut result = String::with_capacity(value.len() + 2);
        result.push('"');
        for character in value.chars() {
            match character {
                '"' => result.push_str("\\\""),
                '\\' => result.push_str("\\\\"),
                '\n' => result.push_str("\\n"),
                '\r' => result.push_str("\\r"),
                '\t' => result.push_str("\\t"),
                character if character < ' ' => {
                    use std::fmt::Write as _;
                    write!(&mut result, "\\u{:04x}", character as u32)
                        .expect("writing to a string cannot fail");
                }
                character => result.push(character),
            }
        }
        result.push('"');
        result
    }

    fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
        use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
        let temp = parent.join(format!(
            ".{}.tmp.{}.{}",
            path.file_name().unwrap_or_default().to_string_lossy(),
            std::process::id(),
            NEXT_TEMP.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&temp)?;
        let result = (|| {
            file.write_all(bytes)?;
            file.sync_all()?;
            fs::rename(&temp, path)?;
            File::open(parent)?.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }

    #[allow(unsafe_code)]
    fn install_signal_handlers() -> io::Result<()> {
        extern "C" fn handler(signal: libc::c_int) {
            match signal {
                libc::SIGTERM | libc::SIGINT => {
                    TERMINATION_SIGNALS.fetch_add(1, Ordering::Relaxed);
                }
                libc::SIGHUP => HANGUP_SIGNAL.store(true, Ordering::Relaxed),
                _ => {}
            }
        }

        // SAFETY: The zeroed sigaction is fully initialized below before installation.
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = handler as *const () as usize;
        action.sa_flags = 0;
        // SAFETY: `action` points to a valid initialized sigaction and the old-action pointer is null.
        if unsafe { libc::sigemptyset(&mut action.sa_mask) } != 0 {
            return Err(io::Error::last_os_error());
        }
        for signal_number in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            // SAFETY: `action` remains valid for this call and each signal value is supported by Linux.
            if unsafe { libc::sigaction(signal_number, &action, std::ptr::null_mut()) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    #[allow(unsafe_code)]
    fn send_signal(pid: u32, signal: libc::c_int) -> io::Result<()> {
        // SAFETY: `pid` is the child PID returned by std::process::Command::spawn.
        if unsafe { libc::kill(pid as libc::pid_t, signal) } == 0 {
            Ok(())
        } else {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                Ok(())
            } else {
                Err(error)
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn main() {
    if let Err(error) = linux::run() {
        eprintln!("thala-init: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("thala-init is only supported on Linux");
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn s17c_1_thala_init_backoff_then_unhealthy_stops_restart() {
        let delays = (0..9).map(restart_delay).collect::<Vec<_>>();
        assert_eq!(
            delays,
            [1, 2, 4, 8, 16, 32, 60, 60, 60].map(Duration::from_secs)
        );
        assert!(!restart_limit_reached(9));
        assert!(restart_limit_reached(10));

        let now = Instant::now();
        assert_eq!(
            restart_count_in_window(&[now - Duration::from_secs(601), now], now),
            1
        );
        assert_eq!(
            restart_count_in_window(&[now - Duration::from_secs(600), now], now),
            2
        );
    }
}
