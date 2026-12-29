"""固定種子逐筆重播外連判定，核對正式 CLI 和每輪資料庫。"""

from __future__ import annotations

import json
import random
import shutil
import sqlite3
import time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path

from .build import digest, release
from .compare import baseline
from .distribution import capture, dumps
from .measure import example
from .process import Run, check


def generate(root: Path, iteration: int, large: bool):
    jobs = 48 if large else 9
    # 保持兩批資料原本的抽樣順序。亂數來源只依賴種子。
    rng = random.Random(iteration + 782211)
    choose = rng.choice
    session = "session-1"
    at = [
        1001000,
        1003000,
        1008800,
        1014000,
        1015000,
        3399000,
        3401000,
        3404000,
        3409000,
    ]
    hosts = [
        None,
        "allowed.example",
        "evil.example",
        "api.openai.com",
        "api.anthropic.com",
        "api.github.com",
        "registry.npmjs.org",
        "api.typesafe.ai",
        "mixed.example",
    ]
    remotes = [
        "203.0.113.9:443",
        "203.0.113.9:53",
        "203.0.113.7:443",
        "192.0.2.32:80",
        "[::1]:9999",
    ]
    hosts += ["api.typesafe.ai", None, "host.docker.internal"]
    remotes += [
        "[2001:db8::1]:53",
        "127.0.0.1:53",
        "[::ffff:127.0.0.1]:53",
        "203.0.113.12:2376",
        "203.0.113.9:53",
    ]
    locals_ = [f"172.18.0.2:{i}" for i in range(40000, 40005)]
    events = []
    if large and iteration % 7 == 1:
        hosts = ["allowed.example"]
    if large and iteration % 7 == 2:
        hosts = ["api.typesafe.ai", "allowed.example"]
        remotes = ["203.0.113.9:443"]
    if large and iteration % 7 == 3:
        hosts = ["evil.example", "evil2.example"]
        remotes = ["203.0.113.9:443"]
        locals_ = [locals_[0]]
    if large and iteration % 7 == 4:
        at = [1001000 + (i * 1000) for i in range(1, 70)]
        locals_ = [f"172.18.0.2:{i}" for i in range(40000, 40048)]
    if large and iteration % 7 == 5:
        at.extend(
            [
                1000001,
                1000002,
                1002000,
                1003001,
                3399999,
                3400001,
                3400002,
                3401999,
                3402000,
                3402001,
            ]
        )
    for _ in range(rng.randrange(14200, 17700) if large else rng.randrange(0, 24)):
        t = choose(at) + choose([-2001, -2000, -1, 0, 1, 1999, 2000, 2001])
        proto = choose(["tcp", "udp"])
        events.append(
            {
                "observed_unix_ms": t,
                "container_addr": choose(locals_),
                "remote_addr": choose(remotes),
                "proto": proto,
                "sni": choose(hosts) if proto == "tcp" else None,
                "dns_qname": choose(hosts) if proto == "udp" else None,
                "session": session,
            }
        )
    shutil.copyfile(root / "db", root / "candidate.db")
    with closing(sqlite3.connect(root / "candidate.db")) as c, c:
        for pr in range(rng.randrange(0, 21)):
            opened = choose(at) + choose(
                [-2000, -500, -499, -1, 0, 1, 499, 500, 501, 2000, 2001]
            )
            closed = opened + choose([0, 1, 500, 2000, 10000])
            refusal = choose([None, None, None, "host_not_allowed"])
            local = None if refusal else choose(locals_ + [None])
            remote = None if refusal else choose(remotes + [None])
            target = choose(
                ["api.typesafe.ai:443", "API.TYPESAFE.AI:443", "allowed.example:443"]
            )
            c.execute(
                "INSERT INTO judgment_proxy_events VALUES(?,?,23013,?,?,?,?,?,?,0,0,?)",
                (
                    f"p{pr}",
                    f"127.0.0.1:{41000 + pr}",
                    target,
                    refusal,
                    local,
                    remote,
                    opened,
                    closed,
                    pr,
                ),
            )
            for t in [
                opened - 2001,
                opened - 2000,
                opened,
                closed + 2000,
                closed + 2001,
            ]:
                c.execute(
                    "INSERT INTO egress_samples VALUES(NULL,NULL,NULL,'udp','01',?,?,?,?)",
                    (
                        t,
                        choose(remotes),
                        choose([23013, 23014, 23014, 23014]),
                        choose(locals_ + [None]),
                    ),
                )
        for i in range(1, jobs + 1):
            if rng.randrange(16 if large else 8) == 0:
                continue
            c.execute(
                "INSERT INTO egress_resolutions VALUES (?,?,?,?,?,?,?,?)",
                (
                    f"job-{i}",
                    1,
                    choose(["claude", "claude", "claude", "codex"]),
                    dumps([choose(list(filter(None, hosts))), "allowed.example"]),
                    dumps(["203.0.113.9"]),
                    dumps([]),
                    1000 + i,
                    i,
                ),
            )
        for _ in range(rng.randrange(32, 96) if large else rng.randrange(0, 200)):
            if events and rng.randrange(2) == 0:
                event = choose(events)
                t = event["observed_unix_ms"] + choose(
                    [-2001, -2000, -1, 0, 0, 1, 2000, 2001]
                )
                local = event["container_addr"]
                remote = event["remote_addr"]
                proto = event["proto"] + choose(["", "6"])
            else:
                t = choose(at) + rng.randrange(-3000, 3000)
                local = choose(locals_ + [None] * 2)
                remote = choose(remotes)
                proto = choose(["tcp", "udp", "udp6", "tcp6"])
            j = choose([None] * 4 + list(range(1, jobs + 1)))
            c.execute(
                "INSERT INTO egress_samples VALUES (NULL,?,?,?,?,?,?,?,?)",
                (
                    f"job-{j}" if j else None,
                    1 if j else None,
                    proto,
                    choose(
                        [
                            "01",
                            "06",
                            "TIME_WAIT",
                            "ESTABLISHED",
                            "docker-probe-dns",
                            "docker-probe-tcp",
                        ]
                    ),
                    t,
                    remote,
                    choose([0, 24100, 23014, 23013, 23001, None]),
                    local,
                ),
            )
        if iteration % 31 == 0:
            c.execute(
                "INSERT INTO egress_samples VALUES(NULL,NULL,NULL,'tcp','01',-1,'unmatched',0,NULL)"
            )

    if large and iteration % 8:
        events.sort(key=lambda e: e["observed_unix_ms"])
    first, second = root / "first.json", root / "second.json"
    capture(first, events, invalid=iteration % 23 == 0)
    capture(second, list(reversed(events)) + ([] if large else events[:3]))
    return first, second, second


