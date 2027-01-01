"""deliver.py 的離線測試：真實的 git 與本機上游，GitHub 由假的 gh 代替。"""
import http.server
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "direct/deliver.py"
GH = r'''#!/usr/bin/env python3
import json, os, subprocess, sys
home = os.environ["FAKE_GH"]; path = os.path.join(home, "state.json"); state = json.load(open(path)); args = sys.argv[1:]
open(os.path.join(home, "calls"), "a").write(" ".join(args[:2]) + "\n")
remote = os.path.join(home, "upstream.git")
def git(*argv): return subprocess.run(["git", "-C", remote, *argv], capture_output=True, text=True, check=True).stdout.strip()
def value(flag): return args[args.index(flag) + 1]
def save(): json.dump(state, open(path, "w"))
def tip(pr):
    try: return git("rev-parse", "refs/heads/" + pr["branch"])
    except subprocess.CalledProcessError: return pr["head"]
prs = state["prs"]
if args[:2] == ["pr", "list"]:
    print(json.dumps([{"number": p["number"], "state": p["state"], "headRefOid": p["head"] if p["state"] != "OPEN" else tip(p), "title": p["title"], "body": p["body"]} for p in prs if p["branch"] == value("--head") and value("--state") in ("all", p["state"].lower())]))
elif args[:2] == ["pr", "create"]:
    prs.append({"number": 7 + len(prs), "state": "OPEN", "branch": value("--head"), "head": "", "body": open(value("--body-file")).read(), "title": value("--title")}); save()
elif args[:2] == ["pr", "edit"]:
    pr = next(p for p in prs if str(p["number"]) == args[2])
    if "--body-file" in args: pr["body"] = open(value("--body-file")).read()
    if "--title" in args: pr["title"] = value("--title")
    if "--add-reviewer" in args: state["requested"] = state.get("requested", 0) + 1
    save()
elif args[:2] == ["repo", "view"]: print(json.dumps({"visibility": state.get("visibility", "PUBLIC")}))
elif args[:2] == ["issue", "view"]:
    print(json.dumps({"number": int(args[2].rsplit("/", 1)[1]), "title": "要求", "body": "要有 work，token: abcdefghijklmnop。見 #77"}))
elif args[:2] == ["pr", "view"] and "closingIssuesReferences" in value("--json"):
    pr = next(p for p in prs if str(p["number"]) == args[2])
    print(json.dumps({"title": pr["title"], "body": pr["body"], "closingIssuesReferences": [{"url": n if isinstance(n, str) else f"https://github.com/team/alpha/issues/{n}"} for n in state.get("closes", [5])]}))
elif args[:2] == ["pr", "view"]:
    if state.get("garbled"): print("{}"); sys.exit()
    pr = next(p for p in prs if str(p["number"]) == args[2]); head = tip(pr)
    script = state["views"]; step = script[0] if len(script) == 1 else script.pop(0); save()
    fill = lambda text: text.replace("HEAD", head)
    view = {"state": pr["state"], "headRefOid": head, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "statusCheckRollup": [], "reviews": [], "mergeCommit": None}
    view.update(json.loads(fill(json.dumps({k: v for k, v in step.items() if k != "threads"})))); state["threads"] = step.get("threads", []); save()
    print(json.dumps(view))
elif args[:2] == ["api", "graphql"]:
    nodes = [{"isResolved": done, "path": "a.py", "line": 3, "comments": {"nodes": [{"author": {"login": "bot"}, "body": text}]}} for done, text in state.get("threads", [])]
    print(json.dumps({"data": {"repository": {"pullRequest": {"reviewThreads": {"pageInfo": {"hasNextPage": False, "endCursor": None}, "nodes": nodes}}}}}))
elif args[:2] == ["pr", "merge"]:
    pr = next(p for p in prs if str(p["number"]) == args[2]); head = tip(pr)
    if value("--match-head-commit") != head: sys.exit("head mismatch")
    tree = git("rev-parse", head + "^{tree}")
    merged = git("-c", "user.name=gh", "-c", "user.email=gh@example.invalid", "commit-tree", tree, "-p", "refs/heads/main", "-p", head, "-m", "Merge")
    git("update-ref", "refs/heads/main", merged); pr["state"] = "MERGED"; pr["head"] = head; save()
    if state.get("crash_after_merge"): state["crash_after_merge"] = False; save(); sys.exit("connection lost")
else: sys.exit("unexpected " + " ".join(args))
'''


