"""以 Unix socket 驗證 monitor 回覆、大小限制及下一筆請求。"""

from __future__ import annotations

import hashlib
import json
import os
import signal
import socket
import sqlite3
import subprocess
import tempfile
import time
from contextlib import closing, contextmanager
from pathlib import Path

from testpilot.api import OutcomeUnknown

from .build import compile_probe
from .process import Run, check

LIMIT = 4 * 1024 * 1024
MALFORMED = b'{"error":"malformed"}\n'


def request(query: str, **kwargs) -> bytes:
    return (
        json.dumps(
            {"protocol": 3, "query": {"query": query, **kwargs}},
            ensure_ascii=False,
            separators=(",", ":"),
        )
        + "\n"
    ).encode()


@contextmanager
def server(run: Run, tool: Path, root: Path, *, launcher=()):
    # 等待實際 socket 建立，記憶體讀取和建立資料均不包含在請求計時中。
    with tempfile.TemporaryFile(dir=root) as errors:
        proc = subprocess.Popen(
            [*launcher, tool, "server", root],
            cwd=root,
            env=run.env,
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=errors,
            start_new_session=True,
            umask=0o022,
        )
        try:
            start = time.monotonic()
            while not (root / "s").is_socket():
                check(
                    proc.poll() is None and time.monotonic() - start < 10,
                    "monitor 沒有啟動",
                )
                time.sleep(0.001)
            yield proc.pid
        finally:
            try:
                proc.communicate(
                    b"\n", timeout=max(0.1, min(45, run.end - time.monotonic()))
                )
            except subprocess.TimeoutExpired as exc:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                proc.wait()
                raise OutcomeUnknown("monitor 沒有在期限內停止") from exc
            finally:
                (root / "s").unlink(missing_ok=True)
                errors.seek(0)
                with (run.out / "monitor.err").open("ab") as out:
                    out.write(errors.read())
            check(
                proc.returncode == 0 and not (run.out / "monitor.err").stat().st_size,
                "monitor 異常結束或有錯誤輸出",
            )


def client(root: Path):
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        sock.settimeout(45)
        end = time.monotonic() + 5
        while True:
            try:
                sock.connect(str(root / "s"))
                break
            except (ConnectionRefusedError, FileNotFoundError):
                if time.monotonic() >= end:
                    raise
                time.sleep(0.001)
    except BaseException:
        sock.close()
        raise
    return sock


def memory(pid: int) -> dict:
    lines = Path(f"/proc/{pid}/status").read_text().splitlines()
    values = {
        name: int(value.split()[0])
        for name, value in (line.split(":", 1) for line in lines)
        if name in {"Threads", "VmHWM", "VmRSS", "RssAnon"}
    }
    check("VmHWM" in values and "Threads" in values, "缺少 Linux 行程統計")
    return values


def exchange(root: Path, query: bytes):
    with client(root) as sock, sock.makefile("rb") as reader:
        start = time.perf_counter_ns()
        sock.sendall(query)
        first = reader.readline(LIMIT + 1)
        elapsed = time.perf_counter_ns() - start
        check(first.endswith(b"\n") and len(first) <= LIMIT, "回覆不完整或超過 4 MiB")
        try:
            sock.sendall(request("decision_queue"))
            more = reader.readline(LIMIT + 1)
        except (ConnectionResetError, BrokenPipeError):
            more = b""
        check(
            more in (b"", b'{"decision_queue":[]}\n'),
            "下一次 monitor 請求得到非預期結果",
        )
        check(more or first == MALFORMED, "正常回覆後不應關閉連線")
        return first, more, elapsed


def percentiles(samples: list[int]) -> dict:
    check(len(samples) == 100 and min(samples) > 0, "每輪必須有 100 筆正的耗時")
    ordered = sorted(samples)
    return {f"p{k}_ns": ordered[k - 1] for k in (50, 95, 99)}


def status_fixture(run: Run, tool: Path, root: Path, models: int) -> None:
    if models:
        agents(run, tool, root, models, 8, "plain", 1)
    else:
        run.run(tool, "empty", root)


