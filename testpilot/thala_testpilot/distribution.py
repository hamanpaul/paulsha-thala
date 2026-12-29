"""由合成 job、連線和 host 取樣重現不同分布的外連判定。"""

from __future__ import annotations

import hashlib
import json
import sqlite3
from contextlib import closing
from pathlib import Path

from .build import digest, release
from .measure import example, verdicts
from .process import Run, check

# job 數、啟動間隔、持續秒數、每個 job 的取樣輪數和事件數
SHAPES = {
    "brief": (8192, 60, 30, 4, 2),
    "packed": (4096, 1, 2400, 4, 4),
    "reverse": (4096, 1, 2400, 4, 4),
    "common": (1536, 1, 2400, 1, 10),
    "lookups": (1536, 1, 2400, 1, 10),
    "proxymix": (1536, 1, 2400, 1, 10),
    "denied": (1, 1, 2400, 1, 20000),
    "gate": (1, 1, 2400, 1, 20000),
    "loopback": (1, 1, 2400, 4, 4),
    "shared": (4, 1, 2400, 4, 4),
    "dnsnew": (4, 1, 2400, 4, 4),
}


def dumps(value) -> str:
    return json.dumps(value, separators=(",", ":"), sort_keys=True)


def signature(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()


def capture(path: Path, events: list[dict], *, invalid: bool = False):
    raw = "".join(dumps(event) + "\n" for event in events)
    receipt = {
        "version": 1,
        "session": "session-1",
        "boot_id": "fixture-boot",
        "container_id": "fixture-container",
        "container_ip": "172.18.0.2",
        "processes": [[1, "fixture-start"]],
        "started_unix_ms": 0,
        "checked_unix_ms": 4_000_000_000_000,
        "ended_unix_ms": 4_000_000_000_000,
        "invalid": [],
        "events_sha256": signature(raw),
        "events_digest": signature(dumps(events)),
    }
    if invalid:
        receipt["events_digest"] = "a" * 64
    path.write_text(
        dumps({"session": "session-1", "events": events, "integrity": receipt})
    )


def samples(db: sqlite3.Connection, name: str, rounds: int):
    empty = name == "gate"
    db.execute(
        """INSERT INTO egress_resolutions SELECT job_id,attempt,'claude',?,?,'[]',launched_unix,created_seq FROM jobs""",
        (
            "[]" if empty else '["allowed.example"]',
            "[]" if empty else '["203.0.113.9"]',
        ),
    )
    db.execute(
        """WITH RECURSIVE series(k) AS (VALUES(0) UNION ALL SELECT k+1 FROM series WHERE k+1<?)
        INSERT INTO egress_samples(job_id,attempt,proto,socket_state,observed_unix_ms,remote_addr,uid,local_addr)
        SELECT job_id,1,'tcp','ESTABLISHED',launched_unix*1000+k*2000,'203.0.113.9:443',24100,'172.18.0.2:'||(40000+created_seq)
        FROM series,jobs ORDER BY 5""",
        (rounds,),
    )
    if name in ("loopback", "shared", "dnsnew"):
        proto, addr = (
            ("udp", "203.0.113.1:53")
            if name == "dnsnew"
            else ("tcp", "203.0.113.200:443")
        )
        db.execute(
            """WITH RECURSIVE series(k) AS (VALUES(0) UNION ALL SELECT k+1 FROM series WHERE k<1199),
            sockets(s) AS (VALUES(0) UNION ALL SELECT s+1 FROM sockets WHERE s<1023)
            INSERT INTO egress_samples(job_id,attempt,proto,socket_state,observed_unix_ms,remote_addr,uid,local_addr)
            SELECT NULL,NULL,?,'ESTABLISHED',1001000+k*2000,
            CASE WHEN ? THEN CASE k%3 WHEN 0 THEN '0.0.0.0:0' WHEN 1 THEN '127.0.0.1:39443' ELSE '[::1]:39443' END ELSE ? END,
            23014,'172.18.0.2:'||(48000+s) FROM series,sockets""",
            (proto, name == "loopback", addr),
        )
    if name in ("proxymix", "dnsnew"):
        db.executemany(
            """INSERT INTO judgment_proxy_events VALUES(?,?,23013,'api.typesafe.ai:443',NULL,?,'203.0.113.10:443',1000000,2000000,0,0,?)""",
            (
                (f"p{j}", f"127.0.0.1:{41000 + j}", f"172.18.0.2:{44000 + j}", j + 1)
                for j in range(512)
            ),
        )
    check(not db.execute("PRAGMA foreign_key_check").fetchall(), "取樣資料有無效的外鍵")


def events(name: str, count: int, gap: int, per_job: int) -> list[dict]:
    data = []
    for i in range(1, count + 1):
        for j in range(per_job):
            at = (1000 + i * gap) * 1000 + 301 + (j if per_job >= 100 else 2000 * j)
            remote, sni = "203.0.113.9:443", "allowed.example"
            if name in ("gate", "denied"):
                remote, sni = f"198.51.100.8:{4100 + j}", f"denied{j:05}.example"
            if name == "common":
                remote = "203.0.113.10:443"
            data.append(
                {
                    "observed_unix_ms": at,
                    "container_addr": f"172.18.0.2:{40000 + i}",
                    "remote_addr": remote,
                    "proto": "tcp",
                    "sni": sni,
                    "dns_qname": None,
                    "session": "session-1",
                }
            )
    data.sort(key=lambda event: event["observed_unix_ms"], reverse=name == "reverse")
    for j, event in enumerate(data):
        if name == "lookups":
            event.update(
                sni=None,
                dns_qname="allowed.example" if j % 3 else "api.github.com",
                proto="udp",
                remote_addr="203.0.113.9:53",
            )
        if name == "proxymix" and j % 4 != 3:
            port = (44000 if j % 4 else 49000) + j % 512
            event.update(
                sni="api.typesafe.ai" if j % 4 == 2 else None,
                container_addr=f"172.18.0.2:{port}",
            )
    return data


def distribution(run: Run, name: str) -> dict:
    tool = release(run, "thala")["thala"]
    root = run.work / "fixture"
    count, gap, seconds, rounds, per_job = SHAPES[name]
    run.run(
        example(run),
        "prepare-jobs",
        root,
        str(count),
        str(gap),
        str(seconds),
        "local" if name == "gate" else "claude",
    )
    (root / "state").mkdir()
    db = root / "state/state.sqlite"
    (root / "db").rename(db)
    with closing(sqlite3.connect(db)) as conn, conn:
        samples(conn, name, rounds)
    source = root / "input.json"
    capture(source, events(name, count, gap, per_job))
    sample = run.run(
        tool,
        "--config",
        root / "config.json",
        "trial",
        "egress-verdict",
        cwd=root,
        stdin=source,
        require_success=False,
    )
    records, sha = verdicts(db)
    return {
        **sample.metrics(),
        "input_sha256": digest(source),
        "stdout_sha256": digest(sample.stdout),
        "stderr_sha256": digest(sample.stderr),
        "verdicts": records,
        "verdict_sha256": sha,
    }
