"""用同一個測試目錄比對 shadow export 的內容、邊界與峰值記憶體。"""

from __future__ import annotations

import json
import tempfile
from pathlib import Path

from .build import compile_probe, digest, release
from .compare import baseline
from .process import Run, check
from .timings import record


def shadow(run: Run) -> dict:
    before, rev = baseline(run)
    variants = [
        (label, ctx, release(ctx, "thala")["thala"])
        for label, ctx in (("baseline", before), ("candidate", run))
    ]
    seed = compile_probe(run, "shadow")
    rows = []
    for count, size in ((16, 0), (512, 1024), (4096, 196608)):
        with tempfile.TemporaryDirectory(dir=run.work) as tmp:
            obs = run.run(seed, str(count), str(size), env={"TMPDIR": tmp})
            data = json.loads(obs.text())
            root = Path(data["root"]).resolve()
            check(
                root.parent == Path(tmp).resolve() and (root / "config.json").is_file(),
                "shadow 合成資料目錄不符",
            )
            bounds = data["bounds"]
            check(
                len(bounds) == 14
                and bounds == sorted(set(bounds))
                and bounds[-1] == 2**64 - 1,
                "缺少 shadow 邊界",
            )
            # 只對小型輸入匯出整份檔案。大型資料沿用結尾各事件的 seq。
            if count < 4096:
                bounds.append(0)
            for trial in range(3):
                for i, since in enumerate(bounds):
                    expected = None
                    for label, ctx, cli in (
                        variants[::-1] if (i + trial) % 2 else variants
                    ):
                        sample = ctx.run(
                            "/usr/bin/env",
                            "-i",
                            f"HOME={root / 'operator-home'}",
                            f"THALA_HOST_ROOT={root / 'host-root'}",
                            "SHADOW_TEST_ENV=process-env-sentinel-77",
                            "SHADOW_TEST_SHORT_ENV=e",
                            cli,
                            "--config",
                            root / "config.json",
                            "shadow",
                            "export",
                            "--since",
                            str(since),
                            cwd=root,
                        )
                        current = (
                            sample.stdout.read_bytes(),
                            sample.stderr.read_bytes(),
                        )
                        if expected is None:
                            expected = current
                        check(
                            current == expected
                            and json.loads(current[0])["since"] == since,
                            f"shadow 匯出不符 {count} {since}",
                        )
                        rows.append(
                            {
                                "workload": f"{count}-{size}",
                                "version": label,
                                "round": trial + 1,
                                "since": since,
                                "ns": sample.elapsed_ns,
                                "sha256": digest(sample.stdout),
                                **sample.metrics(),
                            }
                        )
    return {"baseline": rev, **record(run, rows)}
