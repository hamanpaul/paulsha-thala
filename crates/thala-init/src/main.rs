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

#[cfg(test)]
fn restart_limit_reached(upcoming_restart: u32) -> bool {
    upcoming_restart >= MAX_RESTARTS_PER_WINDOW
}

#[cfg(target_os = "linux")]
fn restart_limit_reached_with(upcoming_restart: u32, maximum_restarts: u32) -> bool {
    upcoming_restart >= maximum_restarts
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
    use super::{
        restart_count_in_window, restart_delay, restart_limit_reached_with, MAX_DAEMON_STOP,
    };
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
    const DAEMON_PATH: &str = "/opt/thala/bin/thala-daemon";
    const DEFAULT_CONFIG_PATH: &str = "/etc/thala/daemon.json";
    const IMAGE_DEFAULT_CONFIG_PATH: &str = "/opt/thala/daemon.default.json";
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

    #[derive(Clone, Copy)]
    struct SupervisorPolicy {
        restart_window: Duration,
        maximum_restarts: u32,
        daemon_stop_timeout: Duration,
        poll_interval: Duration,
        restart_delay_unit: Duration,
    }

    impl SupervisorPolicy {
        fn runtime() -> Self {
            Self {
                restart_window: super::RESTART_WINDOW,
                maximum_restarts: super::MAX_RESTARTS_PER_WINDOW,
                daemon_stop_timeout: MAX_DAEMON_STOP,
                poll_interval: POLL_INTERVAL,
                restart_delay_unit: Duration::from_secs(1),
            }
        }

        #[cfg(test)]
        fn for_test() -> Self {
            Self {
                restart_delay_unit: Duration::from_millis(5),
                poll_interval: Duration::from_millis(1),
                ..Self::runtime()
            }
        }

        fn restart_delay(self, completed_restarts: u32) -> Duration {
            let seconds = restart_delay(completed_restarts).as_secs();
            self.restart_delay_unit.saturating_mul(seconds as u32)
        }
    }

    /// init 使用的四個路徑。
    #[derive(Debug, PartialEq, Eq)]
    struct InitPaths {
        run_dir: std::path::PathBuf,
        daemon_path: std::path::PathBuf,
        default_config: std::path::PathBuf,
        image_default_config: std::path::PathBuf,
    }

    /// 純函式：THALA_RUN_DIR、THALA_DAEMON_BIN 有非空值時採用，否則用預設值。
    fn resolve_init_paths(run_dir: Option<OsString>, daemon_bin: Option<OsString>) -> InitPaths {
        let pick = |value: Option<OsString>, default: &str| {
            std::path::PathBuf::from(
                value
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| OsString::from(default)),
            )
        };
        InitPaths {
            run_dir: pick(run_dir, INIT_DIR),
            daemon_path: pick(daemon_bin, DAEMON_PATH),
            default_config: std::path::PathBuf::from(DEFAULT_CONFIG_PATH),
            image_default_config: std::path::PathBuf::from(IMAGE_DEFAULT_CONFIG_PATH),
        }
    }

    fn init_paths_from_env() -> InitPaths {
        resolve_init_paths(
            std::env::var_os("THALA_RUN_DIR"),
            std::env::var_os("THALA_DAEMON_BIN"),
        )
    }

    fn prepare_run_dir(run_dir: &std::path::Path) -> io::Result<HealthState> {
        fs::create_dir_all(run_dir)?;
        let runtime_instance_id = new_runtime_instance_id()?;
        write_atomic(&run_dir.join("instance-id"), runtime_instance_id.as_bytes())?;
        let health = HealthState {
            runtime_instance_id,
            state: "running",
            daemon_starts: 0,
            window_restarts: 0,
            last_exit: None,
        };
        write_health(run_dir, &health)?;
        Ok(health)
    }

    pub fn run() -> io::Result<()> {
        let paths = init_paths_from_env();
        let mut health = prepare_run_dir(&paths.run_dir)?;
        install_signal_handlers()?;
        supervise(&paths, &mut health)
    }

    fn supervise(paths: &InitPaths, health: &mut HealthState) -> io::Result<()> {
        supervise_with(
            &paths.run_dir,
            health,
            &paths.daemon_path,
            std::env::var_os("THALA_CONFIG"),
            SupervisorPolicy::runtime(),
            take_signal_action,
        )
    }

    fn supervise_with<F>(
        run_dir: &std::path::Path,
        health: &mut HealthState,
        daemon_path: &std::path::Path,
        configured_config: Option<OsString>,
        policy: SupervisorPolicy,
        mut signal_action: F,
    ) -> io::Result<()>
    where
        F: FnMut() -> Option<WaitAction>,
    {
        let mut restart_times = VecDeque::new();
        let mut started_once = false;
        let mut next_delay = Duration::ZERO;

        loop {
            if let Some(action) = signal_action() {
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
                match wait_interruptibly(next_delay, policy, &mut signal_action) {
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
                    now.saturating_duration_since(*restart) > policy.restart_window
                }) {
                    restart_times.pop_front();
                }
                restart_times.push_back(now);
                health.window_restarts = restart_times.len() as u32;
            }

            health.state = "running";
            health.daemon_starts = health.daemon_starts.saturating_add(1);
            write_health(run_dir, health)?;

            match spawn_daemon_at(
                daemon_path,
                &health.runtime_instance_id,
                configured_config.clone(),
            ) {
                Ok(mut child) => {
                    match wait_for_daemon(&mut child, run_dir, health, policy, &mut signal_action)?
                    {
                        ChildAction::Exited(status, uptime) => {
                            health.last_exit = Some(exit_description(status));
                            let now = Instant::now();
                            while restart_times.front().is_some_and(|restart| {
                                now.saturating_duration_since(*restart) > policy.restart_window
                            }) {
                                restart_times.pop_front();
                            }
                            if uptime >= policy.restart_window {
                                restart_times.clear();
                            }
                            health.window_restarts =
                                restart_count_in_window(restart_times.make_contiguous(), now);
                            if restart_limit_reached_with(
                                health.window_restarts.saturating_add(1),
                                policy.maximum_restarts,
                            ) {
                                health.state = "restarts_exhausted";
                                write_health(run_dir, health)?;
                                match wait_for_reset_or_stop(
                                    run_dir,
                                    health,
                                    policy,
                                    &mut signal_action,
                                )? {
                                    WaitAction::Reload => {
                                        reset_after_hangup(run_dir, health, &mut restart_times)?;
                                        started_once = false;
                                    }
                                    WaitAction::Terminate => return Ok(()),
                                }
                            } else {
                                next_delay = policy.restart_delay(restart_times.len() as u32);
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
                    }
                }
                Err(error) => {
                    eprintln!("thala-init: cannot start thala-daemon: {error}");
                    health.last_exit = Some("spawn_failed".into());
                    health.window_restarts =
                        restart_count_in_window(restart_times.make_contiguous(), Instant::now());
                    if restart_limit_reached_with(
                        health.window_restarts.saturating_add(1),
                        policy.maximum_restarts,
                    ) {
                        health.state = "restarts_exhausted";
                        write_health(run_dir, health)?;
                        match wait_for_reset_or_stop(run_dir, health, policy, &mut signal_action)? {
                            WaitAction::Reload => {
                                reset_after_hangup(run_dir, health, &mut restart_times)?;
                                started_once = false;
                            }
                            WaitAction::Terminate => return Ok(()),
                        }
                    } else {
                        next_delay = policy.restart_delay(restart_times.len() as u32);
                        health.state = "backoff";
                        write_health(run_dir, health)?;
                        started_once = true;
                    }
                }
            }
        }
    }

    fn spawn_daemon_at(
        daemon_path: &std::path::Path,
        runtime_instance_id: &str,
        configured_config: Option<OsString>,
    ) -> io::Result<Child> {
        let path = std::env::var_os("PATH").unwrap_or_else(|| OsString::from(DEFAULT_PATH));
        let lang = std::env::var_os("LANG").unwrap_or_else(|| OsString::from(DEFAULT_LANG));
        let config = resolve_config_path(
            configured_config,
            std::path::Path::new(DEFAULT_CONFIG_PATH),
            std::path::Path::new(IMAGE_DEFAULT_CONFIG_PATH),
        )?;
        let mut command = Command::new(daemon_path);
        command.env_clear().env("PATH", path).env("LANG", lang);
        command.env("THALA_CONFIG", config);
        command.env("THALA_RUNTIME_INSTANCE_ID", runtime_instance_id);
        for name in [
            "THALA_CODEX_BIN",
            "THALA_CLAUDE_BIN",
            "THALA_AGY_BIN",
            "THALA_PI_BIN",
            "THALA_RUN_DIR",
        ] {
            if let Some(value) = std::env::var_os(name).filter(|value| !value.is_empty()) {
                command.env(name, value);
            }
        }
        command.spawn()
    }

    fn resolve_config_path(
        configured: Option<OsString>,
        default_config_path: &std::path::Path,
        image_default_config_path: &std::path::Path,
    ) -> io::Result<OsString> {
        let configured = configured.unwrap_or_else(|| default_config_path.as_os_str().to_owned());
        let configured_path = std::path::Path::new(&configured);
        if configured_path != default_config_path {
            return Ok(configured);
        }
        match configured_path.metadata() {
            Ok(metadata) if metadata.is_file() => Ok(configured),
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "configured daemon path is not a regular file: {}",
                    configured_path.display()
                ),
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let image_metadata = image_default_config_path.metadata()?;
                if !image_metadata.is_file() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "image daemon default is not a regular file: {}",
                            image_default_config_path.display()
                        ),
                    ));
                }
                Ok(image_default_config_path.as_os_str().to_owned())
            }
            Err(error) => Err(io::Error::new(
                error.kind(),
                format!(
                    "cannot inspect configured daemon path {}: {error}",
                    configured_path.display()
                ),
            )),
        }
    }

    fn wait_for_daemon(
        child: &mut Child,
        run_dir: &std::path::Path,
        health: &mut HealthState,
        policy: SupervisorPolicy,
        signal_action: &mut impl FnMut() -> Option<WaitAction>,
    ) -> io::Result<ChildAction> {
        let started_at = Instant::now();
        loop {
            match signal_action() {
                Some(WaitAction::Terminate) => {
                    health.state = "stopping";
                    write_health(run_dir, health)?;
                    let _ = send_signal(child.id(), libc::SIGTERM);
                    let _ = wait_for_child_stop(
                        child,
                        policy.daemon_stop_timeout,
                        policy,
                        signal_action,
                        true,
                    )?;
                    return Ok(ChildAction::Terminated);
                }
                Some(WaitAction::Reload) => {
                    let _ = send_signal(child.id(), libc::SIGTERM);
                    let (stop, termination_seen) = wait_for_child_stop(
                        child,
                        policy.daemon_stop_timeout,
                        policy,
                        signal_action,
                        false,
                    )?;
                    return match stop {
                        ChildStop::Exited(_) | ChildStop::TimedOut(_) if termination_seen => {
                            Ok(ChildAction::Terminated)
                        }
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
            thread::sleep(policy.poll_interval);
        }
    }

    fn wait_for_child_stop(
        child: &mut Child,
        timeout: Duration,
        policy: SupervisorPolicy,
        signal_action: &mut impl FnMut() -> Option<WaitAction>,
        mut termination_seen: bool,
    ) -> io::Result<(ChildStop, bool)> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(action) = signal_action() {
                match action {
                    WaitAction::Terminate if termination_seen => {
                        return Ok((ChildStop::SecondTermination, true));
                    }
                    WaitAction::Terminate => termination_seen = true,
                    WaitAction::Reload => {}
                }
            }
            if let Some(status) = child.try_wait()? {
                return Ok((ChildStop::Exited(status), termination_seen));
            }
            if Instant::now() >= deadline {
                let _ = send_signal(child.id(), libc::SIGKILL);
                return child
                    .wait()
                    .map(ChildStop::TimedOut)
                    .map(|stop| (stop, termination_seen));
            }
            thread::sleep(policy.poll_interval);
        }
    }

    fn wait_interruptibly(
        duration: Duration,
        policy: SupervisorPolicy,
        signal_action: &mut impl FnMut() -> Option<WaitAction>,
    ) -> Option<WaitAction> {
        let deadline = Instant::now() + duration;
        loop {
            if let Some(action) = signal_action() {
                return Some(action);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            thread::sleep((deadline - now).min(policy.poll_interval));
        }
    }

    fn wait_for_reset_or_stop(
        run_dir: &std::path::Path,
        health: &mut HealthState,
        policy: SupervisorPolicy,
        signal_action: &mut impl FnMut() -> Option<WaitAction>,
    ) -> io::Result<WaitAction> {
        loop {
            if let Some(action) = signal_action() {
                match action {
                    WaitAction::Reload => return Ok(WaitAction::Reload),
                    WaitAction::Terminate => {
                        health.state = "stopping";
                        write_health(run_dir, health)?;
                        return Ok(WaitAction::Terminate);
                    }
                }
            }
            thread::sleep(policy.poll_interval);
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

    fn take_signal_action() -> Option<WaitAction> {
        take_signal_action_from(&TERMINATION_SIGNALS, &HANGUP_SIGNAL)
    }

    fn take_signal_action_from(
        termination_signals: &AtomicU32,
        hangup_signal: &AtomicBool,
    ) -> Option<WaitAction> {
        if termination_signals
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                if count == 0 {
                    None
                } else {
                    Some(count - 1)
                }
            })
            .is_ok()
        {
            Some(WaitAction::Terminate)
        } else if hangup_signal.swap(false, Ordering::Relaxed) {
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

    #[cfg(test)]
    mod lifecycle_tests {
        use super::*;
        use std::sync::mpsc;
        use std::sync::Mutex;

        static ENVIRONMENT_LOCK: Mutex<()> = Mutex::new(());

        /// `spawn_daemon_at` copies PATH, LANG and the THALA_*_BIN variables from the process
        /// environment, and `thala_init_forwards_only_nonempty_harness_executable_environment`
        /// replaces them process-wide (PATH=/test/bin). A fixture daemon spawned meanwhile by a
        /// concurrent test loses `setsid`, `wc` and `rm` from its PATH. Every test that can spawn
        /// a daemon therefore holds this lock until its daemons and supervisor are gone. A test
        /// that panicked while holding it only poisons the lock; the environment itself is
        /// restored by that test's drop guard, so the next test proceeds.
        fn environment_lock() -> std::sync::MutexGuard<'static, ()> {
            ENVIRONMENT_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        #[test]
        fn s17c_1_thala_init_backoff_then_unhealthy_stops_restart() {
            let _environment_lock = environment_lock();
            let run_dir = temp_dir("init-backoff");
            let health = HealthState {
                runtime_instance_id: "ci-test-instance".to_owned(),
                state: "running",
                daemon_starts: 0,
                window_restarts: 0,
                last_exit: None,
            };
            let (signal_tx, signal_rx) = mpsc::channel();
            let policy = SupervisorPolicy::for_test();
            let worker_run_dir = run_dir.clone();
            let started_at = Instant::now();
            let supervisor = thread::spawn(move || {
                let mut health = health;
                let result = supervise_with(
                    &worker_run_dir,
                    &mut health,
                    std::path::Path::new("/bin/false"),
                    Some(OsString::from("/dev/null")),
                    policy,
                    move || signal_rx.try_recv().ok(),
                );
                (health, result)
            });

            let health_path = run_dir.join("init-health.json");
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let contents = fs::read_to_string(&health_path).unwrap_or_default();
                if contents.contains("\"state\":\"restarts_exhausted\"") {
                    assert!(contents.contains("\"daemon_starts\":10"), "{contents}");
                    assert!(contents.contains("\"window_restarts\":9"), "{contents}");
                    assert!(started_at.elapsed() >= Duration::from_secs(1));
                    assert!(
                        !supervisor.is_finished(),
                        "thala-init exited at the restart limit"
                    );
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "init did not exhaust restarts: {contents}"
                );
                assert!(
                    !supervisor.is_finished(),
                    "supervisor exited before unhealthy state"
                );
                thread::sleep(Duration::from_millis(2));
            }

            signal_tx.send(WaitAction::Terminate).unwrap();
            let (health, result) = supervisor.join().unwrap();
            result.unwrap();
            assert_eq!(health.state, "stopping");
            assert_eq!(health.runtime_instance_id, "ci-test-instance");
            fs::remove_dir_all(run_dir).unwrap();
        }

        #[test]
        fn s17c_1_empty_default_config_mount_uses_image_default_only_for_default_path() {
            let run_dir = temp_dir("init-config");
            let mounted_config = run_dir.join("etc-thala").join("daemon.json");
            let image_default = run_dir.join("opt-thala").join("daemon.default.json");
            fs::create_dir_all(mounted_config.parent().unwrap()).unwrap();
            fs::create_dir_all(image_default.parent().unwrap()).unwrap();
            fs::write(&image_default, "{}\n").unwrap();

            for configured in [None, Some(mounted_config.as_os_str().to_owned())] {
                let selected =
                    resolve_config_path(configured, &mounted_config, &image_default).unwrap();
                assert_eq!(std::path::PathBuf::from(selected), image_default);
            }

            let custom_config = run_dir.join("custom.json");
            let selected = resolve_config_path(
                Some(custom_config.as_os_str().to_owned()),
                mounted_config.as_path(),
                &image_default,
            )
            .unwrap();
            assert_eq!(std::path::PathBuf::from(selected), custom_config);
            fs::remove_dir_all(run_dir).unwrap();
        }

        #[test]
        fn s17c_1_config_fallback_rejects_directory_and_metadata_errors() {
            use std::os::unix::fs::symlink;

            let run_dir = temp_dir("init-config-invalid");
            let mounted_config = run_dir.join("etc-thala").join("daemon.json");
            let image_default = run_dir.join("opt-thala").join("daemon.default.json");
            fs::create_dir_all(mounted_config.parent().unwrap()).unwrap();
            fs::create_dir_all(image_default.parent().unwrap()).unwrap();
            fs::write(&image_default, "{}\n").unwrap();

            fs::create_dir(&mounted_config).unwrap();
            let directory_error =
                resolve_config_path(None, &mounted_config, &image_default).unwrap_err();
            assert_eq!(directory_error.kind(), io::ErrorKind::InvalidInput);
            fs::remove_dir(&mounted_config).unwrap();

            symlink(&mounted_config, &mounted_config).unwrap();
            let metadata_error =
                resolve_config_path(None, &mounted_config, &image_default).unwrap_err();
            assert_ne!(metadata_error.kind(), io::ErrorKind::NotFound);
            fs::remove_file(&mounted_config).unwrap();
            fs::remove_dir_all(run_dir).unwrap();
        }

        #[test]
        fn s17c_1_termination_counter_consumes_only_one_signal_per_poll() {
            let terminations = AtomicU32::new(2);
            let hangup = AtomicBool::new(false);

            assert!(matches!(
                take_signal_action_from(&terminations, &hangup),
                Some(WaitAction::Terminate)
            ));
            assert_eq!(terminations.load(Ordering::Relaxed), 1);
            assert!(matches!(
                take_signal_action_from(&terminations, &hangup),
                Some(WaitAction::Terminate)
            ));
            assert_eq!(terminations.load(Ordering::Relaxed), 0);
            assert!(take_signal_action_from(&terminations, &hangup).is_none());
        }

        #[test]
        fn s17c_1_sighup_resets_unhealthy_and_keeps_jobs() {
            let _environment_lock = environment_lock();
            let run_dir = temp_dir("init-unhealthy-reload");
            let job_pid_file = run_dir.join("setsid-job.pid");
            let daemon_path = fixture_daemon(&run_dir, "fake-daemon-sighup-restarts.sh");

            let health = HealthState {
                runtime_instance_id: "f-init2-instance".to_owned(),
                state: "running",
                daemon_starts: 0,
                window_restarts: 0,
                last_exit: None,
            };
            let (signal_tx, signal_rx) = mpsc::channel();
            let worker_run_dir = run_dir.clone();
            let worker_daemon_path = daemon_path.clone();
            let supervisor = thread::spawn(move || {
                let mut health = health;
                let result = supervise_with(
                    &worker_run_dir,
                    &mut health,
                    &worker_daemon_path,
                    Some(OsString::from("/dev/null")),
                    SupervisorPolicy::for_test(),
                    move || signal_rx.try_recv().ok(),
                );
                (health, result)
            });

            let health_path = run_dir.join("init-health.json");
            let exhausted = wait_for_health(&health_path, |value| {
                value.contains("\"state\":\"restarts_exhausted\"")
                    && value.contains("\"daemon_starts\":10")
                    && value.contains("\"window_restarts\":9")
            });
            let job_pid = fs::read_to_string(&job_pid_file)
                .unwrap_or_default()
                .trim()
                .parse::<u32>()
                .unwrap_or_default();
            let job_guard = RunningProcess(job_pid);
            let job_alive_before_reload =
                job_pid > 0 && std::path::Path::new(&format!("/proc/{job_pid}/stat")).exists();
            if exhausted {
                signal_tx.send(WaitAction::Reload).unwrap();
            }
            let recovered = exhausted
                && wait_for_health(&health_path, |value| {
                    value.contains("\"state\":\"running\"")
                        && value.contains("\"daemon_starts\":11")
                        && value.contains("\"window_restarts\":0")
                });
            signal_tx.send(WaitAction::Terminate).unwrap();
            let (health, result) = supervisor.join().unwrap();
            result.unwrap();
            assert_eq!(health.state, "stopping");
            assert_eq!(health.runtime_instance_id, "f-init2-instance");
            let job_alive_after_reload =
                std::path::Path::new(&format!("/proc/{job_pid}/stat")).exists();
            assert!(exhausted, "init did not enter restarts_exhausted");
            assert!(
                recovered,
                "SIGHUP did not reset and restart the exhausted supervisor"
            );
            assert!(
                job_alive_before_reload && job_alive_after_reload,
                "setsid job was killed"
            );
            drop(job_guard);
            fs::remove_dir_all(run_dir).unwrap();
        }

        #[test]
        fn s17c_1_supervisor_forwarded_term_keeps_detached_job_alive() {
            let _environment_lock = environment_lock();
            let run_dir = temp_dir("init-term-jobs");
            let ready_path = run_dir.join("daemon-ready");
            let job_pid_path = run_dir.join("setsid-job.pid");
            let daemon_path = fixture_daemon(&run_dir, "fake-daemon-detached-job.sh");

            let health = HealthState {
                runtime_instance_id: "f-init3-instance".to_owned(),
                state: "running",
                daemon_starts: 0,
                window_restarts: 0,
                last_exit: None,
            };
            let (signal_tx, signal_rx) = mpsc::channel();
            let worker_run_dir = run_dir.clone();
            let worker_daemon_path = daemon_path.clone();
            let supervisor = thread::spawn(move || {
                let mut health = health;
                let result = supervise_with(
                    &worker_run_dir,
                    &mut health,
                    &worker_daemon_path,
                    Some(OsString::from("/dev/null")),
                    SupervisorPolicy::for_test(),
                    move || signal_rx.try_recv().ok(),
                );
                (health, result)
            });

            let ready_deadline = Instant::now() + Duration::from_secs(2);
            while !ready_path.exists() || !job_pid_path.exists() {
                assert!(
                    Instant::now() < ready_deadline,
                    "fixture daemon did not start"
                );
                thread::sleep(Duration::from_millis(2));
            }
            let job_pid = fs::read_to_string(&job_pid_path)
                .unwrap()
                .trim()
                .parse::<u32>()
                .unwrap();
            let job_guard = RunningProcess(job_pid);
            signal_tx.send(WaitAction::Terminate).unwrap();

            let (health, result) = supervisor.join().unwrap();
            result.unwrap();
            assert_eq!(health.state, "stopping");
            assert_eq!(health.runtime_instance_id, "f-init3-instance");
            assert!(
                !ready_path.exists(),
                "daemon did not complete graceful shutdown"
            );
            assert!(
                std::path::Path::new(&format!("/proc/{job_pid}/stat")).exists(),
                "setsid job was killed with the daemon"
            );
            drop(job_guard);
            fs::remove_dir_all(run_dir).unwrap();
        }

        #[test]
        fn s17c_1_two_sigterm_during_reload_exit_without_waiting_for_daemon() {
            let _environment_lock = environment_lock();
            let run_dir = temp_dir("init-reload-double-term");
            let ready_path = run_dir.join("daemon-ready");
            let daemon_path = fixture_daemon(&run_dir, "fake-daemon-reload-term.sh");
            let mut child = spawn_daemon_at(
                &daemon_path,
                "double-term-instance",
                Some(OsString::from("/dev/null")),
            )
            .unwrap();
            let ready_deadline = Instant::now() + Duration::from_secs(1);
            while !ready_path.exists() {
                assert!(Instant::now() < ready_deadline, "fake daemon did not start");
                thread::sleep(Duration::from_millis(2));
            }

            let terminations = AtomicU32::new(2);
            let hangup = AtomicBool::new(false);
            let mut reload_pending = true;
            let mut signal_action = || {
                if reload_pending {
                    reload_pending = false;
                    Some(WaitAction::Reload)
                } else {
                    take_signal_action_from(&terminations, &hangup)
                }
            };
            let mut health = HealthState {
                runtime_instance_id: "double-term-instance".to_owned(),
                state: "running",
                daemon_starts: 1,
                window_restarts: 0,
                last_exit: None,
            };
            let started = Instant::now();
            let result = wait_for_daemon(
                &mut child,
                &run_dir,
                &mut health,
                SupervisorPolicy::for_test(),
                &mut signal_action,
            )
            .unwrap();
            assert!(matches!(result, ChildAction::Terminated));
            assert!(started.elapsed() < Duration::from_millis(300));
            assert_eq!(health.runtime_instance_id, "double-term-instance");
            assert_eq!(child.wait().unwrap().code(), Some(0));
            fs::remove_dir_all(run_dir).unwrap();
        }

        fn wait_for_health(path: &std::path::Path, condition: impl Fn(&str) -> bool) -> bool {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let contents = fs::read_to_string(path).unwrap_or_default();
                if condition(&contents) {
                    return true;
                }
                if Instant::now() >= deadline {
                    return false;
                }
                thread::sleep(Duration::from_millis(2));
            }
        }

        struct RunningProcess(u32);

        impl Drop for RunningProcess {
            fn drop(&mut self) {
                if self.0 > 0 {
                    let _ = Command::new("/bin/kill")
                        .args(["-KILL", &self.0.to_string()])
                        .status();
                }
            }
        }

        #[test]
        fn s17c_1_first_sigterm_during_reload_finishes_gracefully() {
            let _environment_lock = environment_lock();
            let run_dir = temp_dir("init-reload-term");
            let ready_path = run_dir.join("daemon-ready");
            let daemon_path = fixture_daemon(&run_dir, "fake-daemon-reload-term.sh");
            let mut child = spawn_daemon_at(
                &daemon_path,
                "stable-instance",
                Some(OsString::from("/dev/null")),
            )
            .unwrap();
            let ready_deadline = Instant::now() + Duration::from_secs(1);
            while !ready_path.exists() {
                assert!(Instant::now() < ready_deadline, "fake daemon did not start");
                thread::sleep(Duration::from_millis(2));
            }
            let (signal_tx, signal_rx) = mpsc::channel();
            signal_tx.send(WaitAction::Reload).unwrap();
            let shutdown = thread::spawn(move || {
                thread::sleep(Duration::from_millis(50));
                signal_tx.send(WaitAction::Terminate).unwrap();
            });
            let mut signal_action = || signal_rx.try_recv().ok();
            let mut health = HealthState {
                runtime_instance_id: "stable-instance".to_owned(),
                state: "running",
                daemon_starts: 1,
                window_restarts: 0,
                last_exit: None,
            };
            let result = wait_for_daemon(
                &mut child,
                &run_dir,
                &mut health,
                SupervisorPolicy::for_test(),
                &mut signal_action,
            )
            .unwrap();
            shutdown.join().unwrap();
            assert!(matches!(result, ChildAction::Terminated));
            assert_eq!(health.runtime_instance_id, "stable-instance");
            assert_eq!(child.try_wait().unwrap().unwrap().code(), Some(0));
            fs::remove_dir_all(run_dir).unwrap();
        }

        #[test]
        fn thala_init_forwards_only_nonempty_harness_executable_environment() {
            let _environment_lock = environment_lock();
            let names = [
                "PATH",
                "LANG",
                "THALA_CONFIG",
                "THALA_CODEX_BIN",
                "THALA_CLAUDE_BIN",
                "THALA_AGY_BIN",
                "THALA_PI_BIN",
                "THALA_FAKE_SCENARIO",
                "HOME",
            ];
            let previous = names
                .iter()
                .map(|name| (*name, std::env::var_os(name)))
                .collect::<Vec<_>>();
            struct RestoreEnvironment(Vec<(&'static str, Option<OsString>)>);
            impl Drop for RestoreEnvironment {
                fn drop(&mut self) {
                    for (name, value) in self.0.drain(..) {
                        if let Some(value) = value {
                            std::env::set_var(name, value);
                        } else {
                            std::env::remove_var(name);
                        }
                    }
                }
            }
            let _restore_environment = RestoreEnvironment(previous);

            for (name, value) in [
                ("PATH", "/test/bin"),
                ("LANG", "C.UTF-8"),
                ("THALA_CONFIG", "/tmp/wp8-daemon.json"),
                ("THALA_CODEX_BIN", "/wp8/codex"),
                ("THALA_CLAUDE_BIN", "/wp8/claude"),
                ("THALA_AGY_BIN", "/wp8/agy"),
                ("THALA_PI_BIN", "/wp8/pi"),
                ("THALA_FAKE_SCENARIO", "should-not-pass"),
                ("HOME", "/wp8/home"),
            ] {
                std::env::set_var(name, value);
            }

            let run_dir = temp_dir("executable-env");
            let script = fixture_daemon(&run_dir, "fake-daemon-env-all.sh");

            let mut child = spawn_daemon_at(
                &script,
                "wp8-test-instance",
                Some(OsString::from("/tmp/wp8-daemon.json")),
            )
            .unwrap();
            assert!(child.wait().unwrap().success());

            std::env::set_var("THALA_PI_BIN", "");
            let script = fixture_daemon(&run_dir, "fake-daemon-env-no-pi.sh");

            let mut child = spawn_daemon_at(
                &script,
                "wp8-test-instance",
                Some(OsString::from("/tmp/wp8-daemon.json")),
            )
            .unwrap();
            assert!(child.wait().unwrap().success());

            fs::remove_dir_all(run_dir).unwrap();
        }

        struct RunDirEnvGuard(Option<OsString>);
        impl Drop for RunDirEnvGuard {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => std::env::set_var("THALA_RUN_DIR", value),
                    None => std::env::remove_var("THALA_RUN_DIR"),
                }
            }
        }

        /// 以注入設定啟動探針假 daemon，回傳 (run 目錄中記到的 THALA_CONFIG, THALA_RUN_DIR)。
        fn run_probe(run_dir: &std::path::Path, run_dir_env: Option<&str>) -> (String, String) {
            let _guard = RunDirEnvGuard(std::env::var_os("THALA_RUN_DIR"));
            match run_dir_env {
                Some(value) => std::env::set_var("THALA_RUN_DIR", value),
                None => std::env::remove_var("THALA_RUN_DIR"),
            }
            fs::create_dir_all(run_dir).unwrap();
            let script = fixture_daemon(run_dir, "fake-daemon-a2-2-probe.sh");
            // run 目錄與 daemon 執行檔都走注入解析，實際啟動只用解析結果。
            let paths = resolve_init_paths(Some(run_dir.into()), Some(script.clone().into()));
            assert_eq!(paths.run_dir, run_dir);
            assert_eq!(paths.daemon_path, script);
            let mut health = prepare_run_dir(&paths.run_dir).unwrap();
            let (signal_tx, signal_rx) = mpsc::channel();
            let supervisor = thread::spawn(move || {
                supervise_with(
                    &paths.run_dir,
                    &mut health,
                    &paths.daemon_path,
                    Some(OsString::from("/synthetic-etc/injected.json")),
                    SupervisorPolicy::for_test(),
                    move || signal_rx.try_recv().ok(),
                )
            });
            assert!(
                wait_for_health(&run_dir.join("daemon-ready"), |text| text == "ready"),
                "probe daemon did not start"
            );
            signal_tx.send(WaitAction::Terminate).unwrap();
            supervisor.join().unwrap().unwrap();
            (
                fs::read_to_string(run_dir.join("seen-config")).unwrap(),
                fs::read_to_string(run_dir.join("seen-run-dir")).unwrap(),
            )
        }

        #[test]
        fn a2_2_defaults_when_nothing_injected() {
            let expected = InitPaths {
                run_dir: "/run/thala".into(),
                daemon_path: "/opt/thala/bin/thala-daemon".into(),
                default_config: "/etc/thala/daemon.json".into(),
                image_default_config: "/opt/thala/daemon.default.json".into(),
            };
            assert_eq!(resolve_init_paths(None, None), expected);
            assert_eq!(
                resolve_init_paths(Some(OsString::new()), Some(OsString::new())),
                expected
            );
        }

        #[test]
        fn a2_2_injected_values_are_used() {
            let paths = resolve_init_paths(
                Some(OsString::from("/synthetic-run/x")),
                Some(OsString::from("/synthetic-bin/d")),
            );
            assert_eq!(paths.run_dir, std::path::PathBuf::from("/synthetic-run/x"));
            assert_eq!(
                paths.daemon_path,
                std::path::PathBuf::from("/synthetic-bin/d")
            );
        }

        #[test]
        fn a2_2_injected_run_dir_and_daemon_bin_drive_init() {
            let _environment_lock = environment_lock();
            let base = temp_dir("a2-2-inject");
            let run_dir = base.join("run");
            let paths = resolve_init_paths(Some(run_dir.clone().into()), None);
            assert_eq!(paths.run_dir, run_dir);
            let value = run_dir.to_str().unwrap().to_owned();
            let (config, seen_run_dir) = {
                fs::create_dir_all(&run_dir).unwrap();
                run_probe(&run_dir, Some(&value))
            };
            assert_eq!(config, "/synthetic-etc/injected.json");
            assert_eq!(seen_run_dir, value);
            let id = fs::read_to_string(run_dir.join("instance-id")).unwrap();
            let health = fs::read_to_string(run_dir.join("init-health.json")).unwrap();
            assert!(!id.is_empty());
            assert!(health.contains(&id), "{health}");
            fs::remove_dir_all(base).unwrap();
        }

        #[test]
        fn a2_2_run_dir_not_forwarded_when_not_injected() {
            let _environment_lock = environment_lock();
            let run_dir = temp_dir("a2-2-plain");
            let (_, seen_run_dir) = run_probe(&run_dir, None);
            assert_eq!(seen_run_dir, "unset");
            fs::remove_dir_all(run_dir).unwrap();
            let run_dir = temp_dir("a2-2-empty");
            let (_, seen_run_dir) = run_probe(&run_dir, Some(""));
            assert_eq!(seen_run_dir, "unset");
            fs::remove_dir_all(run_dir).unwrap();
        }

        /// Links a committed fixture script into `run_dir` and returns the link. Tests must not
        /// write an executable and exec it right away: another test thread forking while the
        /// writer fd is open makes that exec fail with ETXTBSY. The symlink keeps `$0` inside
        /// `run_dir` (fixtures keep their state files next to it) and the exec target is a file
        /// no test ever opens for writing.
        fn fixture_daemon(run_dir: &std::path::Path, fixture: &str) -> std::path::PathBuf {
            let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests")
                .join("fixtures")
                .join(fixture);
            let link = run_dir.join(fixture);
            std::os::unix::fs::symlink(source, &link).unwrap();
            link
        }

        fn temp_dir(label: &str) -> std::path::PathBuf {
            let path = std::env::temp_dir().join(format!(
                "thala-init-{label}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            path
        }
    }
}

#[cfg(target_os = "linux")]
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--build-info") {
        print_build_info();
        return;
    }
    if let Err(error) = linux::run() {
        eprintln!("thala-init: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--build-info") {
        print_build_info();
        return;
    }
    eprintln!("thala-init is only supported on Linux");
    std::process::exit(1);
}

fn print_build_info() {
    let source_tree = option_env!("THALA_BUILD_SOURCE_TREE").unwrap_or("unknown");
    println!(r#"{{"build_flavor":"release","source_tree":"{source_tree}"}}"#);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn s17c_1_thala_init_backoff_delay_window_helpers() {
        let delays = (0..9).map(restart_delay).collect::<Vec<_>>();
        assert_eq!(
            delays,
            [1, 2, 4, 8, 16, 32, 60, 60, 60].map(Duration::from_secs)
        );
        assert!(!restart_limit_reached(9));
        assert!(restart_limit_reached(10));

        let now = Instant::now() + Duration::from_secs(3600);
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
