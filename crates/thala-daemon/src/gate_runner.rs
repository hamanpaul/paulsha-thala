use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::agent::{ExecutedArtifact, GateRunnerKind};
use thala_domain::job::{LaunchKind, LaunchRecord};

use crate::config::DaemonConfig;

mod scope;

const MAX_EVIDENCE_BYTES: usize = 1024 * 1024;
const MAX_CAPTURE_BYTES: usize = 512 * 1024 * 1024;
static CAPTURE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
type GateRunResult = (
    Option<i32>,
    bool,
    Option<Vec<ExecutedArtifact>>,
    Option<bool>,
    Option<bool>,
    u32,
);
type ParsedRequiredEnvironment = (Vec<(String, String)>, Vec<String>);
const WORKTREE_BOOTSTRAP: &str = r#"
import importlib.util, json, os, re, runpy, sys, threading, traceback
entry = os.path.realpath(sys.argv[1])
entry_args = sys.argv[2:]
packages = json.loads(os.environ.get('THALA_GATE_PACKAGES', '[]'))
worktree = os.path.realpath(os.environ['THALA_GATE_WORKTREE'])
child = {'python': False, 'events': [], 'decisions': {}, 'next_decision': 0,
         'pending_popens': {}}
diagnostic = {}
def _first(value):
    if isinstance(value, (list, tuple)):
        value = value[0] if value else None
    try:
        return os.fsdecode(value) if value else None
    except (TypeError, ValueError):
        return None
def _event_env(value):
    if value is None:
        return os.environ
    if not isinstance(value, dict):
        return None
    try:
        return {os.fsdecode(key): os.fsdecode(item) for key, item in value.items()}
    except Exception:
        return None
def _safe_repr(value):
    text = repr(value)
    text = re.sub(
        r'(?i)(--?(?:access[-_])?(?:token|password|secret|api[-_]?key|authorization|credential)(?:=|\s+))("[^"]*"|\'[^\']*\'|[^\s,;]+)',
        r'\1<redacted>', text)
    return re.sub(
        r'(?i)(authorization\s*[:=]\s*)("[^"]*"|\'[^\']*\'|[^\s,;]+)',
        r'\1<redacted>', text)
def _env_value(env, key):
    if os.name == 'nt':
        for name, value in env.items():
            if name.casefold() == key.casefold():
                return value
        return None
    return env.get(key)
def _resolve(value, env, cwd):
    value = _first(value)
    if not value:
        return None
    if os.path.isabs(value) or os.path.dirname(value):
        candidates = [value if os.path.isabs(value) else os.path.join(cwd or os.getcwd(), value)]
    else:
        if env is None:
            return None
        child_cwd = os.path.abspath(cwd or os.getcwd())
        path_entries = []
        for item in (_env_value(env, 'PATH') or '').split(os.pathsep):
            item = item or child_cwd
            path_entries.append(item if os.path.isabs(item) else os.path.join(child_cwd, item))
        if os.name == 'nt' and not os.path.splitext(value)[1]:
            extensions = _env_value(env, 'PATHEXT') or '.COM;.EXE;.BAT;.CMD'
            suffixes = [suffix.strip() for suffix in extensions.split(';') if suffix.strip()]
            suffixes = [suffix if suffix.startswith('.') else '.' + suffix for suffix in suffixes]
            names = [value + suffix for suffix in suffixes]
        else:
            names = [value]
        candidates = [os.path.join(directory, name) for directory in path_entries for name in names]
    for path in candidates:
        if os.path.isfile(path) and (os.name == 'nt' or os.access(path, os.X_OK)):
            return os.path.realpath(path)
    return None
_SHELL_NAMES = ('sh', 'bash', 'dash', 'zsh', 'ksh', 'cmd', 'pwsh', 'powershell')
def _executable_name(value):
    base = os.path.basename(value).lower()
    if base.endswith('.exe'):
        base = base[:-4]
    return base
def _classify_executable(value, env, cwd):
    value = _first(value)
    if not value:
        return None, 'python', 'missing executable identity; fail closed'
    base = _executable_name(value)
    if base.startswith(('python', 'pythonw', 'pypy')) or base == 'py':
        return _resolve(value, env, cwd), 'python', 'executable basename identifies a Python interpreter'
    if base in _SHELL_NAMES:
        return _resolve(value, env, cwd), 'shell', 'executable basename identifies a command shell'
    path = _resolve(value, env, cwd)
    if path is None:
        return None, 'python', 'executable did not resolve with the event PATH; fail closed'
    if os.path.normcase(path) == os.path.normcase(os.path.realpath(sys.executable)):
        return path, 'python', 'resolved executable is the running Python interpreter'
    # A shell reached through a differently named symlink is still a shell.
    if _executable_name(path) in _SHELL_NAMES:
        return path, 'shell', 'resolved executable basename identifies a command shell'
    try:
        if os.name == 'nt':
            resolved_base = os.path.basename(path).lower()
            if resolved_base.endswith('.exe'):
                resolved_base = resolved_base[:-4]
            if resolved_base.startswith(('python', 'pythonw', 'pypy')) or resolved_base == 'py':
                return path, 'python', 'resolved executable basename identifies a Python interpreter'
            with open(path, 'rb') as stream:
                if stream.read(2) == b'MZ':
                    return path, 'native', 'resolved Windows PE executable is not Python by path'
        with open(path, 'rb') as stream:
            first = stream.readline(4096).decode('utf-8', 'replace').strip()
        if first.startswith('#!'):
            words = first[2:].strip().split()
            interpreter = os.path.basename(words[0]).lower() if words else ''
            if interpreter == 'env':
                words = [word for word in words[1:] if word not in ('-S', '-u', '--ignore-environment')]
                interpreter = os.path.basename(words[0]).lower() if words else ''
            if interpreter.startswith(('python', 'pypy')):
                return path, 'python', 'resolved script shebang identifies a Python interpreter'
    except OSError as error:
        return path, 'python', 'executable could not be inspected ({})'.format(error)
    return path, 'native', 'resolved executable is neither Python nor a shell'
def _windows_command_line_first_token(command_line):
    if not isinstance(command_line, str) or not command_line:
        return None, 'CommandLineToArgvW received no string command line'
    try:
        import ctypes
        argc = ctypes.c_int()
        shell32 = ctypes.WinDLL('shell32', use_last_error=True)
        parse = shell32.CommandLineToArgvW
        parse.argtypes = [ctypes.c_wchar_p, ctypes.POINTER(ctypes.c_int)]
        parse.restype = ctypes.POINTER(ctypes.c_wchar_p)
        argv = parse(command_line, ctypes.byref(argc))
        if not argv:
            return None, 'CommandLineToArgvW failed with {}'.format(ctypes.get_last_error())
        try:
            token = argv[0] if argc.value else None
            if token and any(ord(character) < 32 for character in token):
                return None, 'CommandLineToArgvW returned a control-character executable token'
            return token, 'CommandLineToArgvW'
        finally:
            kernel32 = ctypes.WinDLL('kernel32', use_last_error=True)
            local_free = kernel32.LocalFree
            local_free.argtypes = [ctypes.c_void_p]
            local_free.restype = ctypes.c_void_p
            local_free(ctypes.cast(argv, ctypes.c_void_p))
    except Exception as error:
        return None, 'CommandLineToArgvW failed: {}'.format(error)