def replay(run: Run, binary: Path, root: Path, inputs, large: bool):
    db = root / "state/state.sqlite"
    for ext in ("-wal", "-shm"):
        Path(str(db) + ext).unlink(missing_ok=True)
    shutil.copyfile(root / "candidate.db", db)
    outputs = []
    for source in inputs:
        result = run.run(
            binary,
            "--config",
            root / "config.json",
            "trial",
            "egress-verdict",
            cwd=root,
            stdin=source,
            require_success=False,
            limit=240 if large else 12,
        )
        with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
            rows = conn.execute(
                "SELECT verdict_id,session,job_id,attempt,egress_suspect,verdict_json,recorded_seq FROM egress_verdicts ORDER BY 1"
            ).fetchall()
        outputs.append(
            (
                result.exit_code,
                result.stdout.read_bytes(),
                result.stderr.read_bytes(),
                rows,
            )
        )
    return outputs


def batch(
    run: Run, seed: Path, old: Path, new: Path, large: bool, start: int, amount: int
):
    root = run.work / "fixture"
    run.run(seed, "prepare-jobs", root, "48" if large else "9", "1", "2400", "claude")
    (root / "state").mkdir()
    counts = Counter()
    with (run.out / "seeds.jsonl").open("w") as log:
        for iteration in range(start, start + amount):
            inputs = generate(root, iteration, large)
            print(
                dumps(
                    {
                        "seed": iteration,
                        "first": digest(inputs[0]),
                        "second": digest(inputs[1]),
                    }
                ),
                file=log,
                flush=True,
            )
            expected = replay(run, old, root, inputs, large)
            actual = replay(run, new, root, inputs, large)
            if actual != expected:
                for path in inputs[:2]:
                    shutil.copyfile(path, run.out / path.name)
                for key, values in (("before", expected), ("after", actual)):
                    (run.out / (key + ".json")).write_text(
                        dumps([x[3] for x in values])
                    )
                check(False, f"外連重播結果不一致，種子 {iteration}")
            counts["cases"] += 1
            for code, out, _, _ in actual:
                counts[f"exit_{code}"] += 1
                if not out:
                    continue
                record = json.loads(out)
                for v in [j["verdict"] for j in record["jobs"]] + record["container"]:
                    counts[next(iter(v)) if isinstance(v, dict) else v] += 1
    return counts


def randomized(run: Run, mode: str, first: str, amount: str):
    check(mode in ("direct", "proxy"), "未知的外連重播案例")
    before, revision = baseline(run)
    old = release(before, "thala")["thala"]
    new = release(run, "thala")["thala"]
    seed = example(run)
    start = int(first)
    group_size = int(amount)

    def worker(index):
        name = f"part-{index}"
        part = Run(
            run.root, run.work / name, run.out / name, run.end - time.monotonic()
        )
        return batch(
            part,
            seed,
            old,
            new,
            mode == "direct",
            start + index * group_size,
            group_size,
        )

    counts = Counter()
    with ThreadPoolExecutor(max_workers=4) as pool:
        for group in pool.map(worker, range(4)):
            counts.update(group)
    return {"baseline": revision, **counts}
