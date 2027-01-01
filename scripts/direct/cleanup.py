#!/usr/bin/env python3
"""清理升級後不再需要的執行檔目錄與映像。預設只列出，加上 --apply 才刪除。

現役、退回目標與比現役新的一律保留。只刪除能確認由 Thala 匯出或建置的項目，認不出來源的只列出。
"""
import argparse
from datetime import datetime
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


class Refused(Exception):
    pass


def docker(*argv):
    done = subprocess.run(["docker", *argv], stdin=subprocess.DEVNULL, capture_output=True, text=True)
    if done.returncode:
        raise OSError((done.stderr.splitlines() or ["docker 失敗"])[-1])
    return done.stdout


def when(text):
    """ISO 8601 轉成可比較的時間。docker 的小數位數不固定，只取到秒。"""
    return datetime.fromisoformat(re.sub(r"\.\d+", "", text).replace("Z", "+00:00"))


def size_of(path):
    total = 0
    for root, _, files in os.walk(path):
        total += sum(os.lstat(os.path.join(root, name)).st_blocks * 512 for name in files)
    return total


def human(size):
    for unit in ("B", "KB", "MB"):
        if size < 1000:
            return f"{size:.0f} {unit}"
        size /= 1000
    return f"{size:.1f} GB"


def users(path):
    """使用這個目錄的程序。讀不到的程序屬於其他帳號，不會使用這份私有的目錄。"""
    prefix, found = f"{path}/", set()
    for process in Path("/proc").glob("[0-9]*"):
        try:
            links = [os.readlink(process / "exe"), os.readlink(process / "cwd")]
            maps = (process / "maps").read_text(errors="replace")
        except OSError:
            continue
        if any(f"{link}/".startswith(prefix) for link in links) or prefix in maps:
            found.add(int(process.name))
    return sorted(found)


