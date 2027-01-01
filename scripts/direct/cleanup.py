#!/usr/bin/env python3
"""清理升級後不再需要的版本：匯出的執行檔目錄與對應的映像。預設只列出，加上 --apply 才刪除。

只處理這個部署自己匯出過的版本。現役、退回目標、比現役晚匯出與使用中的一律保留。
呼叫端須持有升級鎖，期間不會有升級或退回。
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import time

NAME = re.compile(r"img-[0-9a-f]{16}")
DELETING = ".deleting-"


class Stop(Exception):
    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


def docker(*argv, timeout=60):
    try:
        done = subprocess.run(["docker", *argv], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=timeout)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise OSError(f"無法執行 docker：{type(error).__name__}") from None
    if done.returncode:
        raise OSError((done.stderr.splitlines() or ["docker 失敗"])[-1])
    return done.stdout


def real_directory(path):
    try:
        return stat.S_ISDIR(os.lstat(path).st_mode)
    except FileNotFoundError:
        return False


def size_of(path):
    """實際佔用的空間。硬連結只算一次。"""
    seen = {}
    for root, _, files in os.walk(path):
        for name in files:
            info = os.lstat(os.path.join(root, name))
            seen[info.st_dev, info.st_ino] = info.st_blocks * 512
    return sum(seen.values())


def human(size):
    for unit in ("B", "KB", "MB"):
        if size < 1000:
            return f"{size:.0f} {unit}"
        size /= 1000
    return f"{size:.1f} GB"


def users(path):
    """使用這個目錄的程序。讀不到的屬於其他帳號，不會使用這份私有的目錄。"""
    prefix, found = f"{path}/", []
    for process in Path("/proc").glob("[0-9]*"):
        links = [process / "exe", process / "cwd"]
        try:
            links += (process / "fd").iterdir()
            used = prefix in (process / "maps").read_text(errors="replace")
        except OSError:
            used = False
        for link in links:
            try:
                used = used or f"{os.readlink(link)}/".startswith(prefix)
            except OSError:
                continue
        if used:
            found.append(int(process.name))
    return sorted(found)


class Cleanup:
    def __init__(self, args):
        self.args, self.runtimes = args, args.runtimes.resolve()
        try:
            self.current = os.readlink(self.runtimes / "current")
            if not NAME.fullmatch(self.current):
                raise ValueError
            self.exported = self.identify(self.current)[1]
        except (OSError, ValueError, KeyError, TypeError):
            raise Stop(3, "無法確認現役版本") from None
        self.previous = self.since = None
        try:
            record = json.loads(args.record.read_text(encoding="utf-8"))
            previous, created = record["previous_runtime"], record["created_unix"]
            if not NAME.fullmatch(previous) or record["runtime"] != self.current or type(created) is not int or created < 0:
                raise ValueError
            self.previous, self.since = previous, created
        except FileNotFoundError:
            pass
        except (OSError, ValueError, KeyError, TypeError):
            # 升級中斷時，紀錄與現役不同，無法判斷哪一版還需要。
            raise Stop(3, "升級紀錄與現役版本不符，請先完成或退回升級") from None
        try:
            if self.previous:
                self.identify(self.previous)
        except (OSError, ValueError, KeyError, TypeError):
            raise Stop(3, f"退回目標 {self.previous} 不存在或已損壞，全部保留") from None

    def identify(self, name):
        """目錄名稱取自映像 Id。回傳完整 Id 與匯出時間。"""
        record = self.runtimes / name / "export.json"
        image = json.loads(record.read_text(encoding="utf-8"))["Id"]
        if not real_directory(self.runtimes / name) or not re.fullmatch(r"sha256:[0-9a-f]{64}", image) or image[7:23] != name[4:]:
            raise ValueError
        # 單一帳號容器的紀錄沒有匯出時間，兩種部署都看檔案時間。
        return image, record.stat().st_mtime

    def reason_to_keep(self, name, exported, path):
        if name == self.current:
            return "現役"
        if name == self.previous:
            return "退回目標"
        if self.since is None:
            return "沒有升級紀錄，無法確認退回目標"
        if exported > self.exported:
            return "比現役晚匯出，可能準備升級"
        hours = max(time.time() - self.since, 0) / 3600
        if hours < self.args.min_age:
            return f"最近一次升級才 {hours:.1f} 小時，未滿 {self.args.min_age:g} 小時"
        pids = users(path)
        return f"程序 {pids[0]} 使用中" if pids else None

    def versions(self):
        images = {image.split()[0] for image in docker("image", "ls", "--no-trunc", "-a", "--format", "{{.ID}}").splitlines()}
        containers = docker("ps", "-aq", "--no-trunc").split()
        running = set(docker("inspect", "--format", "{{.Image}}", *containers).split()) if containers else set()
        for path in sorted(self.runtimes.iterdir()):
            if path.name == "current":
                continue
            # 上次刪到一半的目錄。改名前已通過保留規則，export.json 可能已經刪掉，不能再用它確認。
            name = path.name.removeprefix(DELETING)
            row = {"name": name, "path": path, "size": 0, "image": None, "tags": []}
            try:
                if not NAME.fullmatch(name) or not real_directory(path):
                    raise ValueError
                if path.name != name:
                    yield {**row, "size": size_of(path), "keep": "現役" if name == self.current else None}
                    continue
                image, exported = self.identify(name)
            except (OSError, ValueError, KeyError, TypeError):
                yield {**row, "name": path.name, "keep": "認不出來源"}
                continue
            row["size"], keep = size_of(path), self.reason_to_keep(name, exported, path)
            if image in images:
                detail = json.loads(docker("image", "inspect", image))[0]
                row.update(image=image, tags=detail.get("RepoTags") or [], image_size=detail["Size"])
                if not keep and image in running:
                    keep = "映像有容器使用"
                # 第二個標籤可能另有用途，例如 thala:stable。
                if not keep and len(row["tags"]) > 1:
                    keep = "映像有多個標籤"
            yield {**row, "keep": keep}

    def check_unused(self, row):
        if os.readlink(self.runtimes / "current") == row["name"] or users(row["path"]):
            raise OSError("現在使用中")

    def delete(self, row):
        """先刪映像再刪目錄。目錄留到最後，中途失敗時重跑仍認得這個版本。"""
        self.check_unused(row)
        if row["image"]:
            # 保留規則排除了多個標籤。
            target = (row["tags"] or [row["image"]])[0]
            if docker("image", "inspect", "--format", "{{.Id}}", target).strip() != row["image"]:
                raise OSError(f"{target} 已指向其他映像")
            docker("image", "rm", target, timeout=600)
            self.check_unused(row)
        # 改名後再刪，中斷時不會留下看似完整的執行檔。匯出的目錄是唯讀。
        doomed = self.runtimes / f"{DELETING}{row['name']}"
        if row["path"] != doomed:
            row["path"].rename(doomed)
        for root, _, _ in os.walk(doomed):
            os.chmod(root, stat.S_IRWXU)
        shutil.rmtree(doomed)

    def run(self):
        try:
            rows = list(self.versions())
        except (OSError, ValueError, KeyError, IndexError) as error:
            raise Stop(4, f"無法查詢版本或映像，沒有刪除任何項目：{error}") from None
        lines, failed, freed, log = [], 0, 0, None
        if self.args.apply and not all(row["keep"] for row in rows):
            try:
                log = self.args.log.open("ab", buffering=0)
            except OSError as error:
                raise Stop(4, f"無法寫入清理紀錄，沒有刪除任何項目：{error.strerror}") from None
        for row in rows:
            size = row["size"] + row.get("image_size", 0)
            tags = f"，映像 {'、'.join(row['tags']) or row['image'][7:19]}" if row["image"] else ""
            label = f"{row['name']}{tags}，最多 {human(size)}"
            if row["keep"]:
                lines.append(f"保留 {label}（{row['keep']}）")
                continue
            if log:
                entry = {"unix": int(time.time()), "version": row["name"], "image": row["image"], "tags": row["tags"], "bytes": size}
                try:
                    # 先記錄再刪除，寫不進去就不刪。
                    log.write(json.dumps(entry, ensure_ascii=False).encode() + b"\n")
                    self.delete(row)
                except OSError as error:
                    failed += 1
                    lines.append(f"失敗 {label}（{error}）")
                    continue
            freed += size
            lines.append(f"{'已刪除' if self.args.apply else '可刪除'} {label}")
        return lines, failed, freed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("runtimes", "record", "log"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    parser.add_argument("--min-age", type=float, default=24)
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    try:
        lines, failed, freed = Cleanup(args).run()
    except Stop as stop:
        print(f"{'REFUSED' if stop.code == 3 else 'FAILED'} {stop}")
        return stop.code
    if failed:
        print(f"FAILED 有 {failed} 個版本沒有刪完，可以重跑")
    elif args.apply:
        print(f"OK 已清理，最多 {human(freed)}")
    else:
        print(f"OK 可清理最多 {human(freed)}" + ("，加上 --apply 才會刪除" if freed else ""))
    for line in lines:
        print(f"  {line}")
    return 4 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