def _record_spawn(event, raw_arguments, raw_executable, candidate, env, cwd,
                  parser=None, command_line_first_token=None, decision_id=None,
                  paired_event=None, reuse_decision=None):
    child_env = _event_env(env)
    if reuse_decision is None:
        resolved, classification, reason = _classify_executable(candidate, child_env, cwd)
    else:
        resolved = reuse_decision['resolved_executable']
        classification = reuse_decision['classification']
        reason = 'paired subprocess.Popen decision: {}'.format(reuse_decision['reason'])
    if decision_id is None:
        child['next_decision'] += 1
        decision_id = 'spawn-{}'.format(child['next_decision'])
    possible_python = classification != 'native'
    previous = child['decisions'].get(decision_id, False)
    aggregate_python = previous or possible_python
    child['decisions'][decision_id] = aggregate_python
    child['python'] = child['python'] or aggregate_python
    record = {
        'audit_event': event,
        'raw_arguments': _safe_repr(raw_arguments),
        'raw_executable': _safe_repr(raw_executable),
        'parsed_executable': _first(candidate),
        'resolved_executable': resolved,
        'classification': classification,
        'reason': reason,
        'command_line_parser': parser,
        'command_line_first_token': command_line_first_token,
        'decision_id': decision_id,
        'paired_event': paired_event,
        'aggregate_python_child': aggregate_python,
    }
    child['events'].append(record)
    return record
def _audit(event, args):
    current_thread = threading.current_thread()
    for pending_thread in list(child['pending_popens']):
        if not pending_thread.is_alive():
            child['pending_popens'].pop(pending_thread, None)
    if event in ('os.fork', 'os.forkpty', 'os.system'):
        reason = 'fork/system audit event is treated as a possible Python or shell child'
        child['next_decision'] += 1
        decision_id = 'spawn-{}'.format(child['next_decision'])
        child['decisions'][decision_id] = True
        child['python'] = True
        child['events'].append({
            'audit_event': event,
            'raw_arguments': _safe_repr(args),
            'raw_executable': None,
            'parsed_executable': None,
            'resolved_executable': None,
            'classification': 'shell' if event == 'os.system' else 'python',
            'reason': reason,
            'command_line_parser': None,
            'command_line_first_token': None,
            'decision_id': decision_id,
            'paired_event': None,
            'aggregate_python_child': True,
        })
    elif event == 'subprocess.Popen':
        executable = args[0] if args else None
        argv = args[1] if len(args) > 1 else None
        cwd = args[2] if len(args) > 2 else None
        env = args[3] if len(args) > 3 else None
        parser = None
        command_line_first_token = None
        if executable is not None:
            candidate = executable
        elif os.name == 'nt' and isinstance(argv, str):
            command_line_first_token, parser = _windows_command_line_first_token(argv)
            candidate = command_line_first_token
        else:
            candidate = argv
        safe_env = _event_env(env)
        raw_arguments = (executable, argv, cwd, ('environment keys', sorted(safe_env) if safe_env is not None else None))
        record = _record_spawn(event, raw_arguments, executable, candidate, env, cwd,
                               parser, command_line_first_token)
        child['pending_popens'][current_thread] = {
            'decision_id': record['decision_id'],
            'resolved_executable': record['resolved_executable'],
            'parsed_executable': record['parsed_executable'],
            'classification': record['classification'],
            'reason': record['reason'],
            'cwd': cwd,
            'env': env,
        }
    elif event == '_winapi.CreateProcess':
        application_name = args[0] if len(args) > 0 else None
        command_line = args[1] if len(args) > 1 else None
        cwd = args[2] if len(args) > 2 else None
        # CPython 3.12 emits this audit event with an opaque `uuu` command-line
        # object on Windows. Pair by per-thread event order and never trust or
        # parse that value to decide which executable was launched.
        pending = child['pending_popens'].pop(current_thread, None)
        first_token = None
        parser = 'paired by same-thread event order' if pending is not None else 'unpaired CreateProcess fails closed'
        candidate = pending['parsed_executable'] if pending is not None else None
        env = pending['env'] if pending is not None else None
        decision_id = pending['decision_id'] if pending is not None else None
        paired_event = 'subprocess.Popen' if pending is not None else None
        _record_spawn(event, (application_name, command_line, cwd), application_name,
                      candidate, env, cwd, parser, first_token, decision_id, paired_event,
                      pending)
    elif event in ('os.spawn', 'os.exec', 'os.posix_spawn'):
        if event == 'os.spawn':
            executable = args[1] if len(args) > 1 else None
            argv = args[2] if len(args) > 2 else None
            env = args[3] if len(args) > 3 else None
        else:
            executable = args[0] if args else None
            argv = args[1] if len(args) > 1 else None
            env = args[2] if len(args) > 2 else None
        candidate = executable if executable is not None else argv
        child_env = _event_env(env)
        _record_spawn(event, (executable, argv), executable, candidate, env, None,
                      parser=None,
                      command_line_first_token=None)
sys.addaudithook(_audit)
sys.argv = [entry] + entry_args
sys.path[0] = os.path.dirname(entry)
status = 0
try:
    if sys.version_info < (3, 8):
        raise RuntimeError('Python 3.8 or newer is required')
    runpy.run_path(entry, run_name='__main__')
except SystemExit as error:
    if isinstance(error.code, int):
        status = error.code
    elif error.code is not None:
        status = 1
except BaseException:
    traceback.print_exc()
    status = 1
finally:
    loaded = {}
    for package in packages:
        module = sys.modules.get(package)
        path = getattr(module, '__file__', None) if module is not None else None
        real = os.path.realpath(path) if path else None
        loaded[package] = real
        try:
            spec = importlib.util.find_spec(package)
            diagnostic[package] = getattr(spec, 'origin', None) if spec else None
        except Exception as error:
            diagnostic[package] = str(error)
    record = {'packages': loaded, 'diagnostic': diagnostic,
              'python_child_spawned': child['python'],
              'child_events': child['events'], 'status': status}
    evidence_written = False
    evidence_fd = None
    try:
        handle = int(os.environ['THALA_GATE_EVIDENCE_FD'])
        if os.name == 'nt':
            import msvcrt
            evidence_fd = msvcrt.open_osfhandle(handle, os.O_WRONLY)
        else:
            evidence_fd = handle
        os.set_inheritable(evidence_fd, False)
        data = json.dumps(record, separators=(',', ':')).encode('utf-8')
        if len(data) > 1048576:
            raise ValueError('evidence exceeds one MiB')
        offset = 0
        while offset < len(data):
            offset += os.write(evidence_fd, data[offset:])
        evidence_written = True
    except Exception:
        traceback.print_exc()
        status = 1
    finally:
        if evidence_fd is not None:
            os.close(evidence_fd)
    if not evidence_written:
        status = 1
