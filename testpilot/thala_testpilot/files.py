"""核對兩個版本的交接檔、退役摘要和報表證據。所有測試檔均在自己的暫存目錄。"""

from __future__ import annotations

import hashlib
import json
import os

from .build import compile_probe, digest, executable
from .compare import baseline, paired
from .domain import extract, functions
from .process import Run, check
from .timings import paired_outputs, record


def installer_locks(run: Run) -> dict:
    tool = compile_probe(run, "installer_locks")
    sample = run.run(tool, run.work)
    return {**sample.metrics(), **json.loads(sample.text())}


def installer(ctx: Run) -> str:
    folder = ctx.root / "crates/thala-daemon/src/installer"
    handoff = (folder / "handoff.rs").read_text()
    preserved = (folder / "retire_ports.rs").read_text()
    names = "read_regular_file"
    if "fn open_regular_file(" in handoff:
        names += " open_regular_file"
    text = functions(handoff, names) + "\n" + functions(preserved, "preserved_file")
    return (
        text.replace("super::host::file_sha256", "file_sha256")
        .replace("\nfn ", "\npub(super) fn ")
        .replace("fn read_regular_file(", "pub(super) fn read_regular_file(")
    )


def installer_pair(before: Run, run: Run) -> str:
    src = (run.root / "crates/thala-daemon/src/installer/host.rs").read_text()
    return "\n".join(
        [
            functions(src.replace("pub(super)", "pub(crate)"), "file_sha256"),
            "mod old {use super::*;",
            installer(before),
            "}",
            "mod new {use super::*;",
            installer(run),
            "}",
        ]
    )


def output_pair(before: Run, run: Run) -> str:
    path = "crates/thala-daemon/src/cli_m5/report/output.rs"
    parts = []
    for label, ctx in (("old", before), ("new", run)):
        text = (ctx.root / path).read_text()
        if label == "new":
            parts.append(functions(text, "sha256_hex"))
        if label == "old":
            if "fn scan_file(" in text:
                parts.append("""fn original(path:&str)->(String,Vec<&'static str>){
                    old::scan_file(std::fs::File::open(path).unwrap()).unwrap()
                }""")
            else:
                parts.append("""fn original(path:&str)->(String,Vec<&'static str>){
                    let bytes=std::fs::read(path).unwrap();
                    (sha256_hex(&bytes),old::secret_scan(&bytes))
                }""")
        streamed = "fn scan_file(" in text
        if streamed:
            scan = extract(
                text,
                r"^pub fn secret_scan\(.*?^fn starts_absolute\(.*?^\}$",
                "檔案掃描",
            )
        else:
            scan = functions(
                text,
                "secret_scan positions contains long_sk_token is_word bearer_word is_name starts_absolute personal_path",
            )
        parts.extend(
            [
                "mod " + label + " {" + ("use super::*;" if streamed else ""),
                scan.replace("fn scan_file(", "pub(super) fn scan_file("),
                "}",
            ]
        )
    return "\n".join(parts)


