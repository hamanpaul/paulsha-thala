"""thala 衛生 gate（M5 出關整合修正包 P11，owner R87）。

由 worktree-exec runner 經入口 `run.py` 執行，cwd 是 gate 的 worktree。依序檢查：

1. `cargo fmt --all -- --check`
2. `cargo test --workspace --locked [--features <F>] --no-run`（只編譯不執行）
3. 帶 `--clippy` 時：`cargo clippy --workspace --all-targets --locked -- -D warnings`
   （第 2 步失敗時略過，避免重複回報同一批編譯錯誤）

全部通過以 0 結束；任一步失敗以 1 結束（參數錯誤為 2）。失敗摘要寫成
`test hygiene/<步驟> <檔案或錯誤摘要> ... FAILED` 行輸出到 stdout，這是 harvest
擷取 gate findings 的格式（`crates/thala-daemon/src/harvest.rs` 的 `fill_gate_findings`：
以 `test ` 開頭、以 ` FAILED` 結尾的行，最多 20 筆、合計 2048 位元組、每筆 512 字元）。
每一步的摘要行有上限，完整的工具輸出（有界）轉錄到 stderr。

限制（worktree-exec 契約，`crates/thala-daemon/src/gate_runner.rs` 的 `run_worktree_exec`）：
不得啟動 python 或 shell 子程序（不用 shell=True、os.system、sys.executable），
cargo 必須能由子程序的 PATH 解析；本模組不寫 evidence，evidence 由 runner 的 bootstrap 寫。
"""

import json
import os
import re
import shutil
import subprocess
import sys
import threading
import time

# 每一步最多寫幾行 finding（另加一行「另有 N 項」），每行摘要最多幾個字元。
STEP_FINDING_LIMIT = 4
FINDING_TEXT_LIMIT = 120
# 每一步轉錄到 stderr 的工具輸出上限。
TRANSCRIPT_LINE_LIMIT = 400
TRANSCRIPT_LINE_CHARS = 2000
# 單行讀取上限；超過的部分捨棄，避免無界記憶體。
READ_LINE_LIMIT = 1024 * 1024
# 保留的編譯錯誤數上限（只用來產生摘要與轉錄）。
DIAGNOSTIC_LIMIT = 200

_ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
_FMT_DIFF = re.compile(r"^Diff in (?P<path>.+?)(?::(?P<line>\d+):| at line (?P<legacy>\d+):)\s*$")


def _log(message):
    sys.stderr.write("[thala hygiene] " + message + "\n")
    sys.stderr.flush()


def _clip(text, limit):
    text = " ".join(str(text).split())
    if len(text) > limit:
        return text[: limit - 1] + "…"
    return text


def _relative(path, worktree):
    if not path:
        return path
    try:
        real = os.path.realpath(path if os.path.isabs(path) else os.path.join(worktree, path))
        if real == worktree or real.startswith(worktree + os.sep):
            return os.path.relpath(real, worktree).replace(os.sep, "/")
    except (OSError, ValueError):
        pass
    return path


class Report:
    """收集每一步的 finding 摘要並以 harvest 可擷取的格式輸出。"""

    def __init__(self):
        self.failed_steps = []

    def fail(self, step, summaries):
        self.failed_steps.append(step)
        unique = []
        for summary in summaries:
            summary = _clip(summary, FINDING_TEXT_LIMIT)
            if summary and summary not in unique:
                unique.append(summary)
        if not unique:
            unique = ["失敗但沒有可解析的摘要，詳見 stderr"]
        for summary in unique[:STEP_FINDING_LIMIT]:
            self._finding(step, summary)
        if len(unique) > STEP_FINDING_LIMIT:
            self._finding(step, "另有 {} 項，詳見 stderr".format(len(unique) - STEP_FINDING_LIMIT))

    @staticmethod
    def _finding(step, summary):
        sys.stdout.write("test hygiene/{} {} ... FAILED\n".format(step, summary))
        sys.stdout.flush()


class Transcript:
    """有界地把工具輸出轉錄到 stderr。"""

    def __init__(self, step):
        self.step = step
        self.lines = 0
        self.dropped = 0
        self.lock = threading.Lock()

    def write(self, line):
        with self.lock:
            if self.lines >= TRANSCRIPT_LINE_LIMIT:
                self.dropped += 1
                return
            self.lines += 1
            sys.stderr.write(line[:TRANSCRIPT_LINE_CHARS] + "\n")

    def close(self):
        with self.lock:
            if self.dropped:
                _log("{}：另有 {} 行輸出未轉錄".format(self.step, self.dropped))
            sys.stderr.flush()


def _read_lines(stream, handle):
    while True:
        raw = stream.readline(READ_LINE_LIMIT)
        if not raw:
            return
        if not raw.endswith(b"\n"):
            # 超長的行：捨棄到下一個換行為止。
            while True:
                rest = stream.readline(READ_LINE_LIMIT)
                if not rest or rest.endswith(b"\n"):
                    break
        handle(_ANSI.sub("", raw.decode("utf-8", "replace").rstrip("\r\n")))