sys.exit(status)
"#;

/// 合作式併行上限（A3-13(a)，owner 2026-12-05）：agent job 環境與可信 CargoTest gate 的
/// 編譯、測試併行數最多 8；缺少時補 8。
pub const PARALLELISM_CAP: u32 = 8;

/// 可信 CargoTest gate 缺少併行參數時補上上限值；顯式的 1～8 保留（超過 8 已在
/// [`split_cargo_test_args`] 拒絕）。
pub fn with_parallelism_defaults(build: &mut Vec<String>, test: &mut Vec<String>) {
    let cap = PARALLELISM_CAP.to_string();
    if !build
        .iter()
        .any(|word| matches!(word.as_str(), "-j" | "--jobs"))
    {
        build.extend(["-j".to_owned(), cap.clone()]);
    }
    if !test.iter().any(|word| word == "--test-threads") {
        test.extend(["--test-threads".to_owned(), cap]);
    }
}

/// Split the only supported CargoTest command form without invoking a shell.
pub fn split_cargo_test_args(command: &str) -> Result<(Vec<String>, Vec<String>), String> {
    if command.chars().any(|character| {
        matches!(
            character,
            ';' | '|' | '&' | '<' | '>' | '$' | '`' | '\'' | '"' | '\n' | '\r'
        )
    }) {
        return Err("shell syntax is not accepted".into());
    }
    let words = command
        .split_ascii_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if words.len() < 3 || words[0] != "cargo" || words[1] != "test" {
        return Err("expected cargo test command".into());
    }
    let separator = words.iter().position(|word| word == "--");
    let build_end = separator.unwrap_or(words.len());
    let build_words = &words[2..build_end];
    let test_words = separator.map(|index| &words[index + 1..]).unwrap_or(&[]);
    let mut build = Vec::new();
    let mut index = 0;
    let mut selected_target = false;
    while index < build_words.len() {
        let word = &build_words[index];
        if let Some(value) = word.strip_prefix("--package=") {
            if value.is_empty() {
                return Err("empty package name".into());
            }
            build.push(word.clone());
        } else if let Some(value) = word.strip_prefix("--features=") {
            if value.is_empty() {
                return Err("empty feature list".into());
            }
            build.push(word.clone());
        } else if let Some(value) = word.strip_prefix("--exclude=") {
            if value.is_empty() {
                return Err("empty excluded package".into());
            }
            build.push(word.clone());
        } else if [
            "-p",
            "--package",
            "--exclude",
            "-F",
            "--features",
            "--profile",
            "-j",
            "--jobs",
        ]
        .contains(&word.as_str())
        {
            let value = build_words
                .get(index + 1)
                .ok_or_else(|| format!("missing value for {word}"))?;
            if value.starts_with('-') || value.is_empty() {
                return Err(format!("invalid value for {word}"));
            }
            if matches!(word.as_str(), "-j" | "--jobs")
                && value
                    .parse::<u32>()
                    .ok()
                    .filter(|jobs| (1..=PARALLELISM_CAP).contains(jobs))
                    .is_none()
            {
                return Err(format!(
                    "job count for {word} must be 1..={PARALLELISM_CAP}"
                ));
            }
            build.extend([word.clone(), value.clone()]);
            index += 1;
        } else if [
            "--workspace",
            "--all-features",
            "--no-default-features",
            "--release",
            "--locked",
            "--frozen",
            "--offline",
            "--no-fail-fast",
            "--lib",
            "--bins",
            "--tests",
            "--examples",
            "--all-targets",
        ]
        .contains(&word.as_str())
        {
            selected_target |= matches!(
                word.as_str(),
                "--lib" | "--bins" | "--tests" | "--examples" | "--all-targets"
            );
            build.push(word.clone());
        } else if ["--bin", "--test", "--example"].contains(&word.as_str()) {
            let value = build_words
                .get(index + 1)
                .ok_or_else(|| format!("missing value for {word}"))?;
            if value.starts_with('-') || value.is_empty() {
                return Err(format!("invalid value for {word}"));
            }
            selected_target = true;
            build.extend([word.clone(), value.clone()]);
            index += 1;
        } else {
            return Err("unsupported CargoTest build argument".into());
        }
        index += 1;
    }
    if !selected_target {
        return Err("CargoTest requires an explicit target selection".into());
    }
    let mut test = Vec::new();
    index = 0;
    while index < test_words.len() {
        let word = &test_words[index];
        if !word.starts_with('-')
            || [
                "--ignored",
                "--include-ignored",
                "--exact",
                "--nocapture",
                "--show-output",
                "-q",
                "--quiet",
            ]
            .contains(&word.as_str())
        {
            test.push(word.clone());
        } else if ["--skip", "--test-threads", "--color"].contains(&word.as_str()) {
            let value = test_words
                .get(index + 1)
                .ok_or_else(|| format!("missing value for {word}"))?;
            match word.as_str() {
                "--test-threads"
                    if value
                        .parse::<u32>()
                        .ok()
                        .filter(|count| (1..=PARALLELISM_CAP).contains(count))
                        .is_none() =>
                {
                    return Err(format!("--test-threads must be 1..={PARALLELISM_CAP}"))
                }
                "--color" if !["auto", "always", "never"].contains(&value.as_str()) => {
                    return Err("invalid --color value".into())
                }
                _ if value.starts_with('-') || value.is_empty() => {
                    return Err(format!("invalid value for {word}"))
                }
                _ => {}
            }
            test.extend([word.clone(), value.clone()]);
            index += 1;
        } else if ["--color=auto", "--color=always", "--color=never"].contains(&word.as_str()) {
            test.push(word.clone());
        } else {
            return Err("unsupported CargoTest test argument".into());
        }
        index += 1;
    }
    Ok((build, test))
}

/// Validate the Cargo command and its optional diff-based package scope together.
pub fn validate_cargo_test_definition(command: &str, environment: &str) -> Result<(), String> {
    parse_required_environment(environment).map_err(|error| error.to_string())?;
    let (build, _) = split_cargo_test_args(command)?;
    if scope::changed_crates(environment)
        && build.iter().any(|argument| {
            matches!(
                argument.as_str(),
                "--workspace" | "-p" | "--package" | "--exclude"
            ) || argument.starts_with("--package=")
                || argument.starts_with("--exclude=")
        })
    {
        return Err("changed-crates cannot be combined with explicit package selection".into());
    }
    Ok(())
}

