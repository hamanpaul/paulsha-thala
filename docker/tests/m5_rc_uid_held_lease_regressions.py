#!/usr/bin/env python3
"""WP18: the post-clearance collection wait must keep ticking the root daemon.

The two M4 root cases share this wait. It must call the ticking helper before it
gives up, and the surrounding assertions stay in place.
"""

import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
UID_RS = ROOT / "crates" / "thala-daemon" / "tests" / "uid.rs"


class HeldLeaseCollectionWait(unittest.TestCase):
    def test_cleared_uid_collection_wait_keeps_ticking_before_deadline(self):
        text = UID_RS.read_text()
        marker = '"Core did not collect after UID cleared"'
        at = text.index(marker)
        start = text.rindex("UID reaping did not converge", 0, at)
        window = text[start:at]
        self.assertIn("pump_held_lease_collection_wait", window)
        self.assertIn('"harvest passed live leased UID"', text)
        self.assertIn(
            "a new job appeared while escaped UID was alive (including an invalid-plan Planner)",
            text,
        )
        self.assertIn("sequences.0 < sequences.1 && sequences.1 < sequences.2", text)


if __name__ == "__main__":
    unittest.main()
