"""以 unittest 的測試類別為單位，平行執行離線測試。"""

import importlib.util
import os
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor


def worker_count():
    if sys.platform != "linux" or os.environ.get("RUST_TEST_THREADS") == "1":
        return 1
    cpus = len(os.sched_getaffinity(0))
    # 每組還會啟動多個子程序，同時執行的組數最多用可用 CPU 數的一半。
    return min(8, cpus // 2) if cpus >= 8 else 1


def main(script):
    command = [sys.executable, "-I", script]
    workers = worker_count()
    if workers == 1:
        os.execv(sys.executable, command)

    # 只用候選檔案探索測試。各類別仍以原檔為主程式，一次執行整個類別。
    spec = importlib.util.spec_from_file_location("regressions", script)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    suite = unittest.defaultTestLoader.loadTestsFromModule(module)
    if not suite.countTestCases():
        return 5  # 與 unittest.main 一致，零案例不可通過。
    classes = sorted(suite, key=lambda part: part.countTestCases(), reverse=True)

    def run(part):
        names = [case.id().removeprefix(module.__name__ + ".") for case in part]
        with tempfile.TemporaryDirectory() as home:
            return subprocess.run(
                [*command, *names],
                env={**os.environ, "HOME": home}, stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT, check=False,
            )

    failed = False
    with ThreadPoolExecutor(max_workers=workers) as pool:
        for result in pool.map(run, (part for part in classes if part.countTestCases())):
            sys.stderr.buffer.write(result.stdout)
            if result.returncode:
                failed = True
    return int(failed)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