/// cargo 子程序共用的環境設定：兩種部署都固定 `CARGO_BUILD_JOBS`、`RUST_TEST_THREADS`
/// 為 [`PARALLELISM_CAP`]；incremental 與 debug 關閉只套用 UID 隔離
/// （Container 或持有租約的 Local，owner 2026-12-16 裁決）；同 UID 與 Windows Local 保留。
/// CargoTest gate 經 [`container_cargo_environment`] 套用；agent job 與沒有 runner 的
/// shell gate 自 P12（R96）起經 wrapper 的 `configure_child` 套用同一組鍵值。
pub(crate) fn container_cargo_pairs(uid_isolated: bool) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    if uid_isolated {
        pairs.extend(
            [
                "CARGO_INCREMENTAL",
                "CARGO_PROFILE_DEV_DEBUG",
                "CARGO_PROFILE_TEST_DEBUG",
            ]
            .map(|key| (key.to_owned(), "0".to_owned())),
        );
    }
    pairs.extend(
        ["CARGO_BUILD_JOBS", "RUST_TEST_THREADS"]
            .map(|key| (key.to_owned(), PARALLELISM_CAP.to_string())),
    );
    pairs
}

fn container_cargo_environment(command: &mut Command, uid_isolated: bool, test_executable: bool) {
    command.envs(container_cargo_pairs(uid_isolated));
    if test_executable {
        // 測試執行檔自建的 repository 一律擁有自己的 object namespace。
        // Container 與 Local UID 租約的 launch.env 帶有 attempt context；
        // 同 UID 沒有這些鍵，移除不生效。build 等其他子程序保留原環境。
        command
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES");
    }
}

/// Run the trusted runner portion of a gate. The result keeps timeout status
/// separate from a process that exited due to a signal.
pub fn run_gate(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    runtime_dir: &Path,
    stdout_log: &mut File,
    stderr_log: &mut File,
) -> io::Result<GateRunResult> {
    let result = run_gate_inner(launch, config, runtime_dir, stdout_log, stderr_log);
    // Log runner errors as well as child stderr: a rejected command or a missing
    // tool never spawns a process that could explain the failure on its own.
    match &result {
        Err(error) => gate_diagnostic(stderr_log, format_args!("runner failed: {error}"))?,
        Ok((exit, timed_out, _, build, verified, _))
            if *exit != Some(0) || *timed_out || *verified == Some(false) =>
        {
            gate_diagnostic(
                stderr_log,
                format_args!(
                    "runner result: exit={exit:?} timed_out={timed_out} build={build:?} artifacts_verified={verified:?}; cwd={} uid_gid={:?}",
                    launch.worktree_path.as_deref().unwrap_or("<none>"),
                    launch.uid_gid,
                ),
            )?;
        }
        _ => {}
    }
    result
}

fn run_gate_inner(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    runtime_dir: &Path,
    stdout_log: &mut File,
    stderr_log: &mut File,
) -> io::Result<GateRunResult> {
    let LaunchKind::Gate {
        command,
        required_environment,
        runner: Some(runner),
        ..
    } = &launch.kind
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "launch is not a runner gate",
        ));
    };
    let (required_env, packages) = parse_required_environment(required_environment)?;
    match runner {
        GateRunnerKind::CargoTest => run_cargo_test(
            launch,
            config,
            runtime_dir,
            command,
            &required_env,
            stdout_log,
            stderr_log,
        ),
        GateRunnerKind::WorktreeExec => run_worktree_exec(
            launch,
            config,
            runtime_dir,
            command,
            &required_env,
            &packages,
            stdout_log,
            stderr_log,
        ),
    }
}

fn parse_required_environment(value: &str) -> io::Result<ParsedRequiredEnvironment> {
    let mut environment = Vec::new();
    let mut packages = Vec::new();
    for line in value.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(package) = line.strip_prefix("package=") {
            if package.is_empty() {
                return Err(invalid_input("empty package declaration"));
            }
            packages.push(package.to_owned());
        } else if line.starts_with("scope=") {
            if line != "scope=changed-crates" {
                return Err(invalid_input("unsupported gate scope"));
            }
        } else if line.starts_with("runner=") || line.starts_with("load-probe=") {
            continue;
        } else if line.starts_with("runner-args=") {
            return Err(invalid_input("runner-args is not supported"));
        } else if let Some((key, value)) = line.split_once('=') {
            if required_environment_key_is_reserved(key) {
                return Err(invalid_input(format!(
                    "required_environment cannot override {key}"
                )));
            }
            if key.is_empty()
                || key.contains(|character: char| {
                    !character.is_ascii_alphanumeric() && character != '_'
                })
            {
                return Err(invalid_input("invalid required environment key"));
            }
            environment.push((key.to_owned(), value.to_owned()));
        }
    }
    Ok((environment, packages))
}

pub(crate) fn validate_launch_record(launch: &LaunchRecord) -> io::Result<()> {
    if let LaunchKind::Gate {
        required_environment,
        runner: Some(runner),
        command,
        ..
    } = &launch.kind
    {
        parse_required_environment(required_environment)?;
        if scope::changed_crates(required_environment) {
            if *runner != GateRunnerKind::CargoTest {
                return Err(invalid_input("changed-crates requires CargoTest"));
            }
            validate_cargo_test_definition(command, required_environment).map_err(invalid_input)?;
        }
    }
    Ok(())
}

fn required_environment_key_is_reserved(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "path"
            | "home"
            | "userprofile"
            | "systemroot"
            | "windir"
            | "comspec"
            | "pathext"
            | "temp"
            | "tmp"
            | "appdata"
            | "localappdata"
            | "systemdrive"
            | "programfiles"
            | "programfiles(x86)"
            | "programw6432"
            | "programdata"
            | "commonprogramfiles"
            | "commonprogramfiles(x86)"
            | "commonprogramw6432"
            | "allusersprofile"
            | "processor_architecture"
            | "number_of_processors"
            | "os"
            | "cargo"
            | "cargo_manifest_dir"
            | "cargo_manifest_path"
            | "out_dir"
            | "cargo_target_dir"
            | "cargo_gate_base_commit"
            | "pythondontwritebytecode"
            | "thala_job"
            | "thala_skills_dir"
    ) || normalized.starts_with("thala_")
}

