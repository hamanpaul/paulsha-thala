"""讓獨立的 Cargo 測試執行檔並行。各執行檔內仍由原本的測試框架執行全部案例。"""

import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path


def groups(artifacts, slow):
    tests = set()
    for artifact in artifacts:
        if artifact["reason"] != "compiler-artifact" or not artifact.get("executable"):
            continue
        if not artifact["profile"]["test"]:
            continue
        target = artifact["target"]
        if target["kind"] == ["test"]:
            tests.add(target["name"])
        elif target["kind"] not in (["lib"], ["bin"]):
            # 若將來納入其他類型的測試，交回 Cargo 完整執行。
            return [[]]
    if not tests:
        return [[]]

    # --workspace --test 會涵蓋各 crate 的同名目標。慢測試先排，其他目標分批攤平 Cargo 啟動成本。
    batches = [["--lib"], ["--bins"]]
    # 函式庫測試一開始會量派工延遲。先讓離線腳本、跨程序等待和它並行，
    # 大量寫 SQLite 的測試仍排在一般批次之前，錯開這段取樣。
    for name in (
        *(name for name in slow if name not in {"github_refresh", "m5_trial_gate"}),
        "m5_egress_capture_scripts",
        "m5_pair_run_script",
        "wp14d_r4_scripts",
        "m5_report",
        "wp12b_r6_rulings",
        "lifecycle",
        *slow,
        "dual_writer",
        "regression",
        "invalidation_matrix",
        "wp7_r11_rulings",
        # 這三個目標各有約十秒的等待，留在字母排序末段會串在同批的其他測試後。
        "m6_agy_quota",
        "trust",
        "wp5_periodic",
    ):
        if name in tests:
            tests.remove(name)
            batches.append(["--test", name])
    names = sorted(tests)
    for start in range(0, len(names), 8):
        batches.append([arg for name in names[start:start + 8] for arg in ("--test", name)])
    batches.append(["--doc"])
    return batches


def slow_tests():
    # 這份清單只影響排程，沒有清單時同樣執行每個測試目標。
    try:
        gate = json.loads(Path(".thala/gates/integration-slow.json").read_text(encoding="utf-8"))
        words = shlex.split(gate["how_to_execute"])
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return []
    return [name for flag, name in zip(words, words[1:]) if flag == "--test"]


def worker_count():
    # 每批內部還會並行執行 libtest，保留 CPU 給需要準時喚醒的測試。
    if sys.platform != "linux":
        return 1
    return max(1, min(12, len(os.sched_getaffinity(0)) * 3 // 5))


def main(cargo):
    workers = worker_count()
    if workers < 2 or os.environ.get("RUST_TEST_THREADS") == "1":
        return subprocess.call(cargo)

    # libtest 參數只在實際執行時傳遞。建置階段不可將 --no-run 放到 -- 之後。
    split = cargo.index("--") if "--" in cargo else len(cargo)
    cargo, harness = cargo[:split], cargo[split:]
    # 不自行推算 feature 或讀取 target/ 舊產物。以這次 Cargo 建置的清單為準。
    build = subprocess.run(
        [*cargo, "--no-run", "--message-format=json-render-diagnostics"], stdout=subprocess.PIPE
    )
    if build.returncode:
        return build.returncode
    batches = groups(map(json.loads, build.stdout.splitlines()), slow_tests())
    output = threading.Lock()
    alone = ["--test", "github_refresh"]

    # release 可在等還原鎖時準備獨立資料庫。github_refresh 內有三個監控延遲
    # 測試，錯開 daemon 及 job 的啟動。
    limits = {("--lib",): 10, ("--test", "release"): 6, ("--test", "github_refresh"): 2}

    def run(batch):
        env = os.environ.copy()
        limit = limits.get(tuple(batch), 3)
        env.setdefault("RUST_TEST_THREADS", str(min(workers, limit)))
        # 各批完成時整段印出，避免不同測試的錯誤訊息交錯。逾時中斷時，只有開始
        # 而沒有結束的就是未完成的批次。
        name = " ".join(batch)
        print(f"開始 {name}", file=sys.stderr, flush=True)
        with tempfile.TemporaryFile() as log:
            status = subprocess.call([*cargo, *batch, *harness], env=env, stdout=log, stderr=subprocess.STDOUT)
            log.seek(0)
            with output:
                shutil.copyfileobj(log, sys.stdout.buffer)
                sys.stdout.buffer.flush()
                print(f"結束 {name}，結束碼 {status}", file=sys.stderr, flush=True)
            return status

    with ThreadPoolExecutor(max_workers=workers) as pool:
        # 收齊所有結果才判定成敗，保持 --no-fail-fast。
        statuses = list(pool.map(run, [batch for batch in batches if batch != alone]))
    # 監控延遲以同一個 daemon 的基準比較。CPU 少時，中途開始的其他批次會拉高延遲。
    statuses += [run(batch) for batch in batches if batch == alone]
    return next((status for status in statuses if status), 0)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
