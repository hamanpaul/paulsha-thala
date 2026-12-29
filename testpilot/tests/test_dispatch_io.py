"""用固定紀錄檢查 SQLite 寫入鎖和下層同步時間的換算。"""

import json
import unittest

from thala_testpilot.dispatch_io import dispatch_batches, dispatch_costs, io_times
from thala_testpilot.process import CheckFailed


class DispatchIOTests(unittest.TestCase):
    def test_dispatch_phases_keep_p99_rate_and_both_transactions(self):
        def samples(total):
            return [[total, [[1, 2, 3, 0], [0, 1, 4, 8]]] for _ in range(119)] + [
                [total * 2, [[1, 0, 0, 1], [0, 0, 0, 0]]]
            ]

        def line(rows):
            return "jpv8_timings=" + json.dumps(rows) + "\n"

        good = [samples(100), samples(20_000_100), 100, 20_000_100, 50, True]
        slow = [*good[:4], 49, False]
        self.assertEqual(dispatch_batches(line([slow, good]))[-1], good)
        details = dispatch_costs(good[0])
        self.assertEqual(details["transactions"], good[0][118][1])
        self.assertEqual(details["median_lock_ns"], [1, 0])
        for wrong in [
            [good, slow],
            [[*slow[:5], True]],
            [[*good[:2], 99, *good[3:]]],
            [[good[0][1:], *good[1:]]],
            [[samples(10), *good[1:]]],
        ]:
            with self.assertRaises(CheckFailed):
                dispatch_batches(line(wrong))

    def test_pair_only_successful_locks_on_the_same_file(self):
        lock = "fcntl(8</tmp/a/state.db-shm>, F_SETLK, {l_type=F_WRLCK, l_whence=SEEK_SET, l_start=120, l_len=1})"
        unlock = lock.replace("F_WRLCK", "F_UNLCK")
        result = io_times(
            [
                f"100.000001 {lock} = -1 EAGAIN (Resource temporarily unavailable) <0.000870>",
                f"100.000099 {unlock} = 0 <0.000069>",
                f"100.999000 {lock} = 0 <0.000035>",
                "101.000000 fdatasync(4</tmp/a/state.db-wal>) = 0 <0.001543>",
                "101.000000 fsync(4</tmp/b/unrelated>) = 0 <0.000315>",
                f"101.001660 {unlock.replace('/a/', '/b/')} = 0 <0.000145>",
                f"101.002311 {unlock} = 0 <0.000052>",
                "101.010000 clock_nanosleep(CLOCK_REALTIME, 0, {tv_sec=0, tv_nsec=2000000}, NULL) = 0 <0.002083>",
            ]
        )
        self.assertEqual(
            result,
            {
                "write_us": [3311],
                "sync_us": [1543],
                "busy": 1,
                "sleeps_ns_us": [[2000000, 2083]],
            },
        )
