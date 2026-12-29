"""核對隨 wheel 發布的來賓腳本、測試清單與輸入邊界。"""

import subprocess
import unittest

from thala_testpilot.build import PROBES
from thala_testpilot.monitor import LIMIT, percentiles, request, wire_inputs
from thala_testpilot.timings import LEDGERS, WAITS, record, trial_commands


class ExtendedTests(unittest.TestCase):
    def test_trial_commands_cover_each_path_in_all_four_forms(self):
        commands = list(trial_commands())
        self.assertEqual(len(commands), 108)
        self.assertEqual(len(set(commands)), len(commands))
        paths = {cmd[3:] for cmd in commands if cmd[:3] == ("thala", "help", "trial")}
        self.assertEqual(len(paths), 27)
        for path in paths:
            self.assertIn(("thala", "trial", *path, "--help"), commands)
            self.assertIn(("thala", "trial", *path, "--not-an-option"), commands)
            self.assertIn(
                ("thala", "--config", "unused", "trial", *path, "--help"), commands
            )

    def test_massif_peak_requires_one_complete_snapshot(self):
        from thala_testpilot.footprint import peak_heap
        from thala_testpilot.process import CheckFailed

        peak = "snapshot=0\nmem_heap_B=2017\nmem_heap_extra_B=0\nheap_tree=peak\n"
        later = "snapshot=1\nmem_heap_B=32\nmem_heap_extra_B=8\nheap_tree=empty\n"
        self.assertEqual(
            peak_heap(peak + later), {"heap_bytes": 2017, "heap_extra_bytes": 0}
        )
        for invalid in (
            later,
            peak + peak,
            peak.replace("2017", "-3"),
            peak.replace("mem_heap_extra_B=0\n", "") + later,
            peak + "mem_heap_B=3\n",
            peak.replace("2017", "0"),
        ):
            with self.subTest(invalid=invalid), self.assertRaises(CheckFailed):
                peak_heap(invalid)

    def test_snapshot_cpu_counts_symbols_across_addresses_and_rejects_bad_events(self):
        from thala_testpilot.measure import cpu_symbols
        from thala_testpilot.process import CheckFailed

        rows = [
            "  abcd sqlite3VdbeExec",
            "   0A9 sqlite3VdbeExec",
            "  b10 <S as T>::f",
            "10",
            " ",
            "# header",
        ]
        self.assertEqual(
            cpu_symbols(rows), {"sqlite3VdbeExec": 2, "<S as T>::f": 1, "[unknown]": 1}
        )
        for bad in (
            [],
            [""],
            ["no-address sqlite3VdbeExec"],
            [*rows, "0.006: PERF_RECORD_LOST 32"],
        ):
            with self.assertRaises(CheckFailed):
                cpu_symbols(bad)

    def test_generic_symbols_group_by_outer_call_and_exclude_singletons(self):
        from thala_testpilot.release import generic_symbols

        sizes = {
            "f::<Vec<u8>>": 10,
            "f::<wrap::<usize>>": 6,
            "z::<u8>": 16,
            "z::<u32>": 12,
            "a::<i16>": 7,
            "a::<u16>": 9,
            "only::<bool>": 900,
            "f": 100,
        }
        self.assertEqual(
            generic_symbols(sizes), [[28, 2, "z"], [16, 2, "a"], [16, 2, "f"]]
        )

    def test_symbol_changes_keep_additions_removals_and_stable_order(self):
        from thala_testpilot.process import CheckFailed
        from thala_testpilot.release import symbol_changes

        before = {"thala": {"gone": 12, "same": 9, "smaller": 7, "larger": 4}}
        after = {"thala": {"new": 15, "same": 9, "smaller": 4, "larger": 7}}
        self.assertEqual(
            symbol_changes(before, after),
            {"thala": [[15, "new"], [-12, "gone"], [3, "larger"], [-3, "smaller"]]},
        )
        self.assertEqual(symbol_changes(before, before), {"thala": []})
        with self.assertRaises(CheckFailed):
            symbol_changes(before, {"wrong": {}})
        with self.assertRaises(CheckFailed):
            symbol_changes({}, {})

    def test_elf_loader_keeps_symbol_versions_per_library(self):
        from thala_testpilot.process import CheckFailed
        from thala_testpilot.profiles import loader_info

        text = """
      [Requesting program interpreter: /lib/ld.so]
 0x0001 (NEEDED) Shared library: [libc.so.6]
 0x0001 (NEEDED) Shared library: [libgcc_s.so.1]
 0x0024 (RELR) 0xa20
 0x0000: Version: 1 File: libgcc_s.so.1  Cnt: 1
 0x0010: Name: GCC_3.0 Flags: none Version: 7
 0x0020: Version: 1 File: libc.so.6  Cnt: 2
 0x0030: Name: GLIBC_ABI_DT_RELR Flags: none Version: 5
 0x0040: Name: GLIBC_2.34 Flags: none Version: 2
"""
        info = loader_info(text)
        self.assertEqual(info["interpreter"], "/lib/ld.so")
        self.assertEqual(info["needed"], ["libc.so.6", "libgcc_s.so.1"])
        self.assertEqual(
            info["versions"],
            {
                "libc.so.6": ["GLIBC_2.34", "GLIBC_ABI_DT_RELR"],
                "libgcc_s.so.1": ["GCC_3.0"],
            },
        )
        self.assertTrue(info["relr"])
        self.assertFalse(loader_info(text.replace("(RELR)", "(RELA)"))["relr"])
        for bad in (
            text.replace("Cnt: 1", "Cnt: 2"),
            text.replace("Cnt: 2", "Cnt: 1"),
            text.replace("Cnt: 2", "Cnt: 3"),
            text.replace("File: libc", "File: missing"),
        ):
            with self.assertRaises(CheckFailed):
                loader_info(bad)

    def test_reservation_workloads_cover_holds_open_and_settled_queries(self):
        import sqlite3
        from contextlib import closing

        from thala_testpilot.store_rows import RESERVATIONS, seed_reservations

        self.assertEqual(
            {mode for *_, mode in RESERVATIONS}, {"open", "hold", "settled"}
        )
        for mode in ("open", "hold", "settled"):
            with closing(sqlite3.connect(":memory:")) as db:
                seed_reservations(db, 4, 3, 2, 2, mode)
                count = db.execute("select count(*) from budget_ledger").fetchone()[0]
                self.assertEqual(count, 0 if mode == "hold" else 8)
                self.assertEqual(
                    db.execute("select count(*) from budget_holds").fetchone()[0],
                    4 if mode == "hold" else 0,
                )

    def test_doctor_history_profiles_have_matching_outputs(self):
        from thala_testpilot.doctor import COUNTS, VERDICTS

        self.assertEqual(set(COUNTS), set(VERDICTS))
        self.assertEqual(COUNTS["bad"], (20000, 0))
        self.assertEqual(COUNTS["clean"], (1000000, 0))
        self.assertGreater(COUNTS["sparse"][1], 0)
        self.assertEqual(COUNTS["rare"], (16384, 16383))

    def test_probe_build_locks_only_its_target_and_releases_after_failure(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory

        from thala_testpilot.build import probe_build

        with TemporaryDirectory() as directory:
            target = Path(directory) / "target"
            other = target / "testpilot-base" / "revision"
            with self.assertRaisesRegex(RuntimeError, "中斷"), probe_build(target, 0):
                with self.assertRaises(TimeoutError), probe_build(target, 0):
                    self.fail("同一個目錄被同時取用")
                with probe_build(other, 0):
                    raise RuntimeError("中斷")
            with probe_build(target, 0), probe_build(other, 0):
                self.assertTrue(target.is_dir())

    def test_guest_manifests_are_complete(self):
        for path in PROBES.glob("*.sh"):
            with self.subTest(path=path.name):
                subprocess.run(["bash", "-n", path], check=True)
        pairs = [
            line.split()
            for line in (PROBES / "network-tests.txt").read_text().splitlines()
        ]
        self.assertEqual(len(pairs), 6)
        self.assertEqual(len({name for _, name in pairs}), 6)
        self.assertEqual(sum("ipv6" in name for _, name in pairs), 1)
        targets = (PROBES / "x86-targets.txt").read_text().splitlines()
        self.assertEqual(len(set(targets)), 13)
        self.assertEqual(len(targets), 13)
        for line in (PROBES / "x86-packages.sha256").read_text().splitlines():
            self.assertRegex(line, r"^[a-f0-9]{64}  [^/ ]+_amd64\.deb$")

    def test_monitor_latency_uses_same_rank_as_403(self):
        from thala_testpilot.process import CheckFailed

        samples = list(range(100, 0, -1))
        self.assertEqual(
            percentiles(samples), {"p50_ns": 50, "p95_ns": 95, "p99_ns": 99}
        )
        self.assertEqual(samples[0], 100)
        for truncated in (samples[:99], [0] + samples[:99], samples + [101]):
            with self.assertRaises(CheckFailed):
                percentiles(truncated)

    def test_wire_inputs_include_exact_boundaries(self):
        cases = dict(wire_inputs())
        self.assertEqual(len(cases), 32)
        for side in ["left", "right"]:
            for size in [LIMIT - 1, LIMIT, LIMIT + 1]:
                first, _, second = cases[f"{side}-{size}"].partition(b"\n")
                self.assertEqual(len(first) + 1, size)
                self.assertEqual(
                    second, request("decision_queue") if size <= LIMIT else b""
                )
        self.assertNotEqual(cases["eof-blank"], cases["empty"])

    def test_interleaving_uses_per_mode_medians(self):
        import tempfile
        from pathlib import Path
        from types import SimpleNamespace

        with tempfile.TemporaryDirectory(dir="/tmp") as directory:
            rows = [
                {"workload": mode, "version": version, "ns": cost}
                for mode in WAITS
                for version, values in [
                    ("baseline", [3, 6, 3000]),
                    ("candidate", [1, 2, 8]),
                ]
                for cost in values
            ]
            totals = record(SimpleNamespace(out=Path(directory)), rows)
            self.assertEqual(totals["ratios"], dict.fromkeys(WAITS, 3))
            self.assertEqual(len(set(LEDGERS)), 7)

    def test_doc_tests_count_without_executable(self):
        from thala_testpilot.inventory import reports
        from thala_testpilot.virtual import executables

        output = (
            "     Running tests/a.rs (target/debug/deps/a-1234)\n"
            "test result: ok. 3 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.60s\n"
            "   Doc-tests thala_store\n"
            "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"
        )
        entries = list(reports(output))
        self.assertEqual(len(entries), 2)
        self.assertEqual(
            list(executables(entries)), [("target/debug/deps/a-1234", entries[0][-1])]
        )

    def test_transaction_matrix_includes_writes_and_both_rollbacks(self):
        from thala_testpilot.transactions import TRANSACTIONS

        self.assertEqual(
            {key for key, _, _ in TRANSACTIONS},
            {"checked", "ro", "empty-write", "self", "cross", "deferred", "immediate"},
        )
        self.assertEqual(sum(rounds * 2 for _, _, rounds in TRANSACTIONS), 82)

    def test_reader_comparisons_cover_the_last_slot_and_eviction(self):
        from thala_testpilot.transactions import READER_COUNTS

        self.assertEqual(
            {key for key, _, _ in READER_COUNTS},
            {"readers-1", "readers-2", "readers-4", "readers-5"},
        )
        self.assertEqual(sum(rounds * 2 for _, _, rounds in READER_COUNTS), 32)

    def test_private_function_requires_unique_top_level_definition(self):
        from thala_testpilot.domain import functions
        from thala_testpilot.process import CheckFailed

        source = "pub(crate) fn example() {\n    if true {\n    }\n}\n"
        self.assertEqual(functions(source, "example"), source.strip())
        for invalid in (
            "",
            source + source,
            "fn example() {}\nfn other() {\n}\n",
            "    " + source,
        ):
            with self.subTest(invalid=invalid), self.assertRaises(CheckFailed):
                functions(invalid, "example")

    def test_worker_history_requires_matching_rounds_and_notices(self):
        from thala_testpilot.process import CheckFailed
        from thala_testpilot.shadow import worker_samples

        rows = [f"TPWORK active {index} 123 0" for index in range(1, 4)]
        passed = "test result: ok. 1 passed; 0 failed; 0 ignored;"
        output = "\n".join([*rows, passed])
        checks = {}
        self.assertEqual(len(worker_samples("baseline", "active", output, checks)), 3)
        observed = worker_samples(
            "candidate", "active", output.replace("123", "31"), checks
        )
        self.assertEqual([r["ns"] for r in observed], [31, 31, 31])
        for invalid in (
            output.replace(passed, ""),
            output.replace(rows[0], ""),
            output.replace(rows[0], rows[1]),
            output.replace("active", "removed"),
            output.replace("123 0", "123 1"),
            output.replace("123 0", "0 0"),
        ):
            with self.subTest(invalid=invalid), self.assertRaises(CheckFailed):
                worker_samples("candidate", "active", invalid, checks)

    def test_smaps_only_counts_rss(self):
        from thala_testpilot.footprint import mappings

        data = (
            "0000-1000 r-xp 0 00:00 0 /bin/thala\nSize: 16 kB\nRss: 4 kB\nPss: 1 kB\n"
            "1000-3000 rw-p 0 00:00 0\nRss: 8 kB\n"
            "3000-4000 r-xp 0 00:00 1 /lib/libc.so.6\nRss: 4 kB\n"
            "4000-5000 r--p 0 00:00 0 /bin/thala\nRss: 4 kB\n"
        )
        self.assertEqual(
            mappings(data), {"thala": 8, "anon": 8, "dynamic": 4, "total": 20}
        )

    def test_ship_matrix_keeps_every_order(self):
        from thala_testpilot.timings import SHIP_PATHS

        self.assertEqual(sum(2 * rounds for *_, rounds in SHIP_PATHS), 138)
        self.assertEqual(
            {mode for mode, n, _, _ in SHIP_PATHS if n == 32768},
            {
                "grouped",
                "shuffled",
                "unique",
                "repeated",
                "forward",
                "lineage",
                "hunks",
            },
        )

    def test_paired_cores_stay_in_affinity(self):
        from thala_testpilot.timings import paired_cpus

        self.assertEqual(paired_cpus({7}), (7, 7, 7))
        self.assertEqual(paired_cpus({3, 8}), (3, 8, 8))
        self.assertEqual(paired_cpus({4, 6, 9, 18, 19}), (4, 9, 19))

    def test_child_clock_records_child_and_status(self):
        import tempfile
        from pathlib import Path

        from thala_testpilot.process import Run
        from thala_testpilot.timings import build_meter, read_clock

        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            runner = Run(root, root / "work", root / "out", 30)
            timer = build_meter(runner)
            result = runner.run(
                timer,
                "/bin/sh",
                "-c",
                "echo 123; exit 2",
                cwd=runner.work,
                require_success=False,
            )
            self.assertEqual(result.exit_code, 2)
            self.assertEqual(result.text(), "123\n")
            info = read_clock(runner.work)
            self.assertGreater(info["ns"], 0)
            self.assertGreater(info["peak_rss_kib"], 0)
            self.assertFalse((runner.work / "clock.json").exists())

    def test_statx_counts_descriptor_and_path(self):
        from thala_testpilot.timings import statx_count

        rows = [
            'statx(4</proc/10/stat>, "", AT_EMPTY_PATH, STATX_ALL, {}) = 0',
            'statx(AT_FDCWD, "/proc/10/stat", 0, STATX_ALL, {}) = 0',
            'statx(4</proc/10/status>, "", AT_EMPTY_PATH, STATX_ALL, {}) = 0',
            'statx(AT_FDCWD, "/tmp/stat", 0, STATX_ALL, {}) = 0',
            'openat(AT_FDCWD, "/proc/10/stat", O_RDONLY) = 4</proc/10/stat>',
        ]
        self.assertEqual([statx_count([row]) for row in rows], [1, 1, 0, 0, 0])

    def test_raw_usage_corpus_is_reproducible(self):
        import tempfile
        from pathlib import Path

        from thala_testpilot.raw_usage import EXPECTED, corpus

        self.assertEqual(sum(EXPECTED.values()), 3072)
        with tempfile.TemporaryDirectory(dir="/tmp") as work:
            a, b = Path(work) / "a", Path(work) / "b"
            for folder in (a, b):
                folder.mkdir()
                corpus(folder, 8)
            self.assertEqual(len(list(a.rglob("input"))), 8)
            for path in a.glob("*/*"):
                self.assertEqual(
                    path.read_bytes(), (b / path.relative_to(a)).read_bytes()
                )
