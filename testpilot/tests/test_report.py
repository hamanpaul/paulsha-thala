"""驗證彙整時保留失敗紀錄，拒絕不同來源、重複或不對稱的量測。"""

import json
import tempfile
import unittest
from pathlib import Path

from thala_testpilot.process import CheckFailed
from thala_testpilot.report import (
    collect,
    coverage,
    pairs,
    positive,
    render,
    sample_pairs,
)


class ReportTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.dir = self.root / "plugins/thala/reports/example"
        self.case = "compare-release-native"
        self.folder = self.dir / "artifacts" / self.case / "run"
        self.folder.mkdir(parents=True)
        self.info = {
            "run_id": "example",
            "plugin_name": "thala",
            "status": "ok",
            "overall": "FAIL",
            "unfinished_case_ids": [],
            "selected_case_ids": [self.case, "gate-test"],
            "provenance": {
                "core": {"sha256": "a" * 64, "version": "1.0.0"},
                "plugin": {"sha256": "b" * 64},
                "sdk": "2.0",
                "source_fixed": True,
                "cases": {self.case: "c" * 64, "gate-test": "d" * 64},
            },
        }
        self.rev, self.tree, self.base = ("1" * 40, "2" * 40, "3" * 40)
        self.save()
        rows = [
            {"case_id": name, "result": result, "round": 1, "attempts_used": 1}
            for name, result in [(self.case, "Pass"), ("gate-test", "Fail")]
        ]
        (self.dir / "results.jsonl").write_text(
            "".join(json.dumps(x) + "\n" for x in rows)
        )
        (self.folder / "001.out").write_text(self.rev + "\n" + self.tree + "\n")
        (self.folder / "metrics.json").write_text(
            json.dumps(
                {
                    "revision": self.rev,
                    "tree": self.tree,
                    "baseline": self.base,
                    "total_bytes": 300,
                    "equal_fields": 4,
                }
            )
        )
        (self.folder / "pair.json").write_text(
            json.dumps(
                {
                    "baseline": self.base,
                    "before": {"total_bytes": 3000},
                    "after": {"total_bytes": 300},
                }
            )
        )

    def save(self):
        (self.dir / "run.json").write_text(json.dumps(self.info))

    def read(self, *paths):
        return collect(list(paths) or [self.root], self.rev, self.tree, self.base)

    def test_archived_coverage_keeps_multiplicity_and_excludes_timings(self):
        def record(name, case, rev, count, skipped):
            root = self.root / name
            directory = root / "plugins/thala/reports" / name
            folder = directory / "artifacts" / case / "run"
            folder.mkdir(parents=True)
            info = dict(
                self.info, run_id=name, overall="PASS", selected_case_ids=[case]
            )
            info["provenance"]["cases"] = {case: "c" * 64}
            (directory / "run.json").write_text(json.dumps(info))
            (directory / "results.jsonl").write_text(
                json.dumps(
                    {"case_id": case, "result": "Pass", "round": 1, "attempts_used": 1}
                )
            )
            (folder / "001.out").write_text(rev + " " + self.tree)
            metrics = {
                "revision": rev,
                "tree": self.tree,
                "checkout_clean": True,
                "passed": count - skipped,
                "ignored": skipped,
                "failed": 0,
                "gates": 1,
                "elapsed_ns": 31,
            }
            destination = folder
            if case == "compare-test-inventory":
                metrics.update(
                    baseline=self.base,
                    baseline_passed=count - skipped,
                    baseline_ignored=skipped,
                    baseline_elapsed_ns=208,
                )
                destination = folder / "baseline"
                destination.mkdir()
            (folder / "metrics.json").write_text(json.dumps(metrics))
            case_name = ["src/lib.rs", "lib", "example"]
            (destination / "inventory.json").write_text(
                json.dumps(
                    {
                        "targets": [[case_name[:2], 1]],
                        "tests": [[case_name, count]],
                        "ignored": [[case_name, skipped]] if skipped else [],
                    }
                )
            )
            return root

        reference = record("ref", "compare-test-inventory", "f" * 40, 3, 0)
        current = record("now", "measure-workspace-cpu", self.rev, 2, 1)
        roots = [reference, current]
        result = coverage(roots, self.root, self.rev, self.tree, self.base)
        self.assertEqual(
            (
                result["tests_removed"],
                result["active_removed"],
                result["ignored_added"],
            ),
            (1, 2, 1),
        )
        self.assertNotIn("time_ratio", result)
        self.assertNotIn("elapsed_ns", result)
        with self.assertRaises(CheckFailed):
            coverage(roots, self.root / "bad", self.rev, self.tree, "0" * 40)
        with self.assertRaises(CheckFailed):
            coverage(roots, self.root / "dirty", self.rev, "1" * 40, self.base)
        file = next(current.rglob("inventory.json"))
        payload = json.loads(file.read_text())
        payload["tests"][0][1] = 3
        file.write_text(json.dumps(payload))
        with self.assertRaises(CheckFailed):
            coverage(roots, self.root / "wrong", self.rev, self.tree, self.base)

    def test_failed_round_is_retained_without_polluting_medians(self):
        data, manifest = self.read()
        self.assertEqual(len(data), 1)
        data[self.case, "total_bytes"].extend([(2, 1), (4000, 500)])
        md, result = render(data, manifest)
        self.assertEqual(
            result, {"cases": 2, "failed": 1, "goals_met": 1, "measurements": 1}
        )
        self.assertIn("10.00×", md)
        self.assertIn("gate-test", md)
        self.assertFalse(manifest["attempts"][-1]["identified"])
        self.assertIn("results.jsonl", manifest["files"]["example"])

    def test_replay_from_archived_sources_preserves_failures_and_omits_other_files(
        self,
    ):
        summary = self.root / "summary"
        (self.folder / "other.out").write_text("irrelevant")
        data, manifest = collect(
            [self.root], self.rev, self.tree, self.base, archive=summary
        )
        copied = summary / self.dir.relative_to(self.root)
        self.assertFalse(list(copied.rglob("other.out")))
        self.assertEqual(
            {str(f.relative_to(copied)) for f in copied.rglob("*") if f.is_file()},
            set(manifest["files"]["example"]),
        )
        (self.folder / "pair.json").unlink()
        replay, again = self.read(summary)
        self.assertEqual(render(data, manifest), render(replay, again))
        self.assertEqual(manifest, again)

    def test_successful_test_commands_keep_counts_and_elapsed_time(self):
        path = self.folder / "metrics.json"
        payload = json.loads(path.read_text())
        payload.update(passed=42, ignored=2, python_tests=7, elapsed_ns=1_125_000_000)
        path.write_text(json.dumps(payload))
        md, _ = render(*self.read())
        self.assertIn("| run | 42 | 2 | 7 | 1.125 |", md)
        self.assertEqual(md.count("| gate-test |"), 1)
        payload["target_seconds"] = [["github_refresh", 0.42], ["m5_trial_gate", 1.01]]
        path.write_text(json.dumps(payload))
        md, _ = render(*self.read())
        self.assertIn("| 1.125 | m5_trial_gate (1.01 s) |", md)
        payload["target_seconds"] = [["invalid|name", 0.2]]
        path.write_text(json.dumps(payload))
        with self.assertRaisesRegex(CheckFailed, "測試目標"):
            self.read()

    def test_clock_report_matches_names_and_keeps_cargo_time_separate(self):
        wall = "test-github-backoff-wall"
        fast = "test-github-backoff-deadline"
        self.info.update(overall="PASS", selected_case_ids=[wall, fast])
        self.info["provenance"]["cases"] = {wall: "c" * 64, fast: "d" * 64}
        self.save()
        rows = []
        for case, elapsed, seconds in ((wall, 201, 180), (fast, 10, 5)):
            rows.append(
                {"case_id": case, "result": "Pass", "round": 1, "attempts_used": 1}
            )
            folder = self.dir / "artifacts" / case / "run"
            folder.mkdir(parents=True)
            (folder / "001.out").write_text(self.rev + "\n" + self.tree + "\n")
            (folder / "003.out").write_text("test c6 ... ok\n")
            (folder / "metrics.json").write_text(
                json.dumps(
                    {
                        "revision": self.rev,
                        "tree": self.tree,
                        "elapsed_ns": elapsed * 10**9,
                        "passed": 1,
                        "ignored": 0,
                        "failed": 0,
                        "python_tests": 0,
                        "stdout": "003.out",
                        "target_seconds": [["github_refresh", seconds]],
                    }
                )
            )
        (self.dir / "results.jsonl").write_text(
            "".join(json.dumps(x) + "\n" for x in rows)
        )

        def report():
            return collect([self.root], self.rev, self.tree, self.base, clocks=True)

        data, manifest = report()
        text, _ = render(data, manifest, clocks=True)
        self.assertIn("20.10×", text)
        self.assertIn("36.00×", text)
        next(x for x in manifest["attempts"] if x["case"] == fast)["tests"][0][
            "seconds"
        ] = 0
        render(data, manifest, clocks=True)
        self.assertIsNone(manifest["clock_results"][1]["ratio"])
        manifest["attempts"].pop()
        with self.assertRaisesRegex(CheckFailed, "必須同時提供"):
            render(data, manifest, clocks=True)
        (folder / "003.out").write_text("test other ... ok\n")
        with self.assertRaisesRegex(CheckFailed, "測試內容不符"):
            render(*report(), clocks=True)
        (folder / "003.out").write_text("")
        with self.assertRaisesRegex(CheckFailed, "通過數不符"):
            report()

    def test_rc_clock_uses_command_time_and_checks_counts(self):
        _, manifest = self.read()
        wall, fast = manifest["attempts"]
        wall["case"], fast["case"] = "test-regressions-rc-wall", "test-regressions-rc"
        for attempt in (wall, fast):
            attempt.update(
                passed=True,
                tests=[
                    {
                        "passed": 0,
                        "ignored": 0,
                        "python": 79,
                        "ns": 10**9,
                        "step": "run",
                        "longest": "",
                    }
                ],
            )
        render({}, manifest, clocks=True)
        self.assertEqual([t["scope"] for t in manifest["clock_results"]], ["命令"])
        fast["tests"][0]["python"] -= 1
        with self.assertRaisesRegex(CheckFailed, "測試內容不符"):
            render({}, manifest, clocks=True)

    def test_rejects_dirty_checkout_even_if_commit_matches(self):
        path = self.folder / "metrics.json"
        payload = json.loads(path.read_text())
        payload["checkout_clean"] = False
        path.write_text(json.dumps(payload))
        with self.assertRaisesRegex(CheckFailed, "未提交"):
            self.read()
        payload["checkout_clean"] = True
        path.write_text(json.dumps(payload))
        self.assertTrue(self.read()[0])

    def test_rejects_duplicate_inputs_and_wrong_tree(self):
        with self.assertRaises(CheckFailed):
            self.read(self.root, self.root)
        with self.assertRaises(CheckFailed):
            collect([self.root], self.rev, self.rev, self.base)
        with self.assertRaises(CheckFailed):
            collect([self.root], self.rev, self.tree, self.rev)

    def test_rejects_unfinished_or_modified_sources(self):
        self.info["unfinished_case_ids"] = [self.case]
        self.save()
        with self.assertRaises(CheckFailed):
            self.read()
        self.info["unfinished_case_ids"] = []
        self.info["provenance"]["source_fixed"] = False
        self.save()
        with self.assertRaises(CheckFailed):
            self.read()

    def test_unpaired_samples_and_invalid_clocks(self):
        for n in (True, 0, -1, float("inf"), float("nan")):
            with self.assertRaises(CheckFailed):
                positive(n)
        rows = [
            {"workload": "one", "version": v, "round": 1, "ns": 5}
            for v in ("baseline", "candidate")
        ]
        m = {"samples": 2, "workloads": 1, "ratios": {"one": 1}}
        self.assertEqual(
            list(sample_pairs("compare-wait", rows, m)),
            [("compare-wait/one", "ns", 5, 5)],
        )
        with self.assertRaises(CheckFailed):
            list(sample_pairs("compare-wait", [rows[0], rows[0]], m))
        rows[-1]["round"] = 2
        with self.assertRaises(CheckFailed):
            list(sample_pairs("compare-wait", rows, m))

    def test_doctor_verifies_three_outputs_and_compares_endpoints(self):
        rows = [
            {
                "workload": "rare",
                "version": v,
                "round": 1,
                "sha256": "same",
                "entries": 3,
                "ns": t,
                "read_ns": t - 1,
            }
            for v, t in [("baseline", 32), ("read", 64), ("candidate", 8)]
        ]
        m = {"samples": 3, "workloads": 1, "ratios": {"rare": 4}}
        case = "compare-doctor-cycle"
        self.assertEqual(
            list(sample_pairs(case, rows, m)),
            [(case + "/rare", "read_ns", 31, 7), (case + "/rare", "ns", 32, 8)],
        )
        self.assertEqual(
            list(sample_pairs("compare-doctor-witness", rows, m)),
            [
                (name.replace(case, "compare-doctor-witness"), kind, a, b)
                for name, kind, a, b in sample_pairs(case, rows, m)
            ],
        )
        for key, value in [
            ("sha256", "changed"),
            ("entries", 2),
            ("read_ns", 65),
            ("version", "other"),
        ]:
            broken = [rows[0], {**rows[1], key: value}, rows[2]]
            with self.assertRaises(CheckFailed):
                list(sample_pairs(case, broken, m))

    def test_pinned_egress_requires_each_workload_round_and_matching_cpu(self):
        for case, modes in [
            ("compare-egress-pinned", ["dense", "evidence"]),
            ("compare-egress-frequent-pinned", ["frequent"]),
        ]:
            rows = [
                {"workload": mode, "round": i, "cpu": cpu, "version": v, "ns": 10}
                for mode in modes
                for i, cpu in enumerate([3, 8, 8], 1)
                for v in ("baseline", "candidate")
            ]
            m = {
                "samples": len(rows),
                "workloads": len(modes),
                "ratios": dict.fromkeys(modes, 1),
                "cpus": [3, 8, 8],
            }
            self.assertEqual(len(list(sample_pairs(case, rows, m))), len(rows) // 2)
            with self.assertRaises(CheckFailed):
                list(sample_pairs(case, rows[2:], {**m, "samples": len(rows) - 2}))
            rows[0]["cpu"] = 8
            with self.assertRaises(CheckFailed):
                list(sample_pairs(case, rows, m))

    def test_cpu_pairs_are_distinct_from_elapsed_time(self):
        rows = [
            {
                "workload": "one",
                "version": v,
                "round": 1,
                "clock": "thread_cpu",
                "ns": 10,
            }
            for v in ("baseline", "candidate")
        ]
        m = {"samples": 2, "workloads": 1, "ratios": {"one": 1}}
        self.assertEqual(
            list(sample_pairs("compare-merge-queue", rows, m)),
            [("compare-merge-queue/one", "cpu_ns", 10, 10)],
        )
        rows[1]["clock"] = "wall"
        with self.assertRaises(CheckFailed):
            list(sample_pairs("compare-merge-queue", rows, m))

    def test_snapshot_start_pairs_use_the_same_cores(self):
        rows = [
            {"workload": mode, "version": v, "round": i, "ns": 10, "cpus": cpus}
            for mode, cpus in (("single", [2]), ("parallel", [2, 5]))
            for i in range(1, 10)
            for v in ("baseline", "candidate")
        ]
        metrics = {
            "samples": 36,
            "workloads": 2,
            "ratios": {"single": 1, "parallel": 1},
            "cpus": [2, 5],
        }

        def results():
            return list(sample_pairs("compare-snapshot-starts", rows, metrics))

        self.assertEqual(len(results()), 18)
        rows[-1]["cpus"] = [2, 6]
        with self.assertRaises(CheckFailed):
            results()
        del rows[-2:]
        metrics["samples"] = 34
        with self.assertRaises(CheckFailed):
            results()

    def test_snapshot_seconds_render_first_read_replays_and_cpu_time(self):
        data, manifest = self.read()
        data.clear()
        rows = [
            {
                "workload": "ro",
                "version": v,
                "round": 1,
                "ns": 10_000_000,
                "cpu_ns": 12_000_000,
                "first_ns": n,
            }
            for v, n in [("baseline", 30_000_000), ("candidate", 20_000_000)]
        ]
        metrics = {"samples": 2, "workloads": 1, "ratios": {"ro": 1}}
        for case in ("compare-snapshot-readers", "compare-snapshot-transactions"):
            for label, field, old, new in sample_pairs(case, rows, metrics):
                data[label, field].append((old, new))
        md, stats = render(data, manifest)
        self.assertEqual(stats["measurements"], 6)
        self.assertEqual(
            md.count("| 首次讀取秒數 | 1 | 0.03 | 0.02 | 1.50× | 100× |"), 2
        )
        self.assertEqual(md.count("| 整批操作秒數 | 1 | 0.01 | 0.01 |"), 2)
        self.assertEqual(md.count("| CPU 秒數 | 1 | 0.012 | 0.012 |"), 2)

    def test_first_snapshot_read_is_separate_from_replays(self):
        rows = [
            {"workload": "ro", "version": v, "round": 1, "ns": 10, "first_ns": n}
            for v, n in [("baseline", 30), ("candidate", 20)]
        ]
        m = {"samples": 2, "workloads": 1, "ratios": {"ro": 1}}
        for case in ("compare-snapshot-readers", "compare-snapshot-transactions"):
            self.assertEqual(
                list(sample_pairs(case, rows, m)),
                [(f"{case}/ro", "first_ns", 30, 20), (f"{case}/ro", "ns", 10, 10)],
            )
            with self.assertRaises(CheckFailed):
                list(sample_pairs(case, [rows[0], {**rows[1], "first_ns": 0}], m))

    def test_process_scan_uses_each_versions_record_count(self):
        rows = [
            {
                "workload": "scan",
                "version": v,
                "round": 1,
                "iterations": 32,
                "records": count,
                "ns": 300,
                "cpu_ns": 256,
            }
            for v, count in (("baseline", 32), ("candidate", 64))
        ]
        case = "compare-installer-processes"

        def read():
            return list(
                sample_pairs(
                    case, rows, {"samples": 2, "workloads": 1, "ratios": {"scan": 1}}
                )
            )

        self.assertEqual(
            read(),
            [
                (case + "/scan", "cpu_per_record_ns", 8, 4),
                (case + "/scan", "ns", 300, 300),
                (case + "/scan", "cpu_ns", 256, 256),
            ],
        )
        rows[0]["records"] = 31
        with self.assertRaises(CheckFailed):
            read()

    def test_elapsed_and_cpu_time_preserve_both_clocks(self):
        rows = [
            {"workload": "0", "version": v, "round": 1, "ns": 24, "cpu_ns": 11}
            for v in ("baseline", "candidate")
        ]

        def read():
            return list(
                sample_pairs(
                    "compare-trial-usage",
                    rows,
                    {"samples": 2, "workloads": 1, "ratios": {"0": 1}},
                )
            )

        self.assertEqual(
            read(),
            [
                ("compare-trial-usage/0", "ns", 24, 24),
                ("compare-trial-usage/0", "cpu_ns", 11, 11),
            ],
        )
        del rows[0]["cpu_ns"]
        with self.assertRaises(CheckFailed):
            read()

    def test_comparisons_inside_one_process_keep_clock_and_require_a_baseline(self):
        item = {
            "baseline": self.base,
            "clock": "thread_cpu",
            "workloads": 1,
            "samples": {"route-1": {"reference_ns": 50, "candidate_ns": 12}},
        }

        def collect_pair():
            return list(pairs("compare-route-evidence", self.folder, item, None))

        self.assertEqual(
            collect_pair(), [("compare-route-evidence/route-1", "cpu_ns", 50, 12)]
        )
        item["clock"] = "wall"
        self.assertEqual(collect_pair()[0][1], "probe_ns")
        item["workloads"] = 2
        with self.assertRaises(CheckFailed):
            collect_pair()
        item["workloads"] = 1
        del item["baseline"]
        with self.assertRaises(CheckFailed):
            collect_pair()

    def test_missing_pair_is_not_silently_lost(self):
        (self.folder / "pair.json").unlink()
        with self.assertRaises(CheckFailed):
            self.read()