fn run_cargo_test(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    runtime_dir: &Path,
    command_text: &str,
    required_env: &[(String, String)],
    stdout_log: &mut File,
    stderr_log: &mut File,
) -> io::Result<GateRunResult> {
    let (mut build_args, mut test_args) = match split_cargo_test_args(command_text) {
        Ok(parts) => parts,
        Err(error) => {
            gate_diagnostic(
                stderr_log,
                format_args!("CargoTest command rejected: {error}"),
            )?;
            return Ok((Some(101), false, None, None, Some(false), 0));
        }
    };
    let Some(cargo) = config.toolchain_executables.get("cargo") else {
        gate_diagnostic(stderr_log, "CargoTest requires toolchain_executables.cargo")?;
        return Ok((Some(101), false, None, None, Some(false), 0));
    };
    if !Path::new(cargo).is_absolute() {
        gate_diagnostic(
            stderr_log,
            "CargoTest requires an absolute cargo executable path",
        )?;
        return Ok((Some(101), false, None, None, Some(false), 0));
    }
    let worktree = launch
        .worktree_path
        .as_deref()
        .ok_or_else(|| invalid_input("CargoTest requires worktree_path"))?;
    let worktree = PathBuf::from(worktree);
    let target = worktree.join("target");
    let required_environment = match &launch.kind {
        LaunchKind::Gate {
            required_environment,
            ..
        } => required_environment,
        _ => unreachable!(),
    };
    with_parallelism_defaults(&mut build_args, &mut test_args);
    if scope::changed_crates(required_environment) {
        validate_cargo_test_definition(command_text, required_environment)
            .map_err(invalid_input)?;
        let receipt = scope::resolve(launch, config, required_env, runtime_dir, stderr_log)?;
        if receipt["selection"] == "workspace" {
            build_args.push("--workspace".into());
        } else {
            for package in receipt["packages"].as_array().expect("scope package list") {
                build_args.extend(["-p".into(), package.as_str().expect("package name").into()]);
            }
        }
        crate::envelope_io::write_json_atomic(runtime_dir.join("gate-scope.json"), &receipt)?;
        writeln!(stdout_log, "[thala gate scope] {receipt}")?;
    }
    let build_log_path = runtime_dir.join("gate-build.jsonl");
    let mut build_options = OpenOptions::new();
    build_options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        build_options.mode(0o640);
    }
    let mut build_log = build_options.open(&build_log_path)?;
    let mut build = Command::new(cargo);
    build
        .args(["test", "--no-run", "--message-format=json", "--target-dir"])
        .arg(&target)
        .args(&build_args)
        .current_dir(&worktree);
    configure_command(&mut build, launch, config, required_env)?;
    container_cargo_environment(
        &mut build,
        crate::wrapper::uses_attempt_object_context(launch, config.deployment),
        false,
    );
    let (build_exit, timed_out, output, mut stragglers_killed) = run_capture(
        build,
        launch,
        config.straggler_grace_secs,
        runtime_dir,
        stderr_log,
    )?;
    build_log.write_all(&output)?;
    build_log.sync_all()?;
    stdout_log.write_all(&output)?;
    let mut build_finished = None;
    let mut executables = Vec::new();
    let mut build_scripts = std::collections::HashMap::new();
    for line in output
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        if let Ok(message) = serde_json::from_slice::<serde_json::Value>(line) {
            match message.get("reason").and_then(serde_json::Value::as_str) {
                Some("build-finished") => {
                    build_finished = message.get("success").and_then(serde_json::Value::as_bool)
                }
                Some("compiler-artifact")
                    if message
                        .get("profile")
                        .and_then(|profile| profile.get("test"))
                        .and_then(serde_json::Value::as_bool)
                        == Some(true) =>
                {
                    if let Some(path) = message
                        .get("executable")
                        .and_then(serde_json::Value::as_str)
                    {
                        executables.push((
                            PathBuf::from(path),
                            message
                                .get("manifest_path")
                                .and_then(serde_json::Value::as_str)
                                .map(PathBuf::from),
                            message
                                .get("package_id")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned),
                        ));
                    }
                }
                Some("build-script-executed") => {
                    if let Some(id) = message
                        .get("package_id")
                        .and_then(serde_json::Value::as_str)
                    {
                        build_scripts.insert(id.to_owned(), message);
                    }
                }
                _ => {}
            }
        }
    }
    drop(output);
    let success = !timed_out && build_exit == Some(0) && build_finished == Some(true);
    if !success {
        gate_diagnostic(stderr_log, format_args!(
            "CargoTest build failed: exit={build_exit:?} timed_out={timed_out} build-finished={build_finished:?}"
        ))?;
        crate::envelope_io::write_json_atomic(
            runtime_dir.join("gate-artifacts.json"),
            &Vec::<ExecutedArtifact>::new(),
        )?;
        let exit = if timed_out {
            None
        } else if build_exit == Some(0) {
            Some(101)
        } else {
            build_exit
        };
        return Ok((
            exit,
            timed_out,
            Some(Vec::new()),
            Some(false),
            Some(true),
            stragglers_killed,
        ));
    }
    // Cargo 的 JSON 路徑已是有效 UTF-8。同檔名仍沿用 Cargo 回報的順序。
    executables.sort_by(|a, b| a.0.file_name().cmp(&b.0.file_name()));
    let worktree_root = worktree.canonicalize()?;
    let target_root = target.canonicalize()?;
    let baseline = read_baseline(runtime_dir, launch)?;
    let tracked = tracked_paths(&baseline, executables.len());
    let mut artifacts = Vec::new();
    for (executable, _, _) in &executables {
        let canonical = match executable.canonicalize() {
            Ok(canonical) => canonical,
            Err(error) => {
                gate_diagnostic(
                    stderr_log,
                    format_args!("CargoTest artifact could not be resolved: {error}"),
                )?;
                crate::envelope_io::write_json_atomic(
                    runtime_dir.join("gate-artifacts.json"),
                    &artifacts,
                )?;
                return Ok((
                    Some(101),
                    false,
                    Some(artifacts),
                    Some(true),
                    Some(false),
                    stragglers_killed,
                ));
            }
        };
        if !canonical_path_is_within(&canonical, &target_root) {
            gate_diagnostic(
                stderr_log,
                "CargoTest artifact is outside the worktree target directory",
            )?;
            crate::envelope_io::write_json_atomic(
                runtime_dir.join("gate-artifacts.json"),
                &artifacts,
            )?;
            return Ok((
                Some(101),
                false,
                None,
                Some(true),
                Some(false),
                stragglers_killed,
            ));
        }
        let relative_text = canonical_relative_path(&canonical, &worktree_root)
            .ok_or_else(|| invalid_input("artifact escaped worktree"))?;
        if tracked(&relative_text) {
            gate_diagnostic(
                stderr_log,
                "CargoTest artifact overwrote a tracked baseline file",
            )?;
            return Ok((
                Some(101),
                false,
                None,
                Some(true),
                Some(false),
                stragglers_killed,
            ));
        }
        let digest =
            match crate::envelope_io::digest_limited_nofollow(&canonical, 512 * 1024 * 1024) {
                Ok(digest) => digest,
                Err(error) => {
                    gate_diagnostic(
                        stderr_log,
                        format_args!("CargoTest artifact could not be read: {error}"),
                    )?;
                    crate::envelope_io::write_json_atomic(
                        runtime_dir.join("gate-artifacts.json"),
                        &artifacts,
                    )?;
                    return Ok((
                        Some(101),
                        false,
                        Some(artifacts),
                        Some(true),
                        Some(false),
                        stragglers_killed,
                    ));
                }
            };
        artifacts.push(ExecutedArtifact {
            path: relative_text,
            digest,
            unchanged_after_run: false,
        });
    }
    drop(baseline);
    if artifacts.is_empty() {
        gate_diagnostic(stderr_log, "CargoTest build produced no test executables")?;
        crate::envelope_io::write_json_atomic(runtime_dir.join("gate-artifacts.json"), &artifacts)?;
        return Ok((
            Some(101),
            false,
            Some(artifacts),
            Some(true),
            Some(false),
            stragglers_killed,
        ));
    }
    // 不補 CARGO_PKG_*、LD_LIBRARY_PATH、RUSTUP_*、RUST_RECURSION_COUNT 或 SSL_CERT_*。
    // 非 rustup proxy 時，CARGO 使用設定的路徑。
    let mut cargo_for_tests = PathBuf::from(cargo);
    let proxy = cargo_for_tests
        .canonicalize()
        .ok()
        .and_then(|path| {
            path.file_stem()
                .map(|s| s.to_string_lossy().eq_ignore_ascii_case("rustup"))
        })
        .unwrap_or(false);
    if proxy
        && executables
            .iter()
            .any(|(_, manifest, _)| manifest.is_some())
    {
        let mut resolved = None;
        if let Some(rustc) = config.toolchain_executables.get("rustc") {
            let mut command = Command::new(rustc);
            command.args(["--print", "sysroot"]).current_dir(&worktree);
            configure_command(&mut command, launch, config, required_env)?;
            container_cargo_environment(
                &mut command,
                crate::wrapper::uses_attempt_object_context(launch, config.deployment),
                false,
            );
            let (exit, timed_out, output, killed) = run_capture(
                command,
                launch,
                config.straggler_grace_secs,
                runtime_dir,
                stderr_log,
            )?;
            stragglers_killed = stragglers_killed.saturating_add(killed);
            if exit == Some(0) && !timed_out {
                if let Ok(text) = std::str::from_utf8(&output) {
                    let sysroot = PathBuf::from(text.trim());
                    let candidate =
                        sysroot
                            .join("bin")
                            .join(if cfg!(windows) { "cargo.exe" } else { "cargo" });
                    if sysroot.is_dir() && candidate.is_file() {
                        resolved = Some(candidate);
                    }
                }
            }
        }
        let Some(path) = resolved else {
            gate_diagnostic(
                stderr_log,
                "CargoTest could not resolve cargo from rustc sysroot",
            )?;
            crate::envelope_io::write_json_atomic(
                runtime_dir.join("gate-artifacts.json"),
                &artifacts,
            )?;
            return Ok((
                Some(101),
                false,
                Some(artifacts),
                Some(true),
                Some(false),
                stragglers_killed,
            ));
        };
        cargo_for_tests = path;
    }
    let no_fail_fast = build_args
        .iter()
        .any(|argument| argument == "--no-fail-fast");
    let mut final_exit = Some(0);
    let mut final_timed_out = false;
    for (artifact, (_, manifest, package_id)) in artifacts.iter_mut().zip(&executables) {
        if runtime_dir.join("cancel.json").exists() {
            break;
        }
        let path = worktree.join(&artifact.path);
        if !path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.file_type().is_file())
        {
            gate_diagnostic(
                stderr_log,
                "CargoTest test executable is missing or is not a regular file",
            )?;
            artifact.unchanged_after_run = false;
            final_exit = Some(101);
            break;
        }
        let package_dir = if let Some(manifest) = manifest {
            let directory = manifest
                .parent()
                .and_then(|parent| parent.canonicalize().ok());
            match directory {
                Some(directory) if canonical_path_is_within(&directory, &worktree_root) => {
                    Some(directory)
                }
                _ => {
                    gate_diagnostic(
                        stderr_log,
                        "CargoTest manifest directory is invalid or outside the worktree",
                    )?;
                    final_exit = Some(101);
                    break;
                }
            }
        } else {
            gate_diagnostic(
                stderr_log,
                "CargoTest artifact has no manifest_path; using worktree",
            )?;
            None
        };
        let mut test = Command::new(&path);
        test.args(&test_args)
            .current_dir(package_dir.as_deref().unwrap_or(&worktree));
        configure_command(&mut test, launch, config, required_env)?;
        container_cargo_environment(
            &mut test,
            crate::wrapper::uses_attempt_object_context(launch, config.deployment),
            true,
        );
        if let (Some(directory), Some(manifest)) = (&package_dir, manifest) {
            test.env("CARGO", &cargo_for_tests)
                .env("CARGO_MANIFEST_DIR", directory)
                .env("CARGO_MANIFEST_PATH", manifest);
            if let Some(script) = package_id.as_ref().and_then(|id| build_scripts.get(id)) {
                if let Some(out_dir) = script.get("out_dir").and_then(serde_json::Value::as_str) {
                    test.env("OUT_DIR", out_dir);
                }
                if let Some(env) = script.get("env").and_then(serde_json::Value::as_array) {
                    for pair in env {
                        if let Some(pair) = pair.as_array().filter(|pair| pair.len() == 2) {
                            if let (Some(key), Some(value)) = (pair[0].as_str(), pair[1].as_str()) {
                                test.env(key, value);
                            }
                        }
                    }
                }
            }
        }
        // 所有 Unix 部署的 wrapper 均由 install_session_leader 設為 subreaper；
        // UID 隔離（Container 或持有租約的 Local）與受管的同 UID 直接部署在執行期間回收；
        // 不回收時，以 /proc/<pid> 判斷程序已結束的測試會看到殭屍而失敗。未受管 Local 保持原行為。
        let (exit, timed_out, output, killed) = run_capture_with_adopted_reaping(
            test,
            launch,
            config.straggler_grace_secs,
            runtime_dir,
            stderr_log,
            crate::wrapper::uses_attempt_object_context(launch, config.deployment)
                || config.is_managed_same_uid(launch.isolation),
        )?;
        stragglers_killed = stragglers_killed.saturating_add(killed);
        stdout_log.write_all(&output)?;
        artifact.unchanged_after_run = artifact_matches_digest(&path, artifact.digest);
        let cancelled = runtime_dir.join("cancel.json").exists();
        if timed_out || exit != Some(0) {
            if final_exit == Some(0) {
                final_exit = exit;
            }
            final_timed_out |= timed_out;
            if !no_fail_fast || timed_out || cancelled {
                break;
            }
        } else if cancelled {
            break;
        }
    }
    for artifact in &mut artifacts {
        let path = worktree.join(&artifact.path);
        artifact.unchanged_after_run = artifact_matches_digest(&path, artifact.digest);
    }
    crate::envelope_io::write_json_atomic(runtime_dir.join("gate-artifacts.json"), &artifacts)?;
    let verified = artifacts
        .iter()
        .all(|artifact| artifact.unchanged_after_run);
    Ok((
        final_exit,
        final_timed_out,
        Some(artifacts),
        Some(true),
        Some(verified),
        stragglers_killed,
    ))
}

