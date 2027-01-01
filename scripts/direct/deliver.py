#!/usr/bin/env python3
"""把一條本機分支送進上游：合併上游、preflight、push、PR、等 CI 與審查，最後合併。

進度一律向 git 與 GitHub 查詢，本機只記下通過 preflight 的提交，所以中斷後直接重跑就會接續。
不 force push，不略過檢查。需要人處理時退出 3，逾時退出 5，其他失敗退出 4。
"""
import argparse
import fcntl
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

# 同名檢查重跑時只看最新一筆。略過與取消的是被新事件取代的舊紀錄。
IGNORED = {"SKIPPED", "CANCELLED", "NEUTRAL", "STALE"}
RUNNING = {"", "PENDING", "EXPECTED", "IN_PROGRESS", "QUEUED"}
THREADS = (
    "query($owner:String!,$name:String!,$number:Int!,$after:String){repository(owner:$owner,name:$name)"
    "{pullRequest(number:$number){reviewThreads(first:100,after:$after){pageInfo{hasNextPage endCursor}"
    "nodes{isResolved path line comments(first:1){nodes{author{login} body}}}}}}}"
)


class Stop(Exception):
    def __init__(self, code, message, details=()):
        super().__init__(message)
        self.code, self.details = code, list(details)


def say(text):
    print(f"{time.strftime('%H:%M:%S')} {text}", file=sys.stderr, flush=True)