def check(name, conclusion, when="2027-01-01T00:00:00Z", workflow="Tests", run=1, job=1):
    return {"name": name, "workflowName": workflow, "conclusion": conclusion, "startedAt": when,
            "detailsUrl": f"https://ci/actions/runs/{run}/job/{job}"}


GREEN = {
    "statusCheckRollup": [check("linux", "SUCCESS")],
    "reviews": [{"author": {"login": "copilot"}, "state": "COMMENTED", "commit": {"oid": "HEAD"}}],
}


class DeliverTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name)
        (self.home / "bin").mkdir()
        gh = self.home / "bin/gh"
        gh.write_text(GH)
        gh.chmod(0o755)
        config = self.home / "gitconfig"
        config.write_text("[user]\nname=test\nemail=test@example.invalid\n[init]\ndefaultBranch=main\n")
        self.env = {
            "PATH": f"{self.home / 'bin'}:{os.environ['PATH']}", "HOME": str(self.home), "FAKE_GH": str(self.home),
            "GIT_CONFIG_GLOBAL": str(config), "GIT_CONFIG_NOSYSTEM": "1", "LC_ALL": "C.UTF-8", "PYTHONDONTWRITEBYTECODE": "1",
        }
        self.upstream, self.source = self.home / "upstream.git", self.home / "source"
        self.git(self.home, "init", "-q", "--bare", self.upstream)
        self.git(self.home, "clone", "-q", self.upstream, self.source)
        self.write("a.py", "one\n", "first")
        self.git(self.source, "push", "-q", "origin", "main")
        self.git(self.source, "switch", "-q", "-c", "managed")
        self.write("b.py", "work\n", "work")
        self.body = self.home / "body"
        self.body.write_text("說明\n\nCloses #5\n")
        self.preflight = self.home / "preflight.sh"
        self.preflight.write_text(f"#!/bin/sh\necho \"$1\" >> '{self.home}/preflights'\ntest ! -e '{self.home}/broken'\n")
        self.preflight.chmod(0o755)
        self.configure()
        self.views(GREEN)

    def git(self, where, *argv):
        return subprocess.run(["git", *map(str, argv)], cwd=where, env=self.env, check=True, capture_output=True, text=True).stdout.strip()

    def write(self, name, text, message, where=None):
        where = where or self.source
        (where / name).write_text(text)
        self.git(where, "add", "-A")
        self.git(where, "commit", "-q", "-m", message)
        return self.git(where, "rev-parse", "HEAD")

    def configure(self, **changes):
        entry = {"github": "team/alpha", "remote": str(self.upstream), "preflight": [str(self.preflight), "{branch}"],
                 "checks": ["linux"], "reviewers": ["copilot"], "request_review": ["@copilot"]}
        entry.update(changes)
        (self.home / "deliver.json").write_text(json.dumps({"repos": {"alpha": {k: v for k, v in entry.items() if v is not None}}}))

    def state(self, **changes):
        path = self.home / "state.json"
        state = json.loads(path.read_text()) if path.exists() else {"prs": []}
        state.update(changes)
        path.write_text(json.dumps(state))
        return state

    def views(self, *views):
        self.state(views=list(views))

    def deliver(self, *extra, timeout="0"):
        done = subprocess.run(
            [sys.executable, "-I", SCRIPT, "--config", self.home / "deliver.json", "--state", self.home / "state", "--repo", "alpha",
             "--source", self.source, "--ref", "managed", "--branch", "feature/x", "--title", "feat: x", "--body", self.body,
             "--poll", "0", "--timeout", timeout, *extra],
            env=self.env, capture_output=True, text=True,
        )
        self.assertNotIn("Traceback", done.stderr)
        return done.returncode, done.stdout

    def calls(self, name):
        path = self.home / "calls"
        return path.read_text().splitlines().count(name) if path.exists() else 0

    def preflights(self):
        path = self.home / "preflights"
        return len(path.read_text().splitlines()) if path.exists() else 0

    def main(self):
        return self.git(self.upstream, "rev-parse", "main")

    def branches(self):
        return self.git(self.upstream, "for-each-ref", "--format=%(refname:short)", "refs/heads").split()

    def test_waits_for_permission_then_merges_and_cleans_up(self):
        before = self.main()
        code, out = self.deliver()
        self.assertEqual(code, 0, out)
        self.assertIn("可以合併", out)
        self.assertEqual(self.main(), before)
        code, out = self.deliver("--merge")
        self.assertEqual(code, 0, out)
        self.assertIn("已合併", out)
        self.assertEqual(self.git(self.upstream, "show", "main:b.py"), "work")
        self.assertEqual(self.branches(), ["main"])
        self.assertEqual((self.preflights(), self.calls("pr create"), self.calls("pr merge")), (1, 1, 1))
        self.assertIn("沒有要交付的提交", self.deliver("--merge")[1])
        self.assertEqual(self.calls("pr create"), 1)

    def test_configured_repo_merges_without_flag(self):
        self.configure(auto_merge=True)
        self.assertIn("已合併", self.deliver()[1])

    def test_interrupted_merge_is_not_repeated(self):
        self.state(crash_after_merge=True)
        code, out = self.deliver("--merge")
        self.assertEqual(code, 4, out)
        code, out = self.deliver("--merge")
        self.assertEqual(code, 0, out)
        self.assertEqual((self.calls("pr create"), self.calls("pr merge")), (1, 1))
        self.assertEqual(self.branches(), ["main"])

    def test_preflight_failure_stops_before_push(self):
        (self.home / "broken").touch()
        code, out = self.deliver("--merge")
        self.assertEqual(code, 3, out)
        self.assertIn("preflight 未通過", out)
        self.assertEqual(self.branches(), ["main"])
        (self.home / "broken").unlink()
        self.assertEqual(self.deliver("--merge")[0], 0)

    def test_new_commit_invalidates_earlier_results(self):
        self.assertEqual(self.deliver()[0], 0)
        self.write("b.py", "fixed\n", "fix")
        code, out = self.deliver("--merge")
        self.assertEqual(code, 0, out)
        self.assertEqual((self.preflights(), self.calls("pr create")), (2, 1))
        self.assertEqual(self.git(self.upstream, "show", "main:b.py"), "fixed")

    def test_changed_title_or_body_is_checked_again(self):
        self.configure(preflight=[str(self.preflight), "{title}", "{body}"])
        self.assertEqual(self.deliver()[0], 0)
        self.assertEqual(self.deliver()[0], 0)
        self.assertEqual(self.preflights(), 1)
        self.body.write_text("改過的說明\n")
        self.assertEqual(self.deliver()[0], 0)
        self.assertEqual(self.deliver("--title", "fix: y")[0], 0)
        self.assertEqual(self.preflights(), 3)

    def test_upstream_changes_are_merged_and_checked_again(self):
        self.git(self.source, "switch", "-q", "main")
        self.write("c.py", "other\n", "other")
        self.git(self.source, "push", "-q", "origin", "main")
        self.git(self.source, "switch", "-q", "managed")
        self.assertEqual(self.deliver("--merge")[0], 0)
        self.assertEqual(self.git(self.upstream, "show", "main:c.py"), "other")

    def test_conflict_is_reported_and_leaves_no_partial_merge(self):
        self.git(self.source, "switch", "-q", "main")
        self.write("b.py", "theirs\n", "conflict")
        self.git(self.source, "push", "-q", "origin", "main")
        for _ in range(2):
            code, out = self.deliver("--merge")
            self.assertEqual(code, 3, out)
            self.assertIn("衝突", out)
            self.assertIn("b.py", out)
        self.assertEqual((self.preflights(), self.branches()), (0, ["main"]))

    def test_stops_on_conditions_that_need_a_person(self):
        head = {"author": {"login": "copilot"}, "commit": {"oid": "HEAD"}}
        for view, text in [
            ({**GREEN, "statusCheckRollup": [check("linux", "FAILURE")]}, "CI 未通過"),
            ({**GREEN, "statusCheckRollup": [check("linux", "SUCCESS"), check("extra", "TIMED_OUT")]}, "extra"),
            ({**GREEN, "statusCheckRollup": [check("linux", "FAILURE"), check("linux", "SUCCESS", "2027-01-02T00:00:00Z", "Other")]}, "CI 未通過"),
            ({**GREEN, "threads": [[False, "會誤刪檔案"]]}, "a.py:3 會誤刪檔案"),
            ({**GREEN, "reviews": [{**head, "state": "CHANGES_REQUESTED"}]}, "要求修改"),
            ({**GREEN, "mergeable": "CONFLICTING"}, "已有新的提交"),
            ({**GREEN, "state": "CLOSED"}, "CLOSED"),
        ]:
            with self.subTest(text):
                self.views(view)
                code, out = self.deliver("--merge")
                self.assertEqual(code, 3, out)
                self.assertIn(text, out)
        self.assertEqual(self.calls("pr merge"), 0)

    def test_waits_while_results_are_missing_or_outdated(self):
        old = {"author": {"login": "copilot"}, "state": "APPROVED", "commit": {"oid": "0" * 40}}
        for view, text in [
            ({**GREEN, "statusCheckRollup": []}, "CI linux"),
            ({**GREEN, "statusCheckRollup": [check("linux", "FAILURE"), check("linux", "", "")]}, "CI linux"),
            ({**GREEN, "statusCheckRollup": [check("linux", "SKIPPED", "2027-01-02T00:00:00Z")]}, "CI linux"),
            ({**GREEN, "statusCheckRollup": [check("linux", "SUCCESS"), check("linux", "", "", "Other")]}, "CI linux"),
            ({**GREEN, "statusCheckRollup": [check("linux", "SUCCESS", run=1), check("linux", "CANCELLED", run=2)]}, "CI linux"),
            ({**GREEN, "reviews": [old]}, "copilot 審查"),
            ({**GREEN, "reviews": [{**old, "state": "DISMISSED", "commit": {"oid": "HEAD"}}]}, "copilot 審查"),
            ({**GREEN, "mergeStateStatus": "BLOCKED"}, "GitHub 允許合併"),
        ]:
            with self.subTest(text):
                self.views(view)
                code, out = self.deliver("--merge")
                self.assertEqual(code, 5, out)
                self.assertIn(text, out)
        self.assertEqual(self.calls("pr merge"), 0)
        self.assertGreater(self.state()["requested"], 0)

    def test_only_the_latest_result_of_each_check_counts(self):
        later = "2027-01-02T00:00:00Z"
        # 較舊的執行可能因排隊而較晚開始，先後看執行編號。加標籤產生的略過紀錄不算。
        self.views({**GREEN, "statusCheckRollup": [
            check("linux", "FAILURE", later, run=5, job=9), check("linux", "SUCCESS", run=12, job=3),
            check("linux", "SKIPPED", later, run=13, job=4)]})
        self.assertEqual(self.deliver("--merge")[0], 0)

    def test_progresses_through_pending_to_green(self):
        self.views({**GREEN, "statusCheckRollup": [check("linux", "", "")], "reviews": []}, {**GREEN, "reviews": []}, GREEN)
        self.assertEqual(self.deliver("--merge", timeout="60")[0], 0)
        self.assertEqual(self.state()["requested"], 1)

    def test_diverged_branch_is_never_overwritten(self):
        self.assertEqual(self.deliver()[0], 0)
        other = self.home / "other"
        self.git(self.home, "clone", "-q", "-b", "feature/x", self.upstream, other)
        tip = self.write("d.py", "theirs\n", "someone else", other)
        self.git(other, "push", "-q", "origin", "feature/x")
        self.write("b.py", "mine\n", "mine")
        self.assertEqual(self.deliver()[0], 0)
        self.git(self.upstream, "merge-base", "--is-ancestor", tip, "feature/x")

    def test_lists_claims_delivered_in_this_pull_request(self):
        done = self.git(self.source, "rev-parse", "managed")
        shipped = self.git(self.source, "rev-parse", "main")
        claim = lambda name, commit, repo="alpha": {
            "claim": name, "repo": repo, "issue": "29", "closure": {"done": {"merge_commit": commit}} if commit else None}
        listing = self.home / "claims"
        listing.write_text("OK thala\n" + json.dumps({"claims": [
            claim("new", done), claim("old", shipped), claim("open", None), claim("elsewhere", done, "beta"), claim("unknown", "f" * 40)]}))
        self.assertEqual(self.deliver("--claims", str(listing))[0], 0)
        body = self.state()["prs"][0]["body"]
        self.assertIn("- `new`（issue 29）", body)
        self.assertIn("Closes #5", body)
        for name in ("old", "open", "elsewhere", "unknown"):
            self.assertNotIn(name, body)

    def test_unreadable_claims_do_not_block_delivery(self):
        listing = self.home / "claims"
        for text in ("REFUSED", "OK\n{\"claims\": [1]}"):
            listing.write_text(text)
            self.assertEqual(self.deliver("--claims", str(listing))[0], 0)

    def test_title_and_body_follow_the_command_until_edited_on_github(self):
        self.configure(preflight=[str(self.preflight), "{title}"])
        pull = lambda: self.state()["prs"][0]
        self.assertEqual(self.deliver()[0], 0)
        self.body.write_text("新說明\n")
        self.assertEqual(self.deliver("--title", "fix: y")[0], 0)
        self.assertEqual((pull()["title"], pull()["body"].strip()), ("fix: y", "新說明"))
        prs = self.state()["prs"]
        prs[0].update(title="docs: 手動", body="新說明\n\nCloses #9\n")
        self.state(prs=prs)
        self.body.write_text("再改\n")
        for _ in range(2):
            self.assertEqual(self.deliver("--title", "fix: z")[0], 0)
            self.assertEqual(pull()["title"], "docs: 手動")
            self.assertIn("Closes #9", pull()["body"])
        # preflight 檢查的是實際會合併的標題。
        self.assertEqual((self.home / "preflights").read_text().splitlines(), ["feat: x", "fix: y", "docs: 手動"])

    def test_branch_name_reused_by_others_after_delivery_is_kept(self):
        self.assertIn("已合併", self.deliver("--merge")[1])
        self.git(self.upstream, "branch", "feature/x", "main")
        self.write("b.py", "more\n", "more")
        self.assertIn("不是由這裡建立", self.deliver("--merge")[1])
        self.assertIn("feature/x", self.branches())

    def test_rejected_first_push_does_not_claim_the_branch(self):
        # preflight 期間有人用同一個名稱推了別的內容。
        other = self.git(self.source, "commit-tree", "origin/main^{tree}", "-p", "origin/main", "-m", "someone else")
        self.git(self.source, "push", "-q", "origin", f"{other}:refs/heads/spare")
        original = self.preflight.read_text()
        self.preflight.write_text(f"#!/bin/sh\ngit -C '{self.upstream}' branch feature/x {other}\n")
        self.assertIn("push 被拒絕", self.deliver("--merge")[1])
        self.preflight.write_text(original)
        self.assertIn("不是由這裡建立", self.deliver("--merge")[1])
        self.assertEqual(self.git(self.upstream, "rev-parse", "feature/x"), other)

    def test_branch_created_by_others_is_neither_used_nor_deleted(self):
        self.git(self.upstream, "branch", "feature/x", "main")
        for source in ("managed", "main"):
            code, out = self.deliver("--merge", "--ref", source)
            self.assertEqual(code, 3, out)
            self.assertIn("不是由這裡建立", out)
        self.assertIn("feature/x", self.branches())

    def test_branch_of_an_existing_pull_request_is_kept_after_merge(self):
        self.git(self.source, "push", "-q", "origin", "managed:feature/x")
        self.state(prs=[{"number": 7, "state": "OPEN", "branch": "feature/x", "head": "", "title": "feat: x", "body": "手動開的"}])
        self.assertIn("已合併", self.deliver("--merge")[1])
        self.assertIn("feature/x", self.branches())
        self.assertEqual(self.calls("pr create"), 0)

    def test_squashed_pull_request_is_not_delivered_again(self):
        self.assertEqual(self.deliver()[0], 0)
        head = self.git(self.upstream, "rev-parse", "feature/x")
        squashed = self.git(self.source, "commit-tree", f"{head}^{{tree}}", "-p", "origin/main", "-m", "squash")
        self.git(self.source, "push", "-q", "origin", f"{squashed}:refs/heads/main")
        prs = self.state()["prs"]
        prs[0].update(state="MERGED", head=head)
        self.state(prs=prs)
        code, out = self.deliver("--merge")
        self.assertEqual(code, 3, out)
        self.assertIn("squash", out)
        self.assertEqual(self.calls("pr create"), 1)

    def test_leftovers_from_a_failed_preflight_do_not_block_the_next_run(self):
        original = self.preflight.read_text()
        self.preflight.write_text("#!/bin/sh\necho junk > junk; echo changed > a.py; exit 1\n")
        self.assertIn("preflight 未通過", self.deliver()[1])
        self.preflight.write_text("#!/bin/sh\necho junk > junk\n")
        self.assertIn("有變動", self.deliver()[1])
        self.preflight.write_text(original)
        code, out = self.deliver("--merge")
        self.assertEqual(code, 0, out)
        self.assertEqual(self.git(self.upstream, "show", "main:a.py"), "one")

    def test_stuck_preflight_is_stopped_with_its_children(self):
        self.preflight.write_text(f"#!/bin/sh\n(sleep 2; touch '{self.home}/survived') &\nsleep 60\n")
        code, out = self.deliver("--preflight-timeout", "0.5")
        self.assertEqual(code, 5, out)
        self.assertIn("preflight 逾時", out)
        time.sleep(2.5)
        self.assertFalse((self.home / "survived").exists())

    def test_accepts_relative_source_short_commit_and_rewritten_address(self):
        address = "https://github.com/team/alpha.git"
        with (self.home / "gitconfig").open("a") as config:
            config.write(f'[url "{self.upstream}"]\ninsteadOf = {address}\n')
        self.configure(remote=address)
        short = self.git(self.source, "rev-parse", "--short", "managed")
        for _ in range(2):
            code, out = self.deliver("--source", os.path.relpath(self.source), "--ref", short)
            self.assertEqual(code, 0, out)
        code, out = self.deliver("--ref", "missing")
        self.assertEqual(code, 3, out)

    def test_unexpected_reply_stops_without_merging(self):
        self.state(garbled=True)
        code, out = self.deliver("--merge")
        self.assertEqual(code, 4, out)
        self.assertIn("格式", out)
        self.assertEqual(self.calls("pr merge"), 0)

    def judge(self, *replies, **settings):
        """本機的假判斷服務。replies 依序回覆，最後一個重複使用，收到的內容放在回傳的清單。"""
        received, pending = [], list(replies)

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                received.append((self.headers["Authorization"], json.loads(self.rfile.read(int(self.headers["Content-Length"])))))
                status, scores = pending.pop(0) if len(pending) > 1 else pending[0]
                if status == "hang":
                    time.sleep(scores)
                    return
                if status == "drip":
                    # 一直有資料，但永遠不結束。
                    self.send_response(200)
                    self.end_headers()
                    try:
                        while True:
                            self.wfile.write(b" ")
                            self.wfile.flush()
                            time.sleep(0.1)
                    except OSError:
                        return
                if status == 302:
                    self.send_response(status)
                    self.send_header("Location", scores)
                    self.end_headers()
                    return
                reply = {"model": "jev-1.14.0", "answers": {
                    name: {"noul": value} for name, value in zip(("same_goal", "implemented", "misses_core"), scores)}}
                self.send_response(status)
                self.end_headers()
                self.wfile.write(json.dumps(reply).encode())

            def do_GET(self):
                received.append((self.headers["Authorization"], self.path))
                self.send_error(404)

            def log_message(self, *_):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        (self.home / "key").write_text("JUDGE_KEY=judge-secret\n")
        self.configure(intent={"key_file": str(self.home / "key"), "endpoint": f"http://127.0.0.1:{server.server_port}", **settings},
                       auto_merge=True)
        return received

    GOOD, BAD = (200, (0.95, 0.95, 0.1)), (200, (0.1, 0.1, 0.9))

    def test_matching_intent_allows_automatic_merge(self):
        received = self.judge(self.GOOD)
        code, out = self.deliver()
        self.assertEqual(code, 0, out)
        self.assertIn("已合併", out)
        self.assertIn("issue 5 原意：相符", out)
        sent = json.dumps(received[0][1]["state"], ensure_ascii=False)
        self.assertEqual(received[0][0], "Bearer judge-secret")
        self.assertIn("b.py +1 -0", sent)
        for text in ("#5", "#77", "abcdefghijklmnop"):
            self.assertNotIn(text, sent)
        log = next((self.home / "state").glob("*/intent.jsonl")).read_text()
        self.assertNotIn("judge-secret", log + out)
        self.assertNotIn("要求", log)

    def test_only_a_match_merges_automatically(self):
        border = (200, (0.9, 0.8, 0.1))
        for reply, text in [(self.BAD, "不符"), (border, "不確定"), ((400, ()), "HTTP 400"), ((200, (0.9, 2, 0.1)), "格式"), ((200, (0.9,)), "格式")]:
            with self.subTest(text):
                self.judge(reply)
                code, out = self.deliver()
                self.assertEqual(code, 3, out)
                self.assertIn("未通過 issue 原意核對", out)
                self.assertIn(text, out)
        self.judge(self.GOOD, model="jev-9")
        self.assertIn("門檻只對 jev-9 驗證過", self.deliver()[1])
        self.assertEqual(self.calls("pr merge"), 0)
        # 明確要求時由使用者負責，結果照樣列出。
        self.judge(self.BAD)
        code, out = self.deliver("--merge")
        self.assertEqual(code, 0, out)
        self.assertIn("不符", out)

    def test_unreachable_service_is_unsure_and_never_merges(self):
        for reply, attempts in [((503, (0.95, 0.95, 0.1)), 3), (("hang", 1), 3), (("drip", None), 1)]:
            with self.subTest(reply[0]):
                received = self.judge(reply, timeout=0.5)
                code, out = self.deliver()
                self.assertEqual(code, 3, out)
                self.assertIn("未通過 issue 原意核對", out)
                self.assertRegex(out, "HTTP 503|TimeoutError|逾時")
                self.assertEqual(len(received), attempts)
        # 沒有程式在聽。
        self.judge(self.GOOD)
        settings = json.loads((self.home / "deliver.json").read_text())["repos"]["alpha"]["intent"]
        self.configure(intent={**settings, "endpoint": "http://127.0.0.1:1"}, auto_merge=True)
        code, out = self.deliver()
        self.assertEqual(code, 3, out)
        self.assertIn("不確定", out)
        # 恢復後會重新詢問，不沿用失敗的結果。
        self.judge(self.GOOD)
        self.assertIn("已合併", self.deliver()[1])

    def test_redirect_never_forwards_the_key(self):
        other = self.judge(self.GOOD)
        address = json.loads((self.home / "deliver.json").read_text())["repos"]["alpha"]["intent"]["endpoint"]
        self.judge((302, address))
        self.assertIn("HTTP 302", self.deliver()[1])
        self.assertEqual(other, [])

    def test_sent_content_hides_secrets_and_reports_real_file_names(self):
        received = self.judge(self.GOOD)
        secrets = ["Bearer abcdefgh12345678", "password=hunter2", "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI", "AIza" + "x" * 35, *(home.format("some-one") for home in ("/ho" "me/{}/x", "/Us" "ers/{}/x", "C:\\Us" "ers\\{}\\x", "C:\\\\Us" "ers\\\\{}", "/c/Us" "ers/{}/x"))]
        self.body.write_text("說明\n" + "\n".join(secrets) + "\n\nCloses #5\n" + "\n" * 60000)
        self.git(self.source, "mv", "b.py", "新 檔案.py")
        (self.source / "docs").mkdir()
        for number in range(50):
            (self.source / f"docs/{number:02}.md").write_text("x\n")
        self.write("page.html.rs", "++x\n-y\n", "files")
        self.assertEqual(self.deliver()[0], 0)
        pull = received[0][1]["state"]["pull_request"]
        for secret in ("abcdefgh12345678", "hunter2", "wJalrXUtnFEMI", "AIzax", "some-one"):
            self.assertNotIn(secret, json.dumps(pull, ensure_ascii=False))
        listing = pull["files"].splitlines()
        self.assertEqual(sorted(listing[:2]), ["page.html.rs +2 -0", "新 檔案.py +1 -0"])
        self.assertEqual(listing[-1], "另有 12 個檔案未列出")

    def test_every_closed_issue_must_match(self):
        self.state(closes=[5, 6])
        self.judge(self.GOOD, self.BAD)
        code, out = self.deliver()
        self.assertEqual(code, 3, out)
        self.assertIn("issue 5 原意：相符", out)
        self.assertIn("issue 6 原意：不符", out)

    def test_nothing_is_sent_for_private_repo_or_without_issue(self):
        received = self.judge(self.GOOD)
        for changes, text in [({"visibility": "PRIVATE"}, "不是公開的 repo"), ({"visibility": "PUBLIC", "closes": []}, "沒有要關閉的 issue"),
                              ({"closes": [5, "https://github.com/team/private/issues/3"]}, "其他 repo 的 issue")]:
            self.state(**changes)
            code, out = self.deliver()
            self.assertEqual(code, 3, out)
            self.assertIn(text, out)
        self.assertEqual(received, [])

    def test_same_content_is_judged_once(self):
        received = self.judge(self.BAD)
        for _ in range(3):
            self.assertEqual(self.deliver()[0], 3)
        self.assertEqual(len(received), 1)
        self.write("b.py", "fixed\n", "fix")
        self.assertEqual(self.deliver()[0], 3)
        self.assertEqual(len(received), 2)

    def test_incomplete_settings_are_refused(self):
        for changes, text in [
            ({"preflight": None}, "preflight"), ({"checks": []}, "checks"), ({"github": "alpha"}, "OWNER/REPO"),
            ({"auto_merge": "yes"}, "auto_merge"), ({"chekcs": ["linux"]}, "chekcs"), ({"intent": {"model": "x"}}, "key_file"),
            ({"intent": {"key_file": "x", "timeout": "9"}}, "timeout"),
        ]:
            with self.subTest(text):
                self.configure(**changes)
                code, out = self.deliver("--merge")
                self.assertEqual(code, 3, out)
                self.assertIn(text, out)
        self.assertEqual(self.branches(), ["main"])


if __name__ == "__main__":
    unittest.main()
