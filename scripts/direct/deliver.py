#!/usr/bin/env python3
"""把一條本機分支送進上游：合併上游、preflight、push、PR、等 CI 與審查，最後合併。

進度一律向 git 與 GitHub 查詢，本機只記下通過 preflight 的提交與 PR 內容，所以中斷後直接重跑就會接續。
不 force push，不略過檢查。需要人處理時退出 3，逾時退出 5，其他失敗退出 4。
"""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time

# 加標籤等事件會產生略過的紀錄，不代表重新檢查過。
IGNORED = {"SKIPPED", "NEUTRAL", "STALE"}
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


def run(*argv, cwd=None, check=True, text=None, timeout=None):
    environment = dict(os.environ, GIT_TERMINAL_PROMPT="0", GH_PROMPT_DISABLED="1")
    try:
        done = subprocess.run(
            [str(part) for part in argv], cwd=cwd, env=environment, text=True, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, timeout=timeout, **({"stdin": subprocess.DEVNULL} if text is None else {"input": text}),
        )
    except OSError as error:
        raise Stop(4, f"無法執行 {argv[0]}：{error}") from None
    if check and done.returncode:
        raise Stop(4, f"{argv[0]} {argv[1]} 失敗（退出碼 {done.returncode}）", done.stderr.splitlines()[-5:])
    return done


def write(path, value):
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(value), encoding="utf-8")
    temporary.replace(path)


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
        known = {"github", "remote", "base", "preflight", "checks", "reviewers", "request_review", "labels", "auto_merge", "intent"}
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
        self.intent = entry.get("intent")
        if self.intent is not None and (
            not isinstance(self.intent, dict) or "key_file" not in self.intent
            or set(self.intent) - {"key_file", "endpoint", "model", "timeout"}
            or any(not isinstance(value, str) or not value for name, value in self.intent.items() if name != "timeout")
            or type(self.intent.get("timeout", 30)) not in (int, float) or self.intent.get("timeout", 30) <= 0
        ):
            raise Stop(3, "交付設定的 intent 須有 key_file，另外只接受 endpoint、model 與 timeout（秒）")
        self.__dict__.update(lists)


