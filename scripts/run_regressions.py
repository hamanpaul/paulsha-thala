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


def group_cost(part):
    # 只影響啟動順序，類別、方法與 subTest 仍由原腳本完整執行。
    scenarios = getattr(type(next(iter(part))), "SCENARIOS", ())
    return part.countTestCases() * max(1, len(scenarios))


def regression_groups(classes):
    for part in classes:
        # 只有明確標示、無共用初始化或清理的類別才逐方法執行。
        cls = type(next(iter(part)))
        if vars(cls).get("PARALLEL_METHODS", False):
            for case in part:
                yield (case,)
        else:
            yield part


def main(script):
    command = [sys.executable, "-I", script]
    workers = worker_count()
    if workers == 1:
        os.execv(sys.executable, command)

    # 只用候選檔案探索測試。每一組都以原檔為主程式。
    spec = importlib.util.spec_from_file_location("regressions", script)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    suite = unittest.defaultTestLoader.loadTestsFromModule(module)
    if not suite.countTestCases():
        return 5  # 與 unittest.main 一致，零案例不可通過。
    # 例如 lost_jobs 的幾個方法會各自跑完整的注入情境，單看方法數會把這一組排到最後。
    classes = sorted(
        (part for part in suite if part.countTestCases()), key=group_cost, reverse=True
    )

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
        for result in pool.map(run, regression_groups(classes)):
            sys.stderr.buffer.write(result.stdout)
            if result.returncode:
                failed = True
    return int(failed)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