def run(*argv, cwd=None, check=True):
    environment = dict(os.environ, GIT_TERMINAL_PROMPT="0", GH_PROMPT_DISABLED="1")
    done = subprocess.run(
        [str(part) for part in argv], cwd=cwd, env=environment, text=True,
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    if check and done.returncode:
        raise Stop(4, f"{argv[0]} {argv[1]} 失敗（退出碼 {done.returncode}）", done.stderr.splitlines()[-5:])
    return done


class Settings:
    def __init__(self, path, repo):
        try:
            entry = json.loads(Path(path).read_text(encoding="utf-8"))["repos"][repo]
        except FileNotFoundError:
            raise Stop(3, f"缺少交付設定 {path}") from None
        except KeyError:
            raise Stop(3, f"交付設定沒有 repo {repo}") from None
        except (OSError, ValueError, TypeError) as error:
            raise Stop(3, f"無法讀取交付設定：{error}") from None
        known = {"github", "remote", "base", "preflight", "checks", "reviewers", "request_review", "labels", "auto_merge"}
        if not isinstance(entry, dict) or set(entry) - known:
            raise Stop(3, f"交付設定有不認得的欄位：{sorted(set(entry) - known) if isinstance(entry, dict) else repo}")
        self.github = entry.get("github", "")
        if not re.fullmatch(r"[\w.-]+/[\w.-]+", self.github):
            raise Stop(3, "交付設定的 github 須為 OWNER/REPO")
        self.remote = entry.get("remote", f"https://github.com/{self.github}.git")
        self.base = entry.get("base", "main")
        self.auto_merge = entry.get("auto_merge", False)
        lists = {name: entry.get(name, []) for name in ("preflight", "checks", "reviewers", "request_review", "labels")}
        if any(not isinstance(v, list) or any(not isinstance(x, str) or not x for x in v) for v in lists.values()):
            raise Stop(3, "交付設定的清單欄位只能放非空字串")
        # 缺少任何一項都等於略過檢查，必須明確寫出來。
        if not lists["preflight"] or not lists["checks"]:
            raise Stop(3, "交付設定須列出 preflight 命令與必須通過的 checks")
        if not isinstance(self.auto_merge, bool):
            raise Stop(3, "交付設定的 auto_merge 須為 true 或 false")
        self.__dict__.update(lists)


class Delivery:
    def __init__(self, args, settings):
        self.args, self.set = args, settings
        self.root = Path(args.state) / re.sub(r"[^\w.-]+", "-", args.repo)
        self.tree, self.branch = self.root / "checkout", args.branch
        self.record, self.body = self.root / "preflight.json", self.root / "body.md"
        self.deadline = time.monotonic() + args.timeout

    def git(self, *argv, check=True):
        return run("git", *argv, cwd=self.tree, check=check)

    def commit(self, name):
        found = self.git("rev-parse", "--verify", "-q", f"{name}^{{commit}}", check=False)
        return found.stdout.strip() if found.returncode == 0 else None

    def contains(self, ancestor, descendant):
        return self.git("merge-base", "--is-ancestor", ancestor, descendant, check=False).returncode == 0

    def prepare(self):
        """準備要交付的提交：接續已推送的分支，併入來源與最新上游。沒有可交付的內容時回 None。"""
        if not (self.tree / ".git").is_dir():
            say("取得上游")
            self.root.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(dir=self.root) as scratch:
                fresh = Path(scratch) / "checkout"
                run("git", "clone", "-q", self.set.remote, fresh)
                fresh.rename(self.tree)
        if self.git("remote", "get-url", "origin").stdout.strip() != self.set.remote:
            raise Stop(3, f"{self.tree} 的上游與交付設定不同")
        if self.git("status", "--porcelain").stdout.strip():
            raise Stop(3, f"{self.tree} 有未提交的修改，請先處理")
        self.git("fetch", "-q", "--prune", "--tags", "origin")
        self.git("fetch", "-q", "--no-tags", self.args.source, f"+{self.args.ref}:refs/deliver/source")
        base, source = self.commit(f"origin/{self.set.base}"), self.commit("refs/deliver/source")
        if not base:
            raise Stop(3, f"上游沒有分支 {self.set.base}")
        pushed, local = self.commit(f"origin/{self.branch}"), self.commit(f"refs/heads/{self.branch}")
        # 沿用上次併好的提交，preflight 的結果才能繼續使用。
        start = local if local and self.contains(source, local) else source
        if pushed:
            start = pushed
            if local and not self.contains(local, pushed):
                if not self.contains(pushed, local):
                    raise Stop(3, f"{self.branch} 在本機與上游分岔，請先處理")
                start = local
        self.git("switch", "-q", "-C", self.branch, start)
        if not self.contains(source, "HEAD"):
            self.merge(self.args.ref, source)
        # 先判斷是否已在上游，否則併入上游會產生沒有內容的新提交。
        if self.contains("HEAD", base):
            return None
        if not self.contains(base, "HEAD"):
            self.merge(self.set.base, base)
        return self.commit("HEAD")

    def merge(self, name, tip):
        say(f"併入 {name}")
        done = self.git("merge", "-q", "--no-ff", "-m", f"chore: 併入 {name}", tip, check=False)
        if done.returncode:
            conflicts = self.git("diff", "--name-only", "--diff-filter=U").stdout.split("\n")
            self.git("merge", "--abort", check=False)
            raise Stop(3, f"併入 {name} 時衝突，請在來源分支解決後重跑", filter(None, conflicts))

    def compose(self, head):
        """在 PR 內文列出這次收錄的 claim。issue 只寫編號，要關閉的由使用者在內文寫 Closes。"""
        rows = []
        if self.args.claims:
            text = self.args.claims.read_text(encoding="utf-8")
            for claim in json.loads(text[text.index("{"):])["claims"]:
                done = ((claim.get("closure") or {}).get("done") or {}).get("merge_commit")
                if claim.get("repo") == self.args.repo and done and self.commit(done) \
                        and self.contains(done, head) and not self.contains(done, f"origin/{self.set.base}"):
                    issue = f"（issue {claim['issue']}）" if claim.get("issue") else ""
                    rows.append(f"- `{claim['claim']}`{issue}")
        body = self.args.body.read_text(encoding="utf-8").rstrip()
        if rows:
            body += "\n\n## 收錄的 claim\n\n" + "\n".join(sorted(rows))
        self.body.write_text(body + "\n", encoding="utf-8")

    def preflight(self, head):
        try:
            if json.loads(self.record.read_text(encoding="utf-8")) == {"head": head, "argv": self.set.preflight}:
                return
        except (OSError, ValueError):
            pass
        fields = {
            "title": self.args.title, "body": str(self.body.resolve()), "branch": self.branch,
            "base": self.set.base, "labels": ",".join(self.set.labels),
        }
        argv = [re.sub(r"\{(\w+)\}", lambda m: fields.get(m[1], m[0]), part) for part in self.set.preflight]
        log = self.root / "preflight.log"
        say(f"preflight，紀錄 {log}")
        with log.open("wb") as output:
            try:
                code = subprocess.run(argv, cwd=self.tree, stdin=subprocess.DEVNULL, stdout=output, stderr=output).returncode
            except OSError as error:
                raise Stop(3, f"無法執行 preflight：{error}") from None
        if code:
            tail = log.read_text(encoding="utf-8", errors="replace").splitlines()[-5:]
            raise Stop(3, f"preflight 未通過（退出碼 {code}），紀錄 {log}", tail)
        if self.commit("HEAD") != head or self.git("status", "--porcelain").stdout.strip():
            raise Stop(3, "preflight 期間工作目錄有變動，結果不採用")
        temporary = self.record.with_suffix(".tmp")
        temporary.write_text(json.dumps({"head": head, "argv": self.set.preflight}), encoding="utf-8")
        temporary.replace(self.record)

    def gh(self, *argv, check=True):
        return run("gh", *argv, check=check)

    def find(self, head):
        """這條分支開啟中的 PR，或已用目前提交合併的 PR。"""
        rows = json.loads(self.gh(
            "pr", "list", "-R", self.set.github, "--head", self.branch, "--base", self.set.base,
            "--state", "all", "--limit", "20", "--json", "number,state,headRefOid,body",
        ).stdout)
        opened = [row for row in rows if row["state"] == "OPEN"]
        if len(opened) > 1:
            raise Stop(3, f"{self.branch} 有多個開啟中的 PR：{[row['number'] for row in opened]}")
        for row in opened or [row for row in rows if row["headRefOid"] == head]:
            if row["state"] == "CLOSED":
                raise Stop(3, f"PR {row['number']} 已關閉而沒有合併，請先確認原因")
            return row
        return None

    def publish(self, head):
        if self.commit(f"origin/{self.branch}") != head:
            say("push")
            done = self.git("push", "-q", "origin", f"{head}:refs/heads/{self.branch}", check=False)
            if done.returncode:
                raise Stop(3, "push 被拒絕，不會強制覆寫", done.stderr.splitlines()[-5:])
        found = self.find(head)
        if found and found["body"].split() != self.body.read_text(encoding="utf-8").split():
            self.gh("pr", "edit", found["number"], "-R", self.set.github, "--body-file", self.body)
        if not found:
            say("開 PR")
            labels = [part for label in self.set.labels for part in ("--label", label)]
            self.gh("pr", "create", "-R", self.set.github, "--base", self.set.base, "--head", self.branch,
                    "--title", self.args.title, "--body-file", self.body, *labels)
            found = self.find(head)
            if not found:
                raise Stop(4, "已送出開 PR 的要求，但查不到 PR，請稍後重跑")
        return found["number"]

    def view(self, number):
        pr = json.loads(self.gh(
            "pr", "view", number, "-R", self.set.github, "--json",
            "state,headRefOid,mergeable,mergeStateStatus,statusCheckRollup,reviews,mergeCommit",
        ).stdout)
        owner, name = self.set.github.split("/")
        threads, after = [], []
        while True:
            page = json.loads(self.gh(
                "api", "graphql", "-f", f"query={THREADS}", "-f", f"owner={owner}", "-f", f"name={name}",
                "-F", f"number={number}", *after,
            ).stdout)["data"]["repository"]["pullRequest"]["reviewThreads"]
            threads += [node for node in page["nodes"] if not node["isResolved"]]
            if not page["pageInfo"]["hasNextPage"]:
                return pr, threads
            after = ["-f", f"after={page['pageInfo']['endCursor']}"]

    def blockers(self, pr, threads, head):
        """回傳還在等的事項。需要人處理時直接停止。"""
        if pr["state"] != "OPEN":
            raise Stop(3, f"PR 狀態已變為 {pr['state']}")
        if pr["mergeable"] == "CONFLICTING" or pr["mergeStateStatus"] == "BEHIND":
            raise Stop(3, f"{self.set.base} 已有新的提交，重跑會併入並重新檢查")
        if threads:
            raise Stop(3, f"有 {len(threads)} 個未解決的審查意見", [
                f"{node['path']}:{node['line']} {node['comments']['nodes'][0]['body'].splitlines()[0][:160]}"
                for node in threads if node["comments"]["nodes"]
            ])
        latest = {}
        for check in pr["statusCheckRollup"] or []:
            name = check.get("name") or check.get("context")
            result = (check.get("conclusion") or check.get("state") or "").upper()
            when = check.get("startedAt") or check.get("createdAt") or ""
            # 重跑中的一筆優先於舊結果，還沒開始時沒有可比較的時間。
            row = (result in RUNNING, when, result, check.get("detailsUrl") or check.get("targetUrl") or "")
            if result not in IGNORED and row >= latest.get(name, (False, "", "", "")):
                latest[name] = row
        failed = [f"{name} {row[2]} {row[3]}" for name, row in latest.items() if row[2] not in RUNNING | {"SUCCESS"}]
        if failed:
            raise Stop(3, "CI 未通過", failed)
        waiting = [f"CI {name}" for name in dict.fromkeys([*self.set.checks, *latest])
                   if name not in latest or latest[name][2] != "SUCCESS"]
        reviews = {}
        for review in pr["reviews"] or []:
            if review["state"] in ("APPROVED", "CHANGES_REQUESTED", "DISMISSED"):
                reviews[review["author"]["login"]] = review["state"]
        rejected = [login for login, state in reviews.items() if state == "CHANGES_REQUESTED"]
        if rejected:
            raise Stop(3, f"審查者要求修改：{', '.join(rejected)}")
        seen = {review["author"]["login"] for review in pr["reviews"] or []
                if (review.get("commit") or {}).get("oid") == head}
        waiting += [f"{login} 審查" for login in self.set.reviewers if login not in seen]
        if not waiting and pr["mergeStateStatus"] != "CLEAN":
            waiting.append(f"GitHub 允許合併（{pr['mergeStateStatus']}）")
        return waiting

    def wait(self, number, head):
        requested, shown, stale = False, None, 0
        while True:
            pr, threads = self.view(number)
            if pr["headRefOid"] != head:
                # push 之後 GitHub 可能晚幾秒才更新。
                stale += 1
                if stale > 5:
                    raise Stop(3, f"PR 的 HEAD 已變為 {pr['headRefOid'][:12]}，請重跑")
                waiting = ["GitHub 更新 HEAD"]
            else:
                waiting = self.blockers(pr, threads, head)
                if not requested and any(item.endswith(" 審查") for item in waiting):
                    for reviewer in self.set.request_review:
                        self.gh("pr", "edit", number, "-R", self.set.github, "--add-reviewer", reviewer)
                    requested = True
            if not waiting:
                return
            if waiting != shown:
                say(f"PR {number} 等待：{'、'.join(waiting)}")
                shown = waiting
            if time.monotonic() >= self.deadline:
                raise Stop(5, f"PR {number} 等待逾時，重跑會接續", waiting)
            time.sleep(self.args.poll)

    def finish(self, number, head):
        for _ in range(30):
            pr, _ = self.view(number)
            if pr["state"] == "MERGED":
                break
            time.sleep(self.args.poll)
        else:
            raise Stop(4, f"PR {number} 已要求合併，但狀態尚未更新，請稍後重跑確認")
        self.git("fetch", "-q", "--prune", "origin")
        if not self.contains(head, f"origin/{self.set.base}"):
            raise Stop(4, f"PR {number} 顯示已合併，但 {self.set.base} 不含 {head[:12]}")
        self.clean()
        return f"PR {number} 已合併，{self.set.base}={self.commit(f'origin/{self.set.base}')}"

    def clean(self):
        """刪除內容已在上游的交付分支。"""
        base = f"origin/{self.set.base}"
        self.git("switch", "-q", "--detach", base)
        for name in (f"refs/heads/{self.branch}", f"origin/{self.branch}"):
            if self.commit(name) and not self.contains(name, base):
                return
        self.git("branch", "-q", "-D", self.branch, check=False)
        if self.commit(f"origin/{self.branch}"):
            self.git("push", "-q", "origin", "--delete", self.branch, check=False)

    def run(self):
        head = self.prepare()
        if head is None:
            self.clean()
            return f"{self.set.base} 已包含 {self.args.ref}，沒有要交付的提交"
        say(f"交付 {self.branch} {head[:12]}")
        self.compose(head)
        found = self.find(head)
        if found and found["state"] == "MERGED":
            return self.finish(found["number"], head)
        self.preflight(head)
        number = self.publish(head)
        self.wait(number, head)
        if not (self.args.merge or self.set.auto_merge):
            return f"PR {number} 可以合併（{head[:12]}）。加上 --merge 重跑即合併"
        say(f"合併 PR {number}")
        self.gh("pr", "merge", number, "-R", self.set.github, "--merge", "--match-head-commit", head)
        return self.finish(number, head)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("config", "state", "repo", "source", "ref", "branch", "title"):
        parser.add_argument(f"--{name}", required=True)
    parser.add_argument("--body", required=True, type=Path)
    parser.add_argument("--claims", type=Path, help="thala status --json 的輸出")
    parser.add_argument("--merge", action="store_true")
    parser.add_argument("--timeout", type=float, default=7200)
    parser.add_argument("--poll", type=float, default=30)
    args = parser.parse_args()
    try:
        if run("git", "check-ref-format", "--branch", args.branch, check=False).returncode:
            raise Stop(2, "分支名稱無效")
        if not args.body.is_file():
            raise Stop(2, f"找不到 PR 內文 {args.body}")
        settings = Settings(args.config, args.repo)
        if args.branch == settings.base:
            raise Stop(2, f"交付分支不可與 {settings.base} 相同")
        delivery = Delivery(args, settings)
        delivery.root.mkdir(mode=0o700, parents=True, exist_ok=True)
        with (delivery.root / "lock").open("w") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise Stop(3, f"{args.repo} 已有另一個交付在執行") from None
            message = delivery.run()
    except Stop as stop:
        print(f"{'REFUSED' if stop.code == 3 else 'FAILED'} {stop}")
        for line in stop.details:
            print(f"  {line}")
        return stop.code
    print(f"OK {message}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
