from pathlib import Path

import m5_t0_candidate


assert Path("m5-t0-result.txt").read_text(encoding="utf-8").strip() == m5_t0_candidate.EXPECTED