def monitor_open(run: Run) -> dict:
    names = ("open", "first", "repeat", "close")
    tool = compile_probe(run, "monitor")
    results = []
    for models in (0, 8):
        with tempfile.TemporaryDirectory(dir=run.work) as directory:
            root = Path(directory)
            status_fixture(run, tool, root, models)
            times = json.loads(run.run(tool, "open", root).text())
            columns = dict(zip(names, zip(*times, strict=True), strict=True))
            results.append(
                {
                    "models": models,
                    "samples_ns": times,
                    **{k: percentiles(list(v)) for k, v in columns.items()},
                }
            )
    (run.out / "open.json").write_text(json.dumps(results, indent=2) + "\n")
    return {
        "connections": sum(len(row["samples_ns"]) for row in results),
        "p50_ns": {key: [row[key]["p50_ns"] for row in results] for key in names},
    }


def status_latency(run: Run) -> dict:
    """每條連線依序送兩筆相同請求，分開計時。原有的 403 壓力測試仍逐筆重連。"""
    tool = compile_probe(run, "monitor")
    query = request("status", claim=None)
    records = []
    for models in (0, 8):
        with tempfile.TemporaryDirectory(dir=run.work) as directory:
            root = Path(directory)
            status_fixture(run, tool, root, models)
            with server(run, tool, root) as pid:
                expected = None
                for batch in range(4):
                    samples = {"new": [], "same": []}
                    for _ in range(100):
                        start = time.perf_counter_ns()
                        with client(root) as sock, sock.makefile("rb") as reader:
                            for mode in ("new", "same"):
                                if mode == "same":
                                    start = time.perf_counter_ns()
                                sock.sendall(query)
                                reply = reader.readline(LIMIT + 1)
                                samples[mode].append(time.perf_counter_ns() - start)
                                check(
                                    reply.endswith(b"\n") and len(reply) <= LIMIT,
                                    "狀態回覆不完整",
                                )
                                if expected is None:
                                    status = json.loads(reply)["status"]
                                    check(
                                        not status["degraded"]
                                        and status["claims"] == [],
                                        "非預期的狀態",
                                    )
                                    check(
                                        len(status["runtime"]["agents"]) == models,
                                        "探索模型數不符",
                                    )
                                    expected = reply
                                check(reply == expected, "相同資料的狀態回覆有異")
                    records.append(
                        {
                            "models": models,
                            "round": batch + 1,
                            "sha256": hashlib.sha256(expected).hexdigest(),
                            "memory": memory(pid),
                            "samples_ns": samples,
                            **{
                                key: percentiles(values)
                                for key, values in samples.items()
                            },
                        }
                    )
    (run.out / "latency.json").write_text(json.dumps(records, indent=2) + "\n")
    return {
        "rounds": len(records),
        "connections": sum(len(r["samples_ns"]["new"]) for r in records),
        "replies": sum(len(v) for r in records for v in r["samples_ns"].values()),
        "p95_ns": {key: [r[key]["p95_ns"] for r in records] for key in ("new", "same")},
    }


def agents(
    run: Run, tool: Path, root: Path, count: int, width: int, mode: str, version: int
):
    run.run(tool, "agents", root, str(count), str(width), mode, str(version))
    if mode in ("bad", "conflict"):
        with closing(sqlite3.connect(root / "db")) as db, db:
            db.execute(
                "DROP TABLE dispatch_gates"
                if mode == "bad"
                else "DROP TABLE job_results"
            )


def history(root: Path, count: int, jobs: int, mode: str):
    with closing(sqlite3.connect(root / "db")) as db, db:
        db.executemany(
            """INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,
        stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,
        generation,state,is_current,terminal_collected,created_seq,launched_unix)
        VALUES (?,1,'claim-1','build','builder','codex',?,'bash','d','d','{}','d','r',0,'terminal',1,0,1,1005)""",
            ((f"j-{i}", f"m{i:05}xxxxxxxx") for i in range(count)),
        )

        def result(i):
            index = i % count
            model = (
                f"m{index:05}xxxxxxxx"
                if mode == "all" or (mode != "miss" and index % 4 == 0)
                else f"other{i}"
            )
            bound = json.dumps(
                {"resolved_agent_model": {"harness": "codex", "model": model}}
            )
            return (
                f"j-{index}",
                i + 1,
                bound,
                "applied" if index % 5 != 3 or mode == "all" else "history_only",
            )

        db.executemany(
            """INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance)
            VALUES (?,1,?,?,'completed',?)""",
            (result(i) for i in range(jobs)),
        )
        corrupt = {"badfirst": 1, "badlast": jobs, "all": jobs, "badhist": 4}
        if mode in corrupt:
            db.execute("DROP TRIGGER job_results_immutable")
            db.execute(
                "UPDATE job_results SET binding_json='oops' WHERE result_seq=?",
                (corrupt[mode],),
            )