#[allow(clippy::too_many_arguments)]
fn run_worktree_exec(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    runtime_dir: &Path,
    command_text: &str,
    required_env: &[(String, String)],
    packages: &[String],
    stdout_log: &mut File,
    stderr_log: &mut File,
) -> io::Result<GateRunResult> {
    let mut argv = command_text
        .split_ascii_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if argv.is_empty()
        || argv.iter().any(|part| {
            part.chars().any(|character| {
                matches!(
                    character,
                    ';' | '|' | '&' | '<' | '>' | '$' | '`' | '\'' | '"'
                )
            })
        })
    {
        gate_diagnostic(
            stderr_log,
            "WorktreeExec command is empty or contains shell syntax",
        )?;
        return Ok((Some(101), false, None, None, Some(false), 0));
    }
    let worktree = launch
        .worktree_path
        .as_deref()
        .ok_or_else(|| invalid_input("WorktreeExec requires worktree_path"))?;
    let root = PathBuf::from(worktree).canonicalize()?;
    let entry = PathBuf::from(&argv[0]);
    if entry.is_absolute() {
        gate_diagnostic(
            stderr_log,
            "WorktreeExec entry must be relative to the worktree",
        )?;
        return Ok((Some(101), false, None, None, Some(false), 0));
    }
    let entry_path = root.join(&entry).canonicalize()?;
    if !canonical_path_is_within(&entry_path, &root) || !entry_path.is_file() {
        gate_diagnostic(
            stderr_log,
            "WorktreeExec entry is outside the worktree or is not a regular file",
        )?;
        return Ok((Some(101), false, None, None, Some(false), 0));
    }
    let baseline = read_baseline(runtime_dir, launch)?;
    let Some(relative) = canonical_relative_path(&entry_path, &root) else {
        gate_diagnostic(
            stderr_log,
            "WorktreeExec entry has no relative worktree path",
        )?;
        return Ok((Some(101), false, None, None, Some(false), 0));
    };
    let Some(baseline_entry) = baseline
        .iter()
        .find(|item| same_relative_path(&item.path, &relative))
    else {
        gate_diagnostic(
            stderr_log,
            "WorktreeExec entry is absent from the checkout baseline",
        )?;
        return Ok((Some(101), false, None, None, Some(false), 0));
    };
    let digest = crate::envelope_io::digest_limited_nofollow(&entry_path, 64 * 1024 * 1024)?;
    if digest != baseline_entry.digest || packages.is_empty() {
        gate_diagnostic(stderr_log, "WorktreeExec entry differs from the checkout baseline or package declarations are empty")?;
        return Ok((Some(101), false, None, None, Some(false), 0));
    }
    argv.remove(0);
    let Some(python) = config.toolchain_executables.get("python3") else {
        gate_diagnostic(
            stderr_log,
            "WorktreeExec requires toolchain_executables.python3",
        )?;
        return Ok((Some(101), false, None, None, Some(false), 0));
    };
    let (evidence_read, evidence_write, evidence_handle) = crate::platform::create_evidence_pipe()?;
    let reader = thread::spawn(move || {
        let file = evidence_read;
        let mut bytes = Vec::new();
        let _ = file
            .take((MAX_EVIDENCE_BYTES + 1) as u64)
            .read_to_end(&mut bytes);
        bytes
    });
    let mut command = Command::new(python);
    configure_command(&mut command, launch, config, required_env)?;
    command
        .arg("-B")
        .arg("-c")
        .arg(WORKTREE_BOOTSTRAP)
        .arg(&entry_path)
        .args(&argv)
        .current_dir(&root)
        .env("THALA_GATE_EVIDENCE_FD", evidence_handle)
        .env("THALA_GATE_WORKTREE", &root)
        .env(
            "THALA_GATE_PACKAGES",
            serde_json::to_string(packages).map_err(invalid_data)?,
        );
    let (exit, timed_out, output, stragglers_killed) = run_capture(
        command,
        launch,
        config.straggler_grace_secs,
        runtime_dir,
        stderr_log,
    )?;
    drop(evidence_write);
    stdout_log.write_all(&output)?;
    let evidence = reader.join().unwrap_or_default();
    if evidence.is_empty() || evidence.len() > MAX_EVIDENCE_BYTES {
        gate_diagnostic(
            stderr_log,
            "WorktreeExec evidence is missing or exceeds one MiB",
        )?;
        crate::envelope_io::write_json_atomic(
            runtime_dir.join("gate-artifacts.json"),
            &serde_json::json!({"diagnostic":"missing or oversized evidence"}),
        )?;
        return Ok((
            if timed_out { None } else { exit },
            timed_out,
            None,
            None,
            Some(false),
            stragglers_killed,
        ));
    }
    let mut observation: serde_json::Value = match serde_json::from_slice(&evidence) {
        Ok(value) => value,
        Err(error) => {
            gate_diagnostic(
                stderr_log,
                format_args!("WorktreeExec evidence is invalid JSON: {error}"),
            )?;
            crate::envelope_io::write_json_atomic(
                runtime_dir.join("gate-artifacts.json"),
                &serde_json::json!({"diagnostic":error.to_string()}),
            )?;
            return Ok((
                if timed_out { None } else { exit },
                timed_out,
                None,
                None,
                Some(false),
                stragglers_killed,
            ));
        }
    };
    normalize_observation_paths(&mut observation);
    let loaded = observation
        .get("packages")
        .and_then(serde_json::Value::as_object);
    let packages_loaded = loaded.is_some_and(|loaded| {
        packages.iter().all(|package| {
            loaded
                .get(package)
                .and_then(serde_json::Value::as_str)
                .is_some_and(|path| {
                    Path::new(path)
                        .canonicalize()
                        .is_ok_and(|path| canonical_path_is_within(&path, &root))
                })
        })
    });
    let no_python_child = observation
        .get("python_child_spawned")
        .and_then(serde_json::Value::as_bool)
        == Some(false);
    let unchanged = crate::envelope_io::digest_limited_nofollow(&entry_path, 64 * 1024 * 1024)
        .is_ok_and(|after| after == digest);
    let artifact = ExecutedArtifact {
        path: relative,
        digest,
        unchanged_after_run: unchanged,
    };
    let verified = packages_loaded && no_python_child && unchanged;
    if !verified {
        gate_diagnostic(stderr_log, format_args!(
            "WorktreeExec verification failed: packages_loaded={packages_loaded} no_python_child={no_python_child} entry_unchanged={unchanged}"
        ))?;
    }
    crate::envelope_io::write_json_atomic(
        runtime_dir.join("gate-artifacts.json"),
        &serde_json::json!({
            "observation": observation,
            "executed_artifacts": [artifact.clone()],
            "artifacts_verified": verified,
        }),
    )?;
    Ok((
        if timed_out { None } else { exit },
        timed_out,
        Some(vec![artifact]),
        None,
        Some(verified),
        stragglers_killed,
    ))
}