def _run(argv, worktree, on_stdout, on_stderr):
    """執行 native 子程序（不經 shell）；stdout 與 stderr 逐行交給回呼。"""
    process = subprocess.Popen(
        argv,
        cwd=worktree,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    reader = threading.Thread(target=_read_lines, args=(process.stderr, on_stderr))
    reader.daemon = True
    reader.start()
    _read_lines(process.stdout, on_stdout)
    process.wait()
    reader.join()
    return process.returncode


def _error_lines(lines):
    """cargo／rustfmt 自身的錯誤（不是 rustc 診斷），例如 lock 檔、feature 或工具缺漏。"""
    return [line.strip() for line in lines if line.strip().lower().startswith("error")]


def _step_fmt(cargo, worktree, report):
    transcript = Transcript("fmt")
    files = []
    stderr_lines = []

    def on_stdout(line):
        transcript.write(line)
        match = _FMT_DIFF.match(line)
        if match:
            path = _relative(match.group("path"), worktree)
            if path not in files:
                files.append(path)

    def on_stderr(line):
        transcript.write(line)
        if len(stderr_lines) < DIAGNOSTIC_LIMIT:
            stderr_lines.append(line)

    status = _run([cargo, "fmt", "--all", "--", "--check"], worktree, on_stdout, on_stderr)
    transcript.close()
    if status == 0:
        return True
    summaries = ["{} 未經 rustfmt 格式化".format(path) for path in files]
    if not summaries:
        summaries = _error_lines(stderr_lines) or [
            "cargo fmt 以 exit {} 結束".format(status)
        ]
    report.fail("fmt", summaries)
    return False


def _diagnostic_summary(message, worktree):
    text = (message.get("message") or "").strip()
    spans = [span for span in message.get("spans") or [] if span.get("is_primary")]
    if spans:
        span = spans[0]
        location = "{}:{}".format(
            _relative(span.get("file_name") or "", worktree), span.get("line_start")
        )
        return "{}: {}".format(location, text)
    return text


def _step_cargo_json(step, argv, worktree, report):
    """以 `--message-format=json` 執行 cargo，摘要 error 等級的 rustc 診斷。"""
    transcript = Transcript(step)
    diagnostics = []
    stderr_lines = []
    finished = {"success": None}

    def on_stdout(line):
        try:
            message = json.loads(line)
        except ValueError:
            transcript.write(line)
            return
        if not isinstance(message, dict):
            return
        reason = message.get("reason")
        if reason == "build-finished":
            finished["success"] = message.get("success")
        elif reason == "compiler-message":
            body = message.get("message") or {}
            level = body.get("level") or ""
            if not level.startswith("error"):
                return
            rendered = body.get("rendered") or body.get("message") or ""
            for rendered_line in rendered.rstrip("\n").split("\n"):
                transcript.write(rendered_line)
            text = (body.get("message") or "").strip()
            if not body.get("spans") and text.startswith("aborting due to"):
                return
            if len(diagnostics) < DIAGNOSTIC_LIMIT:
                diagnostics.append(_diagnostic_summary(body, worktree))

    def on_stderr(line):
        transcript.write(line)
        if len(stderr_lines) < DIAGNOSTIC_LIMIT:
            stderr_lines.append(line)

    status = _run(argv, worktree, on_stdout, on_stderr)
    transcript.close()
    if status == 0 and finished["success"] is not False:
        return True
    summaries = list(diagnostics)
    if not summaries:
        summaries = [
            line for line in _error_lines(stderr_lines) if not line.startswith("error: could not compile")
        ] or _error_lines(stderr_lines) or ["cargo 以 exit {} 結束".format(status)]
    report.fail(step, summaries)
    return False


def _parse_arguments(arguments):
    features = []
    clippy = False
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument == "--features":
            if index + 1 >= len(arguments) or arguments[index + 1].startswith("--"):
                raise ValueError("--features 需要一個值")
            features.append(arguments[index + 1])
            index += 2
            continue
        if argument.startswith("--features="):
            value = argument.split("=", 1)[1]
            if not value:
                raise ValueError("--features 需要一個值")
            features.append(value)
        elif argument == "--clippy":
            clippy = True
        else:
            raise ValueError("不支援的參數 {}".format(argument))
        index += 1
    return features, clippy


def main(arguments):
    report = Report()
    try:
        features, clippy = _parse_arguments(arguments)
    except ValueError as error:
        report.fail("arguments", [str(error)])
        return 2
    worktree = os.path.realpath(os.environ.get("THALA_GATE_WORKTREE") or os.getcwd())
    cargo = shutil.which("cargo")
    if cargo is None:
        # 不啟動任何子程序：找不到的執行檔會被 runner 視為可能的 python 子程序。
        report.fail("setup", ["PATH 內找不到 cargo"])
        return 1
    feature_argument = ",".join(features)
    build_step = "build[{}]".format(feature_argument) if feature_argument else "build"
    build_argv = [cargo, "test", "--workspace", "--locked"]
    if feature_argument:
        build_argv += ["--features", feature_argument]
    build_argv += ["--no-run", "--message-format=json"]
    clippy_argv = [
        cargo,
        "clippy",
        "--workspace",
        "--all-targets",
        "--locked",
        "--message-format=json",
        "--",
        "-D",
        "warnings",
    ]

    timings = []

    def timed(name, action):
        started = time.monotonic()
        passed = action()
        elapsed = time.monotonic() - started
        timings.append((name, passed, elapsed))
        sys.stdout.write(
            "[thala hygiene] {}：{}（{:.1f} 秒）\n".format(name, "通過" if passed else "失敗", elapsed)
        )
        sys.stdout.flush()
        return passed

    timed("fmt", lambda: _step_fmt(cargo, worktree, report))
    built = timed(build_step, lambda: _step_cargo_json(build_step, build_argv, worktree, report))
    if clippy:
        if built:
            timed("clippy", lambda: _step_cargo_json("clippy", clippy_argv, worktree, report))
        else:
            sys.stdout.write("[thala hygiene] clippy：因 {} 失敗而略過\n".format(build_step))
    sys.stdout.write(
        "[thala hygiene] 結果：{}\n".format(
            "通過" if not report.failed_steps else "失敗（{}）".format("、".join(report.failed_steps))
        )
    )
    sys.stdout.flush()
    return 0 if not report.failed_steps else 1
