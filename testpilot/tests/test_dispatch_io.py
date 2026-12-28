"""用固定紀錄檢查 SQLite 寫入鎖和下層同步時間的換算。"""

import unittest

from thala_testpilot.dispatch_io import io_times


class DispatchIOTests(unittest.TestCase):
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