fn artifact_matches_digest(path: &Path, expected: thala_domain::digest::Digest) -> bool {
    crate::envelope_io::digest_limited_nofollow(path, 512 * 1024 * 1024)
        .is_ok_and(|digest| digest == expected)
}

fn normalize_observation_paths(observation: &mut serde_json::Value) {
    #[cfg(windows)]
    for field in ["packages", "diagnostic"] {
        let Some(paths) = observation
            .get_mut(field)
            .and_then(serde_json::Value::as_object_mut)
        else {
            continue;
        };
        for value in paths.values_mut() {
            let Some(path) = value.as_str() else {
                continue;
            };
            if let Ok(canonical) =
                crate::config::canonical_windows_path_for_display(Path::new(path))
            {
                *value = serde_json::Value::String(canonical.to_string_lossy().into_owned());
            }
        }
    }
    #[cfg(not(windows))]
    let _ = observation;
}

fn configure_command(
    command: &mut Command,
    launch: &LaunchRecord,
    config: &DaemonConfig,
    required_env: &[(String, String)],
) -> io::Result<()> {
    crate::wrapper::configure_job_environment(command, launch, config, required_env)
}

fn read_baseline(
    runtime_dir: &Path,
    launch: &LaunchRecord,
) -> io::Result<Vec<thala_domain::job::TrackedFileBaseline>> {
    let baseline: Vec<thala_domain::job::TrackedFileBaseline> =
        crate::envelope_io::read_json(runtime_dir.join("baseline.json"))?;
    if launch.checkout_baseline_digest != Some(thala_domain::digest::Digest::of_slice(&baseline)) {
        return Err(invalid_data(
            "checkout baseline digest does not match launch record",
        ));
    }
    Ok(baseline)
}

