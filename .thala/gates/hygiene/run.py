"""thala 衛生 gate 的 worktree-exec 入口（M5 出關 P11）；邏輯在 thala_hygiene.py。"""

import sys

import thala_hygiene

sys.exit(thala_hygiene.main(sys.argv[1:]))