def status_cases(mode: str):
    if mode == "history":
        for count, jobs, kind in [
            (1, 40, "mixed"),
            (4, 512, "all"),
            (16, 64, "badfirst"),
            (16, 64, "badlast"),
            (16, 64, "badhist"),
            (16, 64, "all"),
            (128, 8192, "mixed"),
            (256, 4096, "miss"),
            (512, 1024, "mixed"),
            (4, 4096, "miss"),
            (32, 16384, "mixed"),
        ]:
            yield "runtime_status", count, 8, kind, 0, jobs
        return
    check(mode == "status", "未支援的 monitor 案例")
    for name, exact in (("runtime_status", 4193008), ("status", 4192975)):
        # 將版本字串補到既有 wire 格式的 4 MiB 邊界前、後各一個 byte。
        for count, width, kind, version in [
            (0, 0, "short", 0),
            (0, 0, "conflict", 0),
            (1, 0, "short", 0),
            (17, 8, "esc", 20),
            (64, 60, "dupe", 3072),
            (127, 4, "short", 0),
            (192, 25, "esc", 0),
            (512, 16, "dupe", 160),
            (512, 20, "short", 0),
            (650, 32, "bad", 0),
            (650, 32, "conflict", 0),
            (1024, 8, "short", 40000),
            (512, 2048, "short", 0),
            (4096, 8, "short", 0),
            (1, 4, "below", exact - 1),
            (1, 4, "exact", exact),
            (1, 4, "above", exact + 1),
        ]:
            yield name, count, width, kind, version, 0


def status(run: Run, mode: str) -> dict:
    tool = compile_probe(run, "monitor")
    rows = []
    log = run.out / "replies.jsonl"
    for name, count, width, kind, version, jobs in status_cases(mode):
        with tempfile.TemporaryDirectory(dir=run.work) as directory:
            root = Path(directory)
            agents(run, tool, root, count, width, kind, version)
            if jobs:
                history(root, count, jobs, kind)
            query = request("status", claim=None) if name == "status" else request(name)
            with server(run, tool, root) as pid:
                line, more, elapsed = exchange(root, query)
                stats = memory(pid)
            if kind in ("below", "exact"):
                check(
                    len(line) == LIMIT - (kind == "below") and more,
                    "合法回覆未保留連線",
                )
            if kind == "above":
                check(not more, "超過上限後未關閉連線")
            if kind in ("bad", "conflict"):
                check(
                    (line == MALFORMED and more) if count else name in json.loads(line),
                    "錯誤後續連線行為不一致",
                )
            verified = sum(
                a["verified"]
                for a in json.loads(line).get("runtime_status", {}).get("agents", [])
            )
            row = dict(
                query=name,
                count=count,
                width=width,
                kind=kind,
                version=version,
                jobs=jobs,
                length=len(line),
                more=bool(more),
                verified=verified,
                digest=hashlib.sha256(line + more).hexdigest(),
                elapsed_ns=elapsed,
                **stats,
            )
            rows.append(row)
            with log.open("a") as out:
                print(json.dumps(row), file=out)
    return {
        "replies": len(rows),
        "kept_open": sum(r["more"] for r in rows),
        "verified": sum(r["verified"] for r in rows),
        "sha256": hashlib.sha256(
            "".join(r["digest"] for r in rows).encode()
        ).hexdigest(),
        "elapsed_ns": sum(r["elapsed_ns"] for r in rows),
        "peak_rss_kib": max(r["VmHWM"] for r in rows),
    }


