"""在暫存目錄核對 gate 的 stdout、stderr、敏感文字遮蔽及分段讀取。"""

from __future__ import annotations

import os
import random

from .build import compile_probe, digest
from .compare import baseline
from .domain import functions
from .process import Run, check
from .timings import record

REPEATS = {"logs": 4, "dashes": 3, "long": 5, "env": 1, "heavy": 4}


def setup(p):
    rng = random.Random(139127)
    lines = [
        b"\n",
        b"\r\n",
        b"test example-1 ... FAILED\n",
        b"ok\n",
        b" foo panicked at src/lib.rs:3:5:\n",
        b"test ghost ... FAILED\n",
        b"   \n",
        b"thread panicked at   \n",
        b"message \xff\x00 \n",
        b"test \xe3\x80\x80host-three ... FAILED\n",
        b"test host-one job-one host-two host-three cloud-1 fake-zero fake-enterprise ... FAILED\n",
        b"-----BEGIN TEST KEY-----\n",
        b"-----END TEST KEY-----\n",
        b"-----BEGIN \xff",
        b"----",
        b"-BEGIN ",
        b"-----END ",
        b"TEST KEY-----\n",
        b"-----BEGIN A-----\n",
        b"-----END B-----\n",
        b"test \xffx ... FAILED\r\n",
        b"-----BEGIN A-----sub-----END A-----\n",
        b"test " + b"y" * 4096 + b" ... FAILED\n",
    ]
    names = []

    def add(i, data, err=b""):
        path = p / "samples" / str(i)
        path.mkdir(parents=True, exist_ok=True)
        (path / "stdout.log").write_bytes(data)
        (path / "stderr.log").write_bytes(err)
        names.append(str(path))

    for i in range(2048):

        def gen():
            return b"".join(rng.choices(lines, k=rng.randrange(55)))

        add(i, gen(), gen())
    for n in [8192, 65536, 73728, 131072]:
        for d in range(-25, 26):
            begin = b"-" * (rng.randrange(15) + 5) + b"BEGIN TEST KEY-----"
            end = b"-----END TEST KEY-----"
            add(
                f"e{n}-{d}",
                b" " * max(0, n + d)
                + begin
                + b"\ntest shouldbehidden ... FAILED\n"
                + end
                + b"\n"
                + b"test visible ... FAILED\n",
                begin
                + b"\n"
                + b"y" * max(0, n + d)
                + end
                + b"\ntest visible ... FAILED\n",
            )
    add(
        "many",
        b"".join(b"test c%d ... FAILED\n" % n for n in range(128)),
        b"test another ... FAILED\n",
    )
    add(
        "cap",
        b"".join(b"test c%d " % n + b"A" * 548 + b" ... FAILED\n" for n in range(128)),
        b"test extra ... FAILED\n",
    )
    (p / "all").write_text("\n".join(names) + "\n")
    for name, data in [
        ("logs", b"test job_processing::keeps_all_current_defaults ... ok\n" * 120000),
        ("dashes", b"cargo:rerun-if-changed=target/debug/path-one-two-SQL\n" * 120000),
        ("long", b"y" * 6400000),
        ("env", b"test host-one job-one host-three ... FAILED\n"),
        ("heavy", b"test host-one job-one host-three ... FAILED\n" * 50000),
    ]:
        add(name, data, b"test end ... FAILED\n")
        (p / name).write_text((names[-1] + "\n") * REPEATS[name])


def feedback(ctx: Run) -> str:
    return (
        (ctx.root / "crates/thala-daemon/src/feedback.rs")
        .read_text()
        .split("#[cfg(test)]", 1)[0]
    )


def gate_streams(run: Run) -> dict:
    before, rev = baseline(run)
    inspect = """
impl PemStream {
    pub fn current(&self) -> (bool,&[u8],usize,bool,Option<&[u8]>,&[u8]) {
        (self.inside,&self.label,self.header_dashes,self.invalid_header,self.end.as_deref(),&self.pending)
    }
}
"""
    support = "\n".join(
        "mod " + name + "{\n" + feedback(ctx) + inspect + "}\n"
        for name, ctx in (("a", before), ("b", run))
    )
    sample = run.run(compile_probe(run, "gate_streams", support=support))
    cases, chunks = map(int, sample.text().split())
    return {"baseline": rev, "checks": cases, "chunks": chunks, **sample.metrics()}


def gate_findings(run: Run) -> dict:
    before, rev = baseline(run)
    setup(run.work)
    tools = []
    for label, ctx in (("baseline", before), ("candidate", run)):
        harvest = (ctx.root / "crates/thala-daemon/src/harvest.rs").read_text()
        support = (
            "mod feedback {\n"
            + feedback(ctx)
            + "\n}\n"
            + functions(harvest, "fill_gate_findings")
        )
        tools.append((label, ctx, compile_probe(ctx, "gate_findings", support=support)))
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    checks = 0
    for name in ("all", *REPEATS):
        expected = None
        for trial in range(1 if name == "all" else 9):
            for version, ctx, tool in tools[::-1] if trial % 2 else tools:
                result = ctx.run(
                    "taskset",
                    "-c",
                    cpu,
                    tool,
                    run.work / name,
                    "4096" if name == "env" else "0",
                )
                sha = digest(result.stdout)
                if expected is None:
                    expected = sha
                    lines = result.text().splitlines()
                    if name == "all":
                        checks = len(lines)
                        check(any("[REDACTED]" in line for line in lines), "未涵蓋遮蔽")
                        check(
                            all(
                                "shouldbehidden" not in line for line in lines[2048:-2]
                            ),
                            "分段標記內的診斷外洩",
                        )
                    else:
                        check(len(lines) == REPEATS[name], "檔案輸出筆數不符")
                check(sha == expected, "gate finding 的內容或順序不同")
                if name != "all":
                    rows.append(
                        {
                            "workload": name,
                            "version": version,
                            "round": trial + 1,
                            "ns": int(result.stderr.read_text()),
                            "sha256": sha,
                            **result.metrics(),
                        }
                    )
    return {"baseline": rev, "cpu": int(cpu), "checks": checks, **record(run, rows)}