class Delivery:
    def __init__(self, args, settings):
        self.args, self.set = args, settings
        # 加上雜湊，a/b 與 a-b 才不會共用目錄。
        digest = hashlib.sha256(args.repo.encode()).hexdigest()[:8]
        self.root = Path(args.state) / f"{re.sub(r'[^\w.-]+', '-', args.repo)}-{digest}"
        self.tree, self.branch = self.root / "checkout", args.branch
        self.record, self.body = self.root / "preflight.json", self.root / "body.md"
        # 由這裡建立的上游分支與最後寫入的 PR 內文。只有這些可以刪除或覆寫。
        self.owned, self.edited, self.notes = self.root / "owned.json", set(), []

    def git(self, *argv, check=True):
        return run("git", *argv, cwd=self.tree, check=check)

    def commit(self, name):
        found = self.git("rev-parse", "--verify", "-q", f"{name}^{{commit}}", check=False)
        return found.stdout.strip() if found.returncode == 0 else None

    def mine(self):
        try:
            return json.loads(self.owned.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}

    def remember(self, **changes):
        entries = self.mine()
        entries[self.branch] = {**entries.get(self.branch, {}), **changes}
        write(self.owned, entries)

    def forget(self):
        entries = self.mine()
        if entries.pop(self.branch, None) is not None:
            write(self.owned, entries)

    def owns(self, pushed):
        """上游分支含有上次由這裡 push 的提交，才是同一條交付分支。"""
        head = self.mine().get(self.branch, {}).get("head")
        return bool(head and self.commit(head) and self.contains(head, pushed))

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
        # 讀原始設定值，get-url 會套用使用者的 insteadOf 改寫。
        if self.git("config", "--get", "remote.origin.url").stdout.strip() != self.set.remote:
            raise Stop(3, f"{self.tree} 的上游與交付設定不同，確認後刪除該目錄再重跑")
        # 這份 checkout 只供交付使用。清掉中斷的合併與 preflight 留下的檔案，保留被忽略的建置結果。
        self.git("reset", "-q", "--hard")
        self.git("clean", "-fdq")
        self.git("fetch", "-q", "--prune", "--tags", "origin")
        source = run("git", "rev-parse", "--verify", "-q", f"{self.args.ref}^{{commit}}", cwd=self.args.source, check=False).stdout.strip()
        if not source:
            raise Stop(3, f"來源 {self.args.source} 沒有 {self.args.ref}")
        self.git("fetch", "-q", "--no-tags", self.args.source, source)
        base = self.commit(f"origin/{self.set.base}")
        if not base:
            raise Stop(3, f"上游沒有分支 {self.set.base}")
        pushed, local = self.commit(f"origin/{self.branch}"), self.commit(f"refs/heads/{self.branch}")
        # 沿用上次併好的提交，preflight 的結果才能繼續使用。
        start = local if local and self.contains(source, local) else source
        if pushed:
            if not self.owns(pushed) and not self.pulls("open"):
                raise Stop(3, f"上游已有 {self.branch}，不是由這裡建立，請改用其他名稱")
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
        for row in self.pulls("merged"):
            if row["headRefOid"] == start:
                raise Stop(3, f"PR {row['number']} 已用 squash 或 rebase 合併，{self.set.base} 沒有原本的提交。請先同步來源分支，再用新的分支名稱交付")
        if not self.contains(base, "HEAD"):
            self.merge(self.set.base, base)
        return self.commit("HEAD")

    def merge(self, name, tip):
        say(f"併入 {name}")
        done = self.git("merge", "-q", "--no-ff", "-m", f"chore: 併入 {name}", tip, check=False)
        if done.returncode:
            conflicts = self.git("diff", "--name-only", "--diff-filter=U").stdout.splitlines()
            self.git("merge", "--abort", check=False)
            if not conflicts:
                raise Stop(4, f"無法併入 {name}", done.stderr.splitlines()[-5:])
            raise Stop(3, f"併入 {name} 時衝突，請在來源分支解決後重跑", conflicts)

    def compose(self, head):
        """在 PR 內文列出這次收錄的 claim。issue 只寫編號，要關閉的由使用者在內文寫 Closes。"""
        rows = []
        if self.args.claims:
            try:
                text = self.args.claims.read_text(encoding="utf-8")
                for claim in json.loads(text[text.index("{"):])["claims"]:
                    done = ((claim.get("closure") or {}).get("done") or {}).get("merge_commit")
                    if claim.get("repo") == self.args.repo and done and self.commit(done) \
                            and self.contains(done, head) and not self.contains(done, f"origin/{self.set.base}"):
                        issue = f"（issue {claim['issue']}）" if claim.get("issue") else ""
                        rows.append(f"- `{claim['claim']}`{issue}")
            except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
                say(f"無法讀取 claim 清單，PR 內文不列出：{error}")
                rows = []
        body = self.args.body.read_text(encoding="utf-8").rstrip()
        if rows:
            body += "\n\n## 收錄的 claim\n\n" + "\n".join(sorted(rows))
        self.body.write_text(body + "\n", encoding="utf-8")

    def adopt(self, found):
        """GitHub 上手動改過的標題與內文以 GitHub 為準，讓 preflight 檢查的就是會合併的內容。"""
        posted = self.mine().get(self.branch, {})
        if found["title"] not in (self.args.title, posted.get("title")):
            say("PR 標題在 GitHub 上改過，沿用該標題")
            self.args.title = found["title"]
            self.edited.add("title")
        if found["body"].split() not in (self.body.read_text(encoding="utf-8").split(), posted.get("body", "").split()):
            say("PR 內文在 GitHub 上改過，沿用該內文")
            self.body.write_text(found["body"], encoding="utf-8")
            self.edited.add("body")

    def preflight(self, head):
        fields = {
            "title": self.args.title, "body": str(self.body.resolve()), "branch": self.branch,
            "base": self.set.base, "labels": ",".join(self.set.labels),
        }
        argv = [re.sub(r"\{(\w+)\}", lambda m: fields.get(m[1], m[0]), part) for part in self.set.preflight]
        # 標題、內文與標籤也會影響檢查，改了就要重跑。
        passed = {"head": head, "argv": argv, "body": self.body.read_text(encoding="utf-8")}
        try:
            if json.loads(self.record.read_text(encoding="utf-8")) == passed:
                return
        except (OSError, ValueError):
            pass
        log = self.root / "preflight.log"
        say(f"preflight，紀錄 {log}")
        with log.open("wb") as output:
            try:
                process = subprocess.Popen(argv, cwd=self.tree, stdin=subprocess.DEVNULL, stdout=output,
                                           stderr=output, start_new_session=True)
            except OSError as error:
                raise Stop(3, f"無法執行 preflight：{error}") from None
            try:
                code = process.wait(self.args.preflight_timeout)
            except BaseException as error:
                # 逾時或中斷時連同子程序一起結束，不留下背景工作。
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
                if isinstance(error, subprocess.TimeoutExpired):
                    raise Stop(5, f"preflight 逾時，紀錄 {log}") from None
                raise
        if code:
            tail = log.read_text(encoding="utf-8", errors="replace").splitlines()[-5:]
            raise Stop(3, f"preflight 未通過（退出碼 {code}），紀錄 {log}", tail)
        if self.commit("HEAD") != head or self.git("status", "--porcelain").stdout.strip():
            raise Stop(3, "preflight 期間工作目錄有變動，結果不採用")
        write(self.record, passed)

    def gh(self, *argv, check=True):
        return run("gh", *argv, check=check)

    def pulls(self, state):
        return json.loads(self.gh(
            "pr", "list", "-R", self.set.github, "--head", self.branch, "--base", self.set.base,
            "--state", state, "--limit", "50", "--json", "number,state,headRefOid,title,body",
        ).stdout)

    def find(self, head):
        """這條分支開啟中的 PR，或已用目前提交合併的 PR。"""
        rows = self.pulls("all")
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
            pushed = self.commit(f"origin/{self.branch}")
            mine = not pushed or self.owns(pushed)
            if not pushed:
                # 先記下，push 後立刻中斷時才認得。被拒絕時別人的分支不含這個提交，不會誤認。
                self.remember(head=head)
            done = self.git("push", "-q", "origin", f"{head}:refs/heads/{self.branch}", check=False)
            if done.returncode:
                raise Stop(3, "push 被拒絕，不會強制覆寫", done.stderr.splitlines()[-5:])
            if mine:
                self.remember(head=head)
        found, body = self.find(head), self.body.read_text(encoding="utf-8")
        if found and (found["title"] != self.args.title or found["body"].split() != body.split()):
            self.gh("pr", "edit", found["number"], "-R", self.set.github, "--title", self.args.title, "--body-file", self.body)
        if not found:
            say("開 PR")
            labels = [part for label in self.set.labels for part in ("--label", label)]
            self.gh("pr", "create", "-R", self.set.github, "--base", self.set.base, "--head", self.branch,
                    "--title", self.args.title, "--body-file", self.body, *labels)
            found = self.find(head)
            if not found:
                raise Stop(4, "已送出開 PR 的要求，但查不到 PR，請稍後重跑")
        # 只記由這裡寫入的內容，手動改過的下次才認得出來。
        written = {"title": self.args.title, "body": body}
        self.remember(**{name: value for name, value in written.items() if name not in self.edited})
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
            # 不同 workflow 可以有同名的工作，要分開看。
            name = (check.get("workflowName") or "", check.get("name") or check.get("context"))
            result = (check.get("conclusion") or check.get("state") or "").upper()
            url = check.get("detailsUrl") or check.get("targetUrl") or ""
            # 排隊會讓較舊的執行較晚開始，先後以網址中的執行與工作編號為準。還沒完成的一律優先。
            order = (result in RUNNING, [int(part) for part in re.findall(r"/(?:runs|job)/(\d+)", url)],
                     check.get("startedAt") or check.get("createdAt") or "")
            if result not in IGNORED and (name not in latest or order >= latest[name][0]):
                latest[name] = (order, result, url)
        failed = [f"{name[1]} {result} {url}" for name, (_, result, url) in latest.items()
                  if result not in RUNNING | {"SUCCESS", "CANCELLED"}]
        if failed:
            raise Stop(3, "CI 未通過", failed)
        passed = {name[1] for name, row in latest.items() if row[1] == "SUCCESS"}
        unfinished = {name[1] for name, row in latest.items() if row[1] != "SUCCESS"}
        waiting = [f"CI {name}" for name in dict.fromkeys([*self.set.checks, *sorted(unfinished)])
                   if name in unfinished or name not in passed]
        reviews = {}
        for review in pr["reviews"] or []:
            if review["state"] in ("APPROVED", "CHANGES_REQUESTED", "DISMISSED"):
                reviews[review["author"]["login"]] = review["state"]
        rejected = [login for login, state in reviews.items() if state == "CHANGES_REQUESTED"]
        if rejected:
            raise Stop(3, f"審查者要求修改：{', '.join(rejected)}")
        seen = {review["author"]["login"] for review in pr["reviews"] or []
                if (review.get("commit") or {}).get("oid") == head and review["state"] not in ("DISMISSED", "PENDING")}
        waiting += [f"{login} 審查" for login in self.set.reviewers if login not in seen]
        if not waiting and pr["mergeStateStatus"] not in ("CLEAN", "HAS_HOOKS"):
            waiting.append(f"GitHub 允許合併（{pr['mergeStateStatus']}）")
        return waiting

    def wait(self, number, head):
        requested, shown, stale = False, None, 0
        deadline = time.monotonic() + self.args.timeout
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
            if time.monotonic() >= deadline:
                raise Stop(5, f"PR {number} 等待逾時，重跑會接續", waiting)
            time.sleep(self.args.poll)

    def intent(self, number, head):
        """核對 PR 是否做到 issue 原本的要求。沒有設定時回 None，無法判斷時回 unsure。"""
        if not self.set.intent:
            return None
        # 內容會送到外部服務，只限公開的 repo。
        if json.loads(self.gh("repo", "view", self.set.github, "--json", "visibility").stdout)["visibility"] != "PUBLIC":
            self.notes.append("issue 原意：不是公開的 repo，沒有送出核對")
            return "unsure"
        pr = json.loads(self.gh("pr", "view", number, "-R", self.set.github, "--json", "title,body,closingIssuesReferences").stdout)
        # 其他 repo 的 issue 可能不公開，不讀取也不送出。
        here = f"https://github.com/{self.set.github}/issues/".lower()
        addresses = [row["url"] for row in pr["closingIssuesReferences"]]
        if any(not address.lower().startswith(here) for address in addresses):
            self.notes.append("issue 原意：PR 會關閉其他 repo 的 issue，沒有送出核對")
            return "unsure"
        issues = [json.loads(self.gh("issue", "view", address, "--json", "number,title,body").stdout) for address in addresses]
        if not issues:
            self.notes.append("issue 原意：PR 沒有要關閉的 issue，無法核對")
            return "unsure"
        diff = self.git("-c", "core.quotepath=false", "-c", "diff.noprefix=false", "-c", "diff.mnemonicPrefix=false",
                        "diff", "--no-ext-diff", "--no-color", f"origin/{self.set.base}...{head}").stdout
        value = json.dumps({"issues": issues, "title": pr["title"], "body": pr["body"], "diff": diff})
        # 題目或門檻改變時，以前的結果不能沿用。
        program, cache = Path(__file__).with_name("intent.py"), self.root / "intent.json"
        key = hashlib.sha256((value + json.dumps(self.set.intent)).encode() + program.read_bytes()).hexdigest()
        try:
            report = json.loads(cache.read_text(encoding="utf-8"))[key]
        except (OSError, ValueError, KeyError, TypeError):
            say("核對 issue 原意")
            options = [part for name, item in self.set.intent.items() for part in (f"--{name.replace('_', '-')}", item)]
            try:
                done = run(sys.executable, "-I", program, *options, check=False, text=value,
                           timeout=len(issues) * (3 * self.set.intent.get("timeout", 30) + 10))
            except subprocess.TimeoutExpired:
                self.notes.append("issue 原意：無法核對（逾時）")
                return "unsure"
            if done.returncode:
                self.notes.append(f"issue 原意：無法核對（{(done.stderr.splitlines() or ['沒有訊息'])[-1]}）")
                return "unsure"
            report = json.loads(done.stdout)
            # 只記摘要與結果，不記送出的內容。
            with (self.root / "intent.jsonl").open("a", encoding="utf-8") as log:
                log.write(json.dumps({"unix": int(time.time()), "pr": number, "head": head, **report}) + "\n")
            if not any("error" in row for row in report["issues"]):
                write(cache, {key: report})
        names = {"match": "相符", "mismatch": "不符", "unsure": "不確定"}
        for row in report["issues"]:
            detail = row.get("error") or "目標相同 {same_goal:.2f}、有實作 {implemented:.2f}、核心缺漏 {misses_core:.2f}".format(**row["scores"])
            self.notes.append(f"issue {row['issue']} 原意：{names[row['verdict']]}（{detail}）")
        return report["verdict"]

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
        """刪除由這裡建立、內容已在上游的交付分支。"""
        base, pushed = f"origin/{self.set.base}", self.commit(f"origin/{self.branch}")
        self.git("switch", "-q", "--detach", base)
        local = self.commit(f"refs/heads/{self.branch}")
        if local and self.contains(local, base):
            self.git("branch", "-q", "-D", self.branch, check=False)
        if pushed and self.owns(pushed) and self.contains(pushed, base):
            # 只在上游仍是剛才確認過的提交時刪除，期間有人推送就保留。
            self.git("push", "-q", f"--force-with-lease=refs/heads/{self.branch}:{pushed}", "origin",
                     f":refs/heads/{self.branch}", check=False)
        # 之後有人重用同一個名稱時，不能沿用這次的紀錄。
        self.forget()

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
        if found:
            self.adopt(found)
        self.preflight(head)
        number = self.publish(head)
        self.wait(number, head)
        verdict = self.intent(number, head)
        # 明確要求合併時由使用者負責，核對結果只供參考。
        if not self.args.merge and self.set.auto_merge and verdict not in (None, "match"):
            raise Stop(3, f"PR {number} 未通過 issue 原意核對，不自動合併。確認後加上 --merge 重跑")
        if not (self.args.merge or self.set.auto_merge):
            return f"PR {number} 可以合併（{head[:12]}）。加上 --merge 重跑即合併"
        say(f"合併 PR {number}")
        self.gh("pr", "merge", number, "-R", self.set.github, "--merge", "--match-head-commit", head)
        return self.finish(number, head)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("config", "state", "repo", "ref", "branch", "title"):
        parser.add_argument(f"--{name}", required=True)
    parser.add_argument("--source", required=True, type=Path)
    parser.add_argument("--body", required=True, type=Path)
    parser.add_argument("--claims", type=Path, help="thala status --json 的輸出")
    parser.add_argument("--merge", action="store_true")
    parser.add_argument("--timeout", type=float, default=7200, help="等待 CI 與審查的秒數")
    parser.add_argument("--preflight-timeout", type=float, default=14400)
    parser.add_argument("--poll", type=float, default=30)
    args, notes = parser.parse_args(), []
    try:
        if run("git", "check-ref-format", "--branch", args.branch, check=False).returncode:
            raise Stop(2, "分支名稱無效")
        if not args.body.is_file():
            raise Stop(2, f"找不到 PR 內文 {args.body}")
        args.source = args.source.resolve()
        if not args.source.is_dir():
            raise Stop(2, f"找不到來源 {args.source}")
        settings = Settings(args.config, args.repo)
        if args.branch == settings.base:
            raise Stop(2, f"交付分支不可與 {settings.base} 相同")
        delivery = Delivery(args, settings)
        notes = delivery.notes
        delivery.root.mkdir(mode=0o700, parents=True, exist_ok=True)
        with (delivery.root / "lock").open("w") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise Stop(3, f"{args.repo} 已有另一個交付在執行") from None
            try:
                message = delivery.run()
            except (KeyError, TypeError, ValueError, AttributeError, IndexError) as error:
                raise Stop(4, f"GitHub 的回覆格式不符預期：{error!r}") from None
    except Stop as stop:
        print(f"{'REFUSED' if stop.code == 3 else 'FAILED'} {stop}")
        for line in [*stop.details, *notes]:
            print(f"  {line}")
        return stop.code
    print(f"OK {message}")
    for line in notes:
        print(f"  {line}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