class Cleanup:
    def __init__(self, args):
        self.args, self.runtimes = args, args.runtimes.resolve()
        link = self.runtimes / "current"
        try:
            self.current = os.readlink(link)
        except OSError:
            raise Refused(f"無法讀取現役執行檔 {link}") from None
        if not NAME.fullmatch(self.current) or not (self.runtimes / self.current).is_dir():
            raise Refused("現役執行檔的指向無效")
        self.previous, self.since = None, None
        try:
            record = json.loads(args.record.read_text(encoding="utf-8"))
            previous, runtime, created = record["previous_runtime"], record["runtime"], record["created_unix"]
            if not NAME.fullmatch(previous) or runtime != self.current or not isinstance(created, int):
                raise ValueError
            self.previous, self.since = previous, created
        except FileNotFoundError:
            pass
        except (OSError, ValueError, KeyError, TypeError):
            # 剛退回或升級到一半時，紀錄與現役不同。這時無法判斷哪一版還需要。
            raise Refused("升級紀錄與現役執行檔不符，請先完成或退回升級") from None

    def keep(self, name, newer):
        if name == self.current:
            return "現役"
        if name == self.previous:
            return "退回目標"
        if newer:
            return "比現役新，可能正準備升級"
        if self.since is None:
            return "沒有升級紀錄，無法確認退回目標"
        age = time.time() - self.since
        if age < self.args.min_age * 3600:
            return f"現役版本上線 {max(age, 0) / 3600:.1f} 小時，未滿 {self.args.min_age:g} 小時"
        return None

    def exported(self, name):
        record = json.loads((self.runtimes / name / "export.json").read_text(encoding="utf-8"))
        if record["Id"][7:23] != name[4:]:
            raise ValueError
        return when(record["exported_at"])

    def find_runtimes(self):
        try:
            current = self.exported(self.current)
        except (OSError, ValueError, KeyError, TypeError):
            raise Refused("無法讀取現役執行檔的匯出紀錄") from None
        for path in sorted(self.runtimes.iterdir()):
            if path.name == "current":
                continue
            row = {"kind": "執行檔", "name": path.name, "path": path, "size": 0, "keep": None}
            try:
                if path.is_symlink() or not path.is_dir() or not NAME.fullmatch(path.name):
                    raise ValueError
                newer = self.exported(path.name) > current
            except (OSError, ValueError, KeyError, TypeError):
                row["keep"] = "認不出來源"
            else:
                row["size"] = size_of(path)
                row["keep"] = self.keep(path.name, newer)
                if not row["keep"] and (pids := users(path)):
                    row["keep"] = f"程序 {pids[0]} 使用中"
            yield row

    def find_images(self):
        ids = sorted(set(docker("image", "ls", "-q", "--no-trunc", "--filter", "label=thala.flavor=prod").split()))
        if not ids:
            return
        containers = docker("ps", "-aq", "--no-trunc").split()
        used = set(docker("inspect", "--format", "{{.Image}}", *containers).split()) if containers else set()
        images = json.loads(docker("image", "inspect", *ids))
        # 現役映像已被刪除時沒有可比較的時間，全部保留。
        current = next((when(image["Created"]) for image in images if f"img-{image['Id'][7:23]}" == self.current), None)
        for image in images:
            tags = image.get("RepoTags") or []
            # 只處理 thala-ctl build 產生的名稱。另有其他名稱代表有人另外使用。
            other = [tag for tag in tags if not re.fullmatch(r"thala-m6:[0-9a-f]{8}", tag)]
            row = {"kind": "映像", "name": "、".join(tags) or image["Id"][:19], "tags": tags, "id": image["Id"], "size": image["Size"]}
            newer = current is None or when(image["Created"]) > current
            row["keep"] = self.keep(f"img-{image['Id'][7:23]}", newer) or ("容器使用中" if image["Id"] in used else None) \
                or ("有其他名稱" if other or not tags else None)
            yield row

    def delete(self, row):
        if row["kind"] == "映像":
            # 用名稱刪除，查詢後才被其他名稱或容器使用的映像會保留。
            for tag in row["tags"]:
                if docker("image", "inspect", "--format", "{{.Id}}", tag).strip() != row["id"]:
                    raise OSError(f"{tag} 已指向其他映像")
                docker("image", "rm", tag)
            return
        if os.readlink(self.runtimes / "current") == row["name"] or users(row["path"]):
            raise OSError("現在使用中")
        # 先改名再刪，中斷時不會留下看似完整的執行檔。匯出的目錄是唯讀。
        doomed = row["path"].with_name(f".deleting-{row['name']}")
        if row["path"].exists():
            row["path"].rename(doomed)
        remove(doomed)

    def run(self):
        rows, notes = list(self.find_runtimes()), []
        leftovers = sorted(self.runtimes.glob(".deleting-img-*"))
        rows = [row for row in rows if row["path"] not in leftovers]
        for path in leftovers:
            rows.append({"kind": "上次未刪完", "name": path.name.removeprefix(".deleting-"), "path": path, "size": size_of(path), "keep": None})
        try:
            rows += self.find_images()
        except (OSError, ValueError, KeyError) as error:
            notes.append(f"無法查詢映像，略過：{error}")
        failed, freed, done = [], 0, []
        for row in rows:
            if row["keep"]:
                print(f"  保留 {row['kind']} {row['name']} {human(row['size'])}（{row['keep']}）")
                continue
            if self.args.apply:
                try:
                    self.delete(row)
                except OSError as error:
                    failed.append(f"{row['name']}：{error}")
                    print(f"  失敗 {row['kind']} {row['name']}（{error}）")
                    continue
                done.append({"kind": row["kind"], "name": row["name"], "bytes": row["size"]})
            freed += row["size"]
            print(f"  {'已刪除' if self.args.apply else '可刪除'} {row['kind']} {row['name']} {human(row['size'])}")
        for note in notes:
            print(f"  {note}")
        if done:
            with self.args.log.open("a", encoding="utf-8") as log:
                log.write(json.dumps({"unix": int(time.time()), "removed": done}, ensure_ascii=False) + "\n")
        return freed, failed


def remove(path):
    for root, _, _ in os.walk(path):
        os.chmod(root, stat.S_IRWXU)
    shutil.rmtree(path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("runtimes", "record", "log"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    parser.add_argument("--min-age", type=float, default=24)
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    # 結論要在第一行，先收集明細。
    lines, original = [], sys.stdout

    class Collect:
        def write(self, text):
            lines.append(text)

        def flush(self):
            pass

    sys.stdout = Collect()
    try:
        freed, failed = Cleanup(args).run()
    except Refused as error:
        sys.stdout = original
        print(f"REFUSED {error}")
        return 3
    finally:
        sys.stdout = original
    if failed:
        print(f"FAILED 有 {len(failed)} 項沒有刪除，可以重跑")
    elif args.apply:
        print(f"OK 已清理 {human(freed)}")
    else:
        print(f"OK 可清理 {human(freed)}" + ("，加上 --apply 才會刪除" if freed else ""))
    print("".join(lines), end="")
    return 4 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