fn run_capture(
    command: Command,
    launch: &LaunchRecord,
    straggler_grace_secs: u64,
    runtime_dir: &Path,
    stderr_log: &mut File,
) -> io::Result<(Option<i32>, bool, Vec<u8>, u32)> {
    run_capture_with_adopted_reaping(
        command,
        launch,
        straggler_grace_secs,
        runtime_dir,
        stderr_log,
        false,
    )
}

fn run_capture_with_adopted_reaping(
    mut command: Command,
    launch: &LaunchRecord,
    straggler_grace_secs: u64,
    runtime_dir: &Path,
    stderr_log: &mut File,
    reap_during_run: bool,
) -> io::Result<(Option<i32>, bool, Vec<u8>, u32)> {
    #[cfg(not(target_os = "linux"))]
    let _ = reap_during_run;
    let (capture_path, capture) = create_capture_file(runtime_dir)?;
    command
        .stdout(Stdio::from(capture.try_clone()?))
        .stderr(Stdio::from(stderr_log.try_clone()?))
        .stdin(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_file(&capture_path);
            return Err(crate::platform::command_spawn_error(
                &command,
                runtime_dir,
                error,
            ));
        }
    };
    let deadline = Instant::now() + Duration::from_secs(launch.timeout_secs.max(1));
    let (status, timed_out) = crate::platform::wait_for_child(&mut child, deadline, |_pid| {
        #[cfg(target_os = "linux")]
        if reap_during_run {
            crate::platform::unix::reap_capture_adopted_children(&launch.nonce, _pid)?;
        }
        Ok(())
    })?;
    let stragglers_killed =
        crate::platform::reap_current_tree_stragglers(launch, straggler_grace_secs)?;
    if timed_out || !status.is_some_and(|status| status.success()) {
        gate_diagnostic(
            stderr_log,
            format_args!(
                "process failed: executable={} cwd={} status={status:?} timed_out={timed_out}",
                Path::new(command.get_program()).display(),
                command
                    .get_current_dir()
                    .unwrap_or_else(|| Path::new("."))
                    .display(),
            ),
        )?;
    }
    capture.sync_all()?;
    drop(capture);
    let output = crate::envelope_io::read_limited_nofollow(&capture_path, MAX_CAPTURE_BYTES);
    let _ = fs::remove_file(capture_path);
    Ok((
        status.and_then(|status| status.code()),
        timed_out,
        output?,
        stragglers_killed,
    ))
}

fn gate_diagnostic(stderr_log: &mut File, message: impl std::fmt::Display) -> io::Result<()> {
    writeln!(stderr_log, "[thala gate] {message}")?;
    stderr_log.flush()
}

fn create_capture_file(runtime_dir: &Path) -> io::Result<(PathBuf, File)> {
    for _ in 0..16 {
        let sequence = CAPTURE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = runtime_dir.join(format!(
            "gate-capture-{}-{sequence}.tmp",
            std::process::id()
        ));
        let mut options = OpenOptions::new();
        options.write(true).read(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate gate capture file",
    ))
}

fn invalid_input(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn invalid_data(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

fn canonical_path_is_within(path: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let path = path
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        let root = root
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        path == root
            || path
                .strip_prefix(&root)
                .is_some_and(|tail| tail.starts_with('\\'))
    }
    #[cfg(not(windows))]
    {
        path.starts_with(root)
    }
}

fn canonical_relative_path(path: &Path, root: &Path) -> Option<String> {
    if !canonical_path_is_within(path, root) || path == root {
        return None;
    }
    #[cfg(windows)]
    {
        let path_text = path.to_string_lossy().replace('/', "\\");
        let root_text = root
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_owned();
        let tail = path_text.get(root_text.len()..)?.trim_start_matches('\\');
        Some(tail.replace('\\', "/"))
    }
    #[cfg(not(windows))]
    {
        path.strip_prefix(root)
            .ok()
            .map(|relative| relative.to_string_lossy().replace('\\', "/"))
    }
}

fn tracked_paths(
    baseline: &[thala_domain::job::TrackedFileBaseline],
    queries: usize,
) -> impl Fn(&str) -> bool + Copy + '_ {
    // Windows 仍須處理分隔符與大小寫。逐位元組比對的平台先核對 Git 路徑順序。
    let sorted = cfg!(not(windows))
        && queries > 1
        && baseline.windows(2).all(|pair| pair[0].path <= pair[1].path);
    move |path| {
        if sorted {
            baseline
                .binary_search_by(|entry| entry.path.as_str().cmp(path))
                .is_ok()
        } else {
            baseline
                .iter()
                .any(|entry| same_relative_path(&entry.path, path))
        }
    }
}

fn same_relative_path(left: &str, right: &str) -> bool {
    #[cfg(windows)]
    {
        left.replace('\\', "/")
            .eq_ignore_ascii_case(&right.replace('\\', "/"))
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

// Only test-support exposes the private capture loop to isolated integration fixtures.
#[cfg(all(feature = "test-support", target_os = "linux"))]
#[doc(hidden)]
pub fn capture_with_adopted_reaping_for_test(
    command: Command,
    launch: &LaunchRecord,
    runtime_dir: &Path,
    stderr_log: &mut File,
) -> io::Result<(Option<i32>, bool, Vec<u8>, u32)> {
    run_capture_with_adopted_reaping(command, launch, 1, runtime_dir, stderr_log, true)
}

#[cfg(test)]
mod path_tests {
    #[test]
    fn tracked_paths_preserve_unsorted_duplicates_and_platform_rules() {
        let mut files =
            ["a", "b/c", "b/c", "z", "目錄/d"].map(|path| thala_domain::job::TrackedFileBaseline {
                path: path.to_owned(),
                mode: 0o644,
                digest: thala_domain::digest::Digest([1; 32]),
            });
        for _ in 0..2 {
            for queries in [1, 5] {
                let tracked = super::tracked_paths(&files, queries);
                for entry in &files {
                    assert!(tracked(&entry.path));
                }
                for missing in ["", "b", "b/cd", "z/a", "目錄"] {
                    assert!(!tracked(missing));
                }
                assert_eq!(tracked("B/c"), cfg!(windows));
                assert_eq!(tracked(r"b\c"), cfg!(windows));
            }
            files.reverse();
        }
    }
}
