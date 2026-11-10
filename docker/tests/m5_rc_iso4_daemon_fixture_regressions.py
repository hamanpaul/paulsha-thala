#!/usr/bin/env python3
"""WP18 ISO-4 daemon fixture: M5 job manifest and directory cleanup targets.

The root daemon fixture must insert a job whose input manifest decodes
(including skill_list_digest) and must hold the UID with a directory residue.
A regular file at a cleanup path makes remove_dir_all fail with ENOTDIR, which
is not the hold this fixture is asserting.
"""

import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
UID_DAEMON = ROOT / "crates" / "thala-daemon" / "tests" / "uid_daemon.rs"


class Iso4DaemonFixture(unittest.TestCase):
    def test_iso4_daemon_fixture_manifest_and_directory_hold(self):
        text = UID_DAEMON.read_text(encoding="utf-8")
        seed_at = text.index("fn iso4_daemon_job_seed")
        seed = text[seed_at:text.index("\nfn ", seed_at + 1)]
        self.assertIn("InputManifest", seed)
        self.assertIn("SkillListSnapshot", seed)
        self.assertIn("list_digest()", seed)
        self.assertIn("skill_list_digest:", seed)
        self.assertNotIn("'{}'", seed)
        self.assertNotIn('"d-stage"', seed)
        self.assertNotIn('"d-skills"', seed)
        self.assertNotIn('"d-manifest"', seed)
        self.assertNotIn('Digest::of("iso4-daemon-skills")', seed)
        self.assertNotIn('Digest::of(&"iso4-daemon-skills")', seed)

        insert_at = text.index("fn insert_iso4_daemon_job")
        insert = text[insert_at:text.index("\nfn ", insert_at + 1)]
        self.assertIn("insert_snapshot", insert)
        self.assertIn("workflow_identity", insert)
        self.assertNotIn("'d-spec'", insert)
        self.assertNotIn("'wf-iso4-daemon'", insert)
        self.assertNotIn('"d-spec"', insert)
        self.assertNotIn('"wf-iso4-daemon"', insert)

        hold_at = text.index(
            "fn m5_iso4_daemon_loop_keeps_unlaunched_hold_until_cleanup_succeeds"
        )
        hold = text[hold_at:text.index("fn s11_6_root_daemon_db_sidecars_owned_by_core_uid")]
        self.assertIn("insert_iso4_daemon_job", hold)
        self.assertIn("iso4_daemon_place_hold", hold)
        self.assertIn("iso4_daemon_place_cleanup_targets", hold)
        self.assertNotIn("ordinary file obstacle", hold)
        self.assertNotIn("Not a directory", hold)
        self.assertNotIn("fs::write(&obstacle", hold)
        self.assertIn("清理 HOME／TMP／attempt objects／candidate失敗", hold)
        self.assertIn("可寫路徑或殘留尚未清完", hold)
        self.assertIn("已持有 ", hold)
        self.assertIn("failed cleanup must retain the UID lease", hold)
        self.assertIn("failed cleanup must not record success", hold)
        self.assertIn("cleanup_count == 1 && lease_count == 0", hold)
        self.assertIn("remove_dir_all", hold)
        self.assertIn("iso4-unlaunched-residue", text)
        self.assertIn(
            "fn m5_iso4_daemon_fixture_manifest_decodes_with_skill_list_digest", text
        )
        self.assertIn(
            "fn m5_iso4_daemon_fixture_cleanup_target_is_directory_or_absent", text
        )


if __name__ == "__main__":
    unittest.main()