def subscriptions(run: Run, mode: str) -> dict:
    from contextlib import ExitStack

    from .closures import fixture
    from .measure import example

    check(mode == "subscribe", "未知的訂閱量測")
    tool = compile_probe(run, "monitor")
    import shutil

    source = fixture(run, example(run), "small")
    groups = []
    for count, size in ((1, LIMIT), (24, 0), (24, LIMIT), (32, LIMIT)):
        db = run.work / f"subs-{count}-{size}" / "db"
        db.parent.mkdir(mode=0o700)
        shutil.copyfile(source, db)
        with closing(sqlite3.connect(db)) as conn:
            with conn:
                conn.execute(
                    "INSERT INTO notifications(claim_id,kind,cursor_seq,event_id,created_at_core) VALUES(NULL,'claim_submitted',1,'n-1',1)"
                )
            with server(run, tool, db.parent) as pid, ExitStack() as opened:
                line = request("subscribe", after=0).rstrip(b"\n")
                packet = line.ljust(max(1, size - 1), b" ") + b"\n"
                clients = []
                first = set()
                for _ in range(count):
                    sock = opened.enter_context(client(db.parent))
                    sock.settimeout(15)
                    sock.sendall(packet)
                    reader = opened.enter_context(sock.makefile("rb"))
                    clients.append(reader)
                    first.add(reader.readline(8192))
                check(
                    len(first) == 1 and json.loads(first.pop())["event"]["cursor"] == 1,
                    "首次訂閱未送出同一筆事件",
                )
                # 保留原本取樣的時間點，讓訂閱者全部進入等候狀態。
                time.sleep(0.1)
                stats = memory(pid)
                check(stats["Threads"] >= count + 2, "監聽中的訂閱數低於預期")
                with conn:
                    conn.execute(
                        "INSERT INTO notifications(claim_id,kind,cursor_seq,event_id,created_at_core) VALUES(NULL,'claim_submitted',2,'n-2',2)"
                    )
                second = {reader.readline(8192) for reader in clients}
                check(
                    len(second) == 1
                    and json.loads(second.pop())["event"]["cursor"] == 2,
                    "未從同一連線收到一致的後續事件",
                )
                groups.append({"clients": count, "bytes": len(packet), **stats})
    (run.out / "subscriptions.json").write_text(json.dumps(groups, indent=2) + "\n")
    return {
        "groups": len(groups),
        "clients": sum(row["clients"] for row in groups),
        "max_request_bytes": max(row["bytes"] for row in groups),
        "peak_rss_kib": max(row["VmHWM"] for row in groups),
    }


def events(run: Run, amount: str) -> dict:
    from .measure import create_snapshots

    tool = compile_probe(run, "monitor")
    create_snapshots(run, compile_probe(run, "snapshots"), run.work / "db", amount)
    with server(run, tool, run.work) as pid:
        sample = run.run(tool, "events", run.work)
        stats = memory(pid)
    replies = sample.text().splitlines()
    check(
        len(replies) == 120 and "events" in json.loads(replies[0]),
        "事件查詢次數或類型不符",
    )
    return {
        **sample.metrics(),
        "replies": len(replies),
        "distinct": len(set(replies)),
        "server_peak_rss_kib": stats["VmHWM"],
    }


def readonly_open(run: Run) -> dict:
    tool = compile_probe(run, "connection_memory")
    sample = run.run(tool, run.work / "state.db", "open")
    return {**sample.metrics(), **json.loads(sample.text())}


def connection_memory(run: Run) -> dict:
    from .closures import fixture
    from .measure import example

    tool = compile_probe(run, "connection_memory")
    db = fixture(run, example(run), "small")
    with closing(sqlite3.connect(db)) as conn, conn:
        conn.execute(
            "INSERT INTO notifications(claim_id,kind,cursor_seq,event_id,created_at_core) VALUES(NULL,'claim_submitted',1,'n-1',1)"
        )
    records = {}
    for mode in ("default", "small", "shrink"):
        sample = run.run(tool, db, mode)
        groups = [list(map(int, row.split())) for row in sample.text().splitlines()]
        check(
            len(groups) == 32
            and all(len(row) == 3 and min(row) >= 0 for row in groups),
            "SQLite 未提供所有連線的狀態",
        )
        records[mode] = dict(
            sample.metrics(),
            **{
                field: sum(col)
                for field, col in zip(
                    ("schema_bytes", "cache_bytes", "statement_bytes"), zip(*groups)
                )
            },
        )
    return {"clients": 32, "modes": len(records), "memory": records}


