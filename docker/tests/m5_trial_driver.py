#!/usr/bin/env python3
"""M5 試跑驅動骨架（規格 §11.3、S-13）：`--mode rehearsal|trial|fault` 同一支。

WP0 骨架：只印用法並以退出碼 2 結束；實作由 WP17（m5-fault-gate）與 WP18 交付。
"""

import sys


def main(argv: list[str]) -> int:
    del argv
    print("用法：m5_trial_driver.py --mode rehearsal|trial|fault（尚未實作，見規格 §11.3）", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
