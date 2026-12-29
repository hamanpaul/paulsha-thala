"""在拋棄式 HOME 執行候選版，保留每次命令的輸出、狀態與計時。"""

from __future__ import annotations

import hashlib
import json
import math
import os
import select
import shutil
import signal
import subprocess
import time
from dataclasses import asdict, dataclass
from pathlib import Path

from testpilot.api import OutcomeUnknown


class CheckFailed(Exception):
    """待測程式或輸出的驗證失敗。"""


def check(condition: bool, reason: str) -> None:
    if not condition:
        raise CheckFailed(reason)


def environment(home: Path) -> dict[str, str]:
    # 保留工具鏈及依賴快取。測試不繼承使用者設定、認證或跳過等待的開關。
    env = {
        key: os.environ[key]
        for key in (
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER",
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER",
            "CC_x86_64_unknown_linux_gnu",
            "AR_x86_64_unknown_linux_gnu",
            "PATH",
            "CARGO_BUILD_JOBS",
            "CARGO_NET_OFFLINE",
            "RUSTUP_TOOLCHAIN",
            "RUST_TEST_THREADS",
            "PROPTEST_CASES",
            "LD_LIBRARY_PATH",
            "TERM",
        )
        if key in os.environ
    }
    for key, default in (("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")):
        env[key] = os.environ.get(key) or str(Path.home() / default)
    home.mkdir(parents=True, exist_ok=True)
    # 容器回歸使用 tempfile 模擬 /tmp/m5-finalize.XXXXXX，必須保留原路徑層級。
    env.update(
        HOME=str(home),
        TMPDIR="/tmp",
        LC_ALL="C.UTF-8",
        PYTHONDONTWRITEBYTECODE="1",
        GIT_TERMINAL_PROMPT="0",
        GIT_CONFIG_NOSYSTEM="1",
    )
    return env


@dataclass(frozen=True)
class Sample:
    exit_code: int
    elapsed_ns: int
    user_s: float
    system_s: float
    peak_rss_kib: int
    stdout: Path
    stderr: Path

    def text(self) -> str:
        return self.stdout.read_text(errors="replace")

    def metrics(self) -> dict:
        return {
            k: (v.name if isinstance(v, Path) else v) for k, v in asdict(self).items()
        }


def cargo_target(root: Path) -> Path:
    # 兩份 checkout 的相對來源路徑、檔名和時間戳可能相同。各自保留 Cargo 產物。
    root = root.resolve()
    local = root / "target"
    target = Path(os.environ.get("THALA_TESTPILOT_TARGET") or local).resolve()
    if target == local:
        return target
    key = hashlib.sha256(os.fsencode(root)).hexdigest()[:20]
    return target / "testpilot-worktrees" / key


class Run:
    def __init__(self, root: Path, scratch: Path, artifacts: Path, timeout: float):
        self.root = root
        self.work = scratch
        self.out = artifacts
        self.end = time.monotonic() + timeout
        self.env = environment(scratch / "home")
        self.target = cargo_target(root)
        self.env["CARGO_TARGET_DIR"] = str(self.target)
        self.out.mkdir(parents=True, exist_ok=True)
        self.samples = []

    @property
    def next_stdout(self) -> Path:
        return self.out / f"{len(self.samples) + 1:03}.out"

    def run(
        self,
        *args: str | Path,
        cwd: Path | None = None,
        stdin: Path | None = None,
        env: dict | None = None,
        require_success: bool = True,
        merge: bool = False,
        limit: float | None = None,
        observe=None,
    ) -> Sample:
        stdout = self.next_stdout
        name = stdout.stem
        stderr = self.out / f"{name}.err"
        timing = self.out / f"{name}.time"
        command = [str(a) for a in args]
        if shutil.which(command[0], path=self.env["PATH"]) is None:
            raise FileNotFoundError(f"缺少執行檔 {Path(command[0]).name}")
        seconds = self.end - time.monotonic()
        if limit is not None:
            seconds = min(seconds, limit)
        if seconds <= 0:
            raise TimeoutError("已用完步驟時間，尚未開始下一個命令")
        with (
            (stdin or Path(os.devnull)).open("rb") as src,
            stdout.open("wb") as dst,
            stderr.open("wb") as err,
        ):
            start = time.perf_counter_ns()
            proc = subprocess.Popen(
                [
                    "/usr/bin/time",
                    "-q",
                    "-f",
                    "%U %S %M",
                    "-o",
                    str(timing),
                    "--",
                    *command,
                ],
                cwd=cwd or self.root,
                env=self.env | (env or {}),
                stdin=src,
                stdout=dst,
                stderr=subprocess.STDOUT if merge else err,
                start_new_session=True,
                umask=0o022,
            )
            try:
                if observe is not None:
                    deadline = time.monotonic() + seconds
                    while proc.poll() is None:
                        if time.monotonic() >= deadline:
                            raise subprocess.TimeoutExpired(command, seconds)
                        observe(proc.pid)
                        time.sleep(0.004)
                    rc = proc.returncode
                else:
                    # Linux 的 wait(timeout) 會退避輪詢，短工作容易被多算數毫秒。
                    if hasattr(os, "pidfd_open"):
                        try:
                            fd = os.pidfd_open(proc.pid)
                        except OSError:
                            rc = proc.wait(timeout=seconds)
                        else:
                            try:
                                poller = select.poll()
                                poller.register(fd, select.POLLIN)
                                if not poller.poll(math.ceil(seconds * 1000)):
                                    raise subprocess.TimeoutExpired(command, seconds)
                                rc = proc.wait()
                            finally:
                                os.close(fd)
                    else:
                        rc = proc.wait(timeout=seconds)
            except BaseException as exc:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                proc.wait()
                if not isinstance(exc, (subprocess.TimeoutExpired, KeyboardInterrupt)):
                    raise
                raise OutcomeUnknown(f"{name} 執行逾時或中斷，結果未確認") from exc
            elapsed_ns = time.perf_counter_ns() - start
        if rc < 0 or 128 < rc <= 128 + signal.SIGRTMAX:
            raise OutcomeUnknown(f"{name} 執行中斷，exit={rc}")
        user, system, rss = timing.read_text().split()
        sample = Sample(
            rc, elapsed_ns, float(user), float(system), int(rss), stdout, stderr
        )
        self.samples.append(sample)
        with (self.out / "commands.jsonl").open("a") as log:
            print(
                json.dumps({"argv": command, **sample.metrics()}, ensure_ascii=False),
                file=log,
            )
        if require_success:
            check(
                rc == 0,
                f"{name} {Path(command[0]).name} exit={rc}，請查閱 {name}.out 與 {name}.err",
            )
        return sample