def files(run: Run, name: str) -> dict:
    before, rev = baseline(run)
    check(name in ("installer_files", "evidence_files"), "未知的檔案比對")
    source = installer_pair if name == "installer_files" else output_pair
    tool = compile_probe(run, name, support=source(before, run))
    checks = int(run.run(tool, cwd=run.work).text())
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    data = bytes(range(256))
    workloads = [
        ("4096", 4096, 128, data),
        ("65537", 65537, 16, data),
        ("67108864", 64 * 1024 * 1024, 1, data),
    ]
    if name == "evidence_files":
        report = b'{"stage":"judge","kind":"gate","status":"success","buckets":[1,2,3],"elapsed":0.13}\n'
        markers = b" ".join(
            (
                b"Sk" + b"-aNt-",
                b"sk" + b"-Proj-",
                b"SK-" + b"x" * 16,
                b"be" + b"arer",
                b"gH" + b"P_",
                b"github" + b"_pat_",
                b"-----" + b"BEGIN",
                b"/us" + b"ers/test",
            )
        )
        workloads.extend(
            [
                ("report", 8 * 1024 * 1024, 1, report),
                ("punctuation", 8 * 1024 * 1024, 1, b"------"),
                ("letters", 8 * 1024 * 1024, 1, b"SsgGbbB"),
                ("mixed", 8 * 1024 * 1024, 1, "交接證據與報表檢查 123. ".encode()),
                ("matches", 8 * 1024 * 1024, 1, markers + b"\n"),
                ("text", 8 * 1024 * 1024, 1, b"0123456789abcdef\n"),
            ]
        )
    for label, size, repeat, pattern in workloads:
        file = run.work / label
        with file.open("xb") as f:
            block = pattern * (1024 * 1024 // len(pattern))
            for start in range(0, size, len(block)):
                f.write(block[: size - start])
        sha = digest(file)
        expected = None
        versions = (("baseline", "old"), ("candidate", "new"))
        for trial in range(4):
            for version, mode in versions[::-1] if trial % 2 else versions:
                sample = run.run("taskset", "-c", cpu, tool, mode, file, str(repeat))
                elapsed, summary = sample.text().split(" ", 1)
                if label == "matches":
                    check(
                        all(f"R0{i}" in summary for i in range(1, 9)),
                        "未得到全部八項掃描結果",
                    )
                if expected is None:
                    expected = summary
                check(
                    summary == expected and sha in summary,
                    "檔案摘要、長度或掃描結果不符",
                )
                rows.append(
                    {
                        "workload": label,
                        "round": trial + 1,
                        "version": version,
                        "iterations": repeat,
                        "sha256": sha,
                        "ns": int(elapsed),
                        **sample.metrics(),
                    }
                )
    return {"baseline": rev, "checks": checks, "cpu": int(cpu), **record(run, rows)}


def skill_paths(ctx: Run, label: str) -> str:
    source = (ctx.root / "crates/thala-daemon/src/skills.rs").read_text()
    scan = functions(source, "scan_skill_root")
    helper = ""
    if "let children = sorted_children(&scan_root)?;" in scan:
        if "use crate::platform::sorted_children;" in source:
            source = (ctx.root / "crates/thala-daemon/src/platform/mod.rs").read_text()
        helper = functions(source, "sorted_children")
        body = "Ok(sorted_children(&scan_root)?.into_iter().map(|name| scan_root.join(name)).collect())"
    else:
        read = extract(
            scan,
            r"^    let mut children = fs::read_dir\(&scan_root\).*?^    children\.sort_by_key\(.*?;$",
            "skill 目錄讀取與排序",
        )
        body = read + "\nOk(children.into_iter().map(|entry|entry.path()).collect())"
    return f"""
    mod {label} {{
        use super::*;
        {helper}
        pub fn paths(scan_root:&Path) -> io::Result<Vec<PathBuf>> {{
            {body}
        }}
    }}
    """


def skill_directory(run: Run) -> dict:
    before, rev = baseline(run)
    tool = compile_probe(
        run,
        "skill_directory",
        support=skill_paths(before, "baseline") + skill_paths(run, "candidate"),
    )
    cpu = min(os.sched_getaffinity(0))
    sample = run.run("taskset", "-c", str(cpu), tool, cwd=run.work)
    rows = []
    expected = {
        (index, n, trial)
        for index in (0, 1)
        for n in (0, 8, 64, 2048, 16384)
        for trial in range(1, 16)
    }
    for row in sample.text().splitlines():
        version, n, trial, ns = map(int, row.split())
        key = (version, n, trial)
        check(key in expected and ns > 0, "skill 讀取樣本錯誤")
        expected.remove(key)
        rows.append(
            {
                "version": ("baseline", "candidate")[version],
                "workload": str(n),
                "round": trial,
                "ns": ns,
            }
        )
    check(not expected, "skill 讀取樣本不完整")
    return {"baseline": rev, "cpu": cpu, "checks": 6, **record(run, rows)}


def forge_log(run: Run) -> dict:
    before, rev = baseline(run)
    tools = []
    name = "thala-fake-gh"
    for label, ctx in (("baseline", before), ("candidate", run)):
        build = ctx.run(
            "cargo",
            "build",
            "--release",
            "--locked",
            "-p",
            "thala-daemon",
            "--features",
            "test-support",
            "--bin",
            name,
            "--message-format=json-render-diagnostics",
        )
        tools.append((label, ctx, executable(build, name)))
    # 使用同一個離線工具、scenario 與檔名，不讀取登入設定，也不執行 gh。
    scenario = run.work / "scenario.json"
    log = run.work / "calls"
    env = {"THALA_FAKE_GH_LOG": str(log), "THALA_FAKE_GH_SCENARIO": str(scenario)}
    scenario.write_text(
        json.dumps(
            {
                "responses": [
                    {"status": 200, "body": {"value": "a/b\n"}},
                    {"status": 304, "etag": "not-changed"},
                    {"status": 403, "raw_body": "x\ny", "retry_after_secs": 60},
                    {"status": 429, "reset_unix": 521},
                ]
            }
        )
    )
    checks = 0
    for source in (
        None,
        b"",
        b"\r",
        b"\r\n",
        b"{}\n",
        b"{}\n\n",
        b"{}\r\n{}",
        b"\xff",
        b"\n\x80\n",
        b"a" * 8191 + "好".encode() + b"\n\n",
        b"{}\n" * 10000 + b"\xf0\xf0\n",
        b"{}\n\x00\x01",
        b"\x00\n\n\r\n",
        b"a" * 32769 + b"\n",
    ):
        for token in ({}, {"GH_TOKEN": "fixture-only"}):
            for args in (
                (),
                ("api", "--include", "--header", 'If-None-Match: "測試"', "a"),
                ("-H",),
                ("-H", "malformed", "-H", 'If-None-Match: "v1"'),
            ):
                replies = []
                for _, ctx, tool in tools:
                    if source is None:
                        log.unlink(missing_ok=True)
                    else:
                        log.write_bytes(source)
                    sample = ctx.run(
                        tool, *args, env=env | token, require_success=False
                    )
                    replies.append(
                        (
                            sample.exit_code,
                            digest(sample.stdout),
                            digest(sample.stderr),
                            digest(log) if log.exists() else None,
                        )
                    )
                check(
                    replies[0] == replies[1],
                    f"離線 gh 呼叫記錄或回應不同，組別 {checks}",
                )
                checks += 1
    line = b'{"args":["api","--include","-H","If-None-Match: previous","/repos/demo"],"token_present":false}\n'
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for size in (0, 16, 131072, 1048576):
        with log.open("wb") as f:
            for start in range(0, size, 1024):
                f.write(line * min(size - start, 1024))
        end = size * len(line)
        expected = None
        for trial in range(8):
            for label, ctx, tool in tools[::-1] if trial % 2 else tools:
                with log.open("r+b") as f:
                    f.truncate(end)
                sample = ctx.run(
                    "taskset",
                    "-c",
                    cpu,
                    tool,
                    "api",
                    "--include",
                    "-H",
                    "If-None-Match: hi",
                    env=env,
                )
                result = digest(sample.stdout), digest(sample.stderr), digest(log)
                if expected is None:
                    expected = result
                check(
                    result == expected and log.stat().st_size > end,
                    "離線 gh 歷史重讀輸出不符",
                )
                if trial:
                    rows.append(
                        {
                            "workload": str(size),
                            "version": label,
                            "round": trial,
                            "ns": sample.elapsed_ns,
                            "sha256": result[2],
                            **sample.metrics(),
                        }
                    )
    return {"baseline": rev, "checks": checks, "cpu": int(cpu), **record(run, rows)}


def tracked_paths(run: Run) -> dict:
    def source(ctx: Run) -> str:
        path = ctx.root / "crates/thala-daemon/src/wrapper.rs"
        return functions(path.read_text(), "baseline_mismatch_paths")

    return paired_outputs(run, "tracked_paths", "追蹤檔案差異", 7225, 6, support=source)


def audit_entry(seq: int, previous: str) -> tuple[bytes, str]:
    # 固定未來的時間，讓兩次執行都必須延續同毫秒的序號。
    item = {
        "at_unix_ms": 4102444800000,
        "claim": None,
        "command": "advance-target",
        "declared_purpose": "c7_injection",
        "flag_names": [],
        "mutating": True,
        "op_id": f"4102444800000-{seq}",
        "prev_hash": previous,
    }
    payload = json.dumps(item, sort_keys=True, separators=(",", ":"))
    head = hashlib.sha256(f"{previous}\n{payload}".encode()).hexdigest()
    item["hash"] = head
    return json.dumps(
        item, sort_keys=True, separators=(",", ":")
    ).encode() + b"\n", head


def host_audit(run: Run, mode: str) -> dict:
    check(mode in {"ops", "manifest"}, "未知的主機稽核量測")
    before, revision = baseline(run)
    root = run.work / "fixture"
    audit = root / "audit"
    audit.mkdir(parents=True)
    path = audit / "ops.jsonl" if mode == "ops" else root / "evidence"
    count = 1 << 20
    with path.open("wb") as stream:
        if mode == "ops":
            previous = "0" * 64
            for n in range(count):
                entry, previous = audit_entry(n, previous)
                stream.write(entry)
            expected, head = audit_entry(count, previous)
        else:
            stream.truncate(1 << 30)
    size = path.stat().st_size
    original = digest(path)
    if mode == "manifest":
        (root / "manifest.json").write_text(json.dumps({path.name: original}))

    def measure(ctx: Run) -> dict:
        directory = ctx.root / "scripts/container/thala-ctl.d"
        if mode == "ops":
            # 只替換容器簽收，不接觸實際 HOME 或容器。
            sample = ctx.run(
                "bash",
                "-c",
                r"""
set -eu
source "$1"
thala_ctl_ops_receipt_or_defer() { printf '%s %s\n' "$1" "$2"; }
thala_ctl_is_direct() { return 1; }
thala_ctl_ops_hook advance-target
""",
                "test",
                directory / "ops-log.sh",
                env={"THALA_HOST_ROOT": str(root)},
            )
            check(sample.text() == f"4102444800000-{count} {head}\n", "簽收參數不符")
            with path.open("r+b") as stream:
                stream.seek(size)
                check(stream.read() == expected, "追加內容不同")
                stream.truncate(size)
        else:
            sample = ctx.run(
                "python3",
                "-I",
                "-B",
                "-c",
                "import runpy,sys,pathlib;runpy.run_path(sys.argv[1])['verify'](pathlib.Path(sys.argv[2]))",
                directory / "m5-finalize.py",
                root,
            )
            check(not sample.text(), "清單驗證有額外輸出")
        check(
            not sample.stderr.stat().st_size and digest(path) == original,
            "內容遭修改或有診斷",
        )
        return dict(sample.metrics(), input_bytes=size, input_sha256=original)

    return paired(run, {"baseline": revision}, measure(before), measure(run))