def wire_inputs():
    # 每個一般請求再接一行，讓斷線、錯誤後未關閉及誤吃下一行都能被偵測。
    ready = request("decision_queue")
    for name, data in [
        ("normal", ready),
        ("crlf", b" " + ready[:-1] + b" \r\n"),
        ("blank", b"   \n"),
        ("incomplete", b'{"protocol": 3  \n'),
        ("raw-control", b"\v" + ready),
        ("tab", b"\t" + ready),
        ("invalid-utf8", b"\xff" + ready),
        ("unknown-field", ready[:-2] + b', "other":true}\n'),
        ("escaped", request("status", claim='   字   "   \\   ')),
        ("unescaped", b'{"protocol":3,"query":{"query":"status","claim":"a\t   b"}}\n'),
    ]:
        yield name, data + ready
    for name, data in [
        ("eof-blank", b" " * 32),
        ("eof", ready[:-1]),
        ("eof-spaces", ready[:-1] + b" " * 16384),
        ("empty", b""),
    ]:
        yield name, data
    for width in (8191, 8192, 8193, 65536):
        # 空格在引號內、物件內及空白分隔處的語意各不相同。
        spaces = b" " * width
        yield (
            f"claim-{width}",
            request("status", claim="頭" + spaces.decode() + "尾") + ready,
        )
        yield f"object-{width}", ready[:1] + spaces + ready[1:] + ready
        yield f"bad-{width}", ready[:1] + spaces + b"invalid\n" + ready
    for width in (LIMIT - 1, LIMIT, LIMIT + 1):
        padding = b" " * (width - len(ready))
        for name, data in [
            ("right", ready[:-1] + padding + b"\n"),
            ("left", padding + ready),
        ]:
            yield f"{name}-{width}", data + (ready if width <= LIMIT else b"")


def monitor_input(run: Run) -> dict:
    import shutil

    from .closures import fixture
    from .compare import baseline
    from .measure import example

    before, rev = baseline(run)
    source = fixture(run, example(run), "small")
    rows = []
    for ctx in (before, run):
        tool = compile_probe(ctx, "monitor")
        root = ctx.work / "wire"
        root.mkdir(mode=0o700)
        shutil.copyfile(source, root / "db")
        outcomes = []
        with server(ctx, tool, root) as pid, (ctx.out / "wire.jsonl").open("w") as log:
            for label, data in wire_inputs():
                start = time.perf_counter_ns()
                with client(root) as sock, sock.makefile("rb") as stream:
                    sock.sendall(data)
                    sock.shutdown(socket.SHUT_WR)
                    result = stream.read(2 * LIMIT + 1)
                check(
                    (result == b"") == (label == "empty"),
                    "回覆為空或應關閉時回傳額外資料",
                )
                elapsed = time.perf_counter_ns() - start
                check(len(result) <= 2 * LIMIT, "回覆超過兩行容量")
                item = {
                    "case": label,
                    "bytes": len(data),
                    "input": hashlib.sha256(data).hexdigest(),
                    "reply": hashlib.sha256(result).hexdigest(),
                    "reply_bytes": len(result),
                    "lines": result.count(b"\n"),
                }
                if label in ("normal", f"right-{LIMIT}", f"left-{LIMIT}"):
                    check(
                        item["lines"] == 2 and MALFORMED not in result,
                        "合法請求未保留下一行",
                    )
                if label in ("eof-blank", f"right-{LIMIT + 1}", f"left-{LIMIT + 1}"):
                    check(result == MALFORMED, "未依合約拒絕空白或超長請求")
                outcomes.append(item)
                log.write(
                    json.dumps({**item, **memory(pid), "elapsed_ns": elapsed}) + "\n"
                )
        rows.append(outcomes)
    check(rows[0] == rows[1], "基準版和候選版的請求行為不一致")
    return {"baseline": rev, "requests": len(rows[0]), "identical": True}
