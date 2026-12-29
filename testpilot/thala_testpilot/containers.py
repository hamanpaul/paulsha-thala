"""以本次 Git 來源樹建立 Docker 映像，保留原有容器案例與驗收條件。"""

from __future__ import annotations

import json
import os
import re
import shutil
from pathlib import Path

from .build import BINS, digest
from .inventory import summary
from .process import Run, check

FLAVORS = ("ci-release", "ci-test", "prod")
SUITES = {
    "wp4a1": ("ci-release", "ci-test"),
    "wp8": ("ci-release", "ci-test"),
    "wp9": ("ci-release",),
    "wp14": ("ci-release", "ci-test"),
    "wp14b": ("prod", "ci-release"),
    "wp14c": ("prod",),
}


def clean_tree(run: Run) -> str:
    check(
        not run.run("git", "status", "--porcelain").text(),
        "Docker 驗收需要乾淨的 checkout",
    )
    return run.run("git", "rev-parse", "HEAD^{tree}").text().strip()


def key(flavor: str) -> str:
    check(flavor in FLAVORS, "未支援的容器類型")
    return "THALA_IMAGE_" + flavor.upper().replace("-", "_")


def tag(flavor: str, tree: str) -> str:
    repo = "wp14-prod" if flavor == "prod" else flavor
    return f"thala-{repo}:testpilot-{tree}"


def inspect(run: Run, flavor: str, tree: str, image: str) -> dict:
    check(bool(image) and not image.startswith("-"), "容器映像名稱無效")
    fmt = '{{.Id}} {{.Size}} {{index .Config.Labels "thala.flavor"}} {{index .Config.Labels "org.opencontainers.image.revision"}}'
    data = run.run("docker", "image", "inspect", "--format", fmt, image).text().split()
    check(
        len(data) == 4 and data[2:] == [flavor, tree],
        f"{flavor} 映像的來源樹或類型不同",
    )
    return {
        "image": image,
        "id": data[0],
        "bytes": int(data[1]),
        "flavor": flavor,
        "tree": tree,
    }


def images(run: Run, *flavors: str) -> dict[str, str]:
    tree = clean_tree(run)
    data = {}
    for flavor in flavors:
        value = os.environ.get(key(flavor)) or tag(flavor, tree)
        data[key(flavor)] = inspect(run, flavor, tree, value)
    (run.out / "images.json").write_text(json.dumps(data, indent=2) + "\n")
    return {k: item["image"] for k, item in data.items()}


def sizes(run: Run, image: str) -> dict:
    paths = [f"/opt/thala/bin/{name}" for name in BINS]
    base = [
        "docker",
        "run",
        "--pull",
        "never",
        "--rm",
        "--network",
        "none",
        "--read-only",
        "--entrypoint",
    ]
    stat = run.run(*base, "/usr/bin/stat", image, "-c", "%s %n", *paths)
    hashes = run.run(*base, "/usr/bin/sha256sum", image, *paths)
    entries = {
        path: {"bytes": int(size)}
        for size, path in (line.split() for line in stat.text().splitlines())
    }
    check(set(entries) == set(paths), "映像中的執行檔清單不完整")
    for sha, path in (line.split() for line in hashes.text().splitlines()):
        entries[path]["sha256"] = sha
    check(
        all(v["bytes"] and "sha256" in v for v in entries.values()),
        "映像中有缺少內容或摘要的執行檔",
    )
    return entries


def build_image(run: Run, flavor: str) -> dict:
    tree = clean_tree(run)
    check(flavor in FLAVORS, "未支援的容器類型")
    image = tag(flavor, tree)
    exists = (
        run.run("docker", "image", "ls", "--quiet", "--no-trunc", image).text().strip()
    )
    metrics = {}
    if not exists:
        args = ["bash", "docker/build.sh", "--target", flavor, "--tag", image]
        env = {"DOCKER_BUILDKIT": "1"}
        if flavor == "prod":
            agy = os.environ.get("THALA_AGY_FILE") or shutil.which("agy")
            if not agy or not Path(agy).is_file():
                raise FileNotFoundError("THALA_AGY_FILE")
            env["THALA_AGY_FILE"] = str(Path(agy).resolve())
            dest = run.work / "replacement"
            args.extend(["--replacement-installer-out", str(dest)])
        sample = run.run(*args, env=env, merge=True)
        metrics["build_ns"] = sample.elapsed_ns
        if flavor == "prod":
            manifest = json.loads((dest / "manifest.json").read_bytes())
            check(
                manifest["binary"] == "thala-installer"
                and manifest["binary_sha256"] == digest(dest / "thala-installer")
                and manifest["build_info"]
                == {"build_flavor": "replacement_install", "source_tree": tree},
                "替換安裝程式來源或摘要錯誤",
            )
            shutil.copyfile(dest / "manifest.json", run.out / "replacement.json")
    identity = inspect(run, flavor, tree, image)
    files = sizes(run, identity["id"])
    (run.out / "binaries.json").write_text(json.dumps(files, indent=2) + "\n")
    return {
        **identity,
        **metrics,
        "built": not exists,
        "count": len(files),
        "total_bytes": sum(f["bytes"] for f in files.values()),
    }


def container_suite(run: Run, suite: str) -> dict:
    if suite == "images":
        env = images(run, *FLAVORS)
        a, b = (sizes(run, env[key(name)]) for name in ("prod", "ci-release"))
        check(a == b, "prod 與 ci-release 的正式執行檔不相同")
        result = run.run(
            "cargo",
            "test",
            "--locked",
            "-p",
            "thala-daemon",
            "--features",
            "test-support",
            "--test",
            "m5_dockerfile_lint",
            "--test",
            "m5_codex_managed",
            "--",
            "--include-ignored",
            merge=True,
            env=env,
        )
        return summary(result)
    check(suite in SUITES, "未知的容器測試")
    types = SUITES[suite]
    env = images(run, *types)
    result = run.run(
        "bash",
        f"docker/tests/{suite}.sh",
        *(env[key(f)] for f in types),
        env=env,
        merge=True,
    )
    output = result.text()
    metrics = result.metrics()
    if suite in ("wp4a1", "wp8"):
        check(
            "WP4a-1 deferred fixture summary: passed=26 deferred=1" in output,
            "WP4a-1 缺少驗收結果",
        )
        metrics["wp4a1_passed"] = 26
    if suite == "wp8":
        check("WP8 ci-release root fixtures: 27/27" in output, "WP8 缺少 root 驗收結果")
        metrics["root_passed"] = 27
    elif suite == "wp9":
        check(
            all(s in output for s in ("PASS F-MQ7", "Cleanup Zero", "paid calls=0")),
            "WP9 缺少本機合併結果",
        )
    elif suite == "wp14":
        check("WP14 passed=29 failed=0" in output, "WP14 缺少驗收結果")
        metrics["wp14_passed"] = 29
    elif suite in ("wp14b", "wp14c"):
        rows = [
            json.loads(line[9:])
            for line in output.splitlines()
            if line.startswith("EVIDENCE ")
        ]
        check(bool(rows), "容器未提供 evidence")
        evidence = rows[-1]
        if suite == "wp14c":
            check(
                evidence["source_tree"] == clean_tree(run)
                and evidence["cleanup"] == evidence["output_scan"] == "PASS"
                and not evidence["errors"],
                "登入案例清理或輸出驗證失敗",
            )
            check(
                evidence["result"] == "DEFERRED"
                and evidence["jobs_submitted"]
                == evidence["job_attempts_observed"]
                == 0,
                "沒有憑證時不得送出 job",
            )
            check(
                all(item["result"] == "DEFERRED" for item in evidence["fixtures"]),
                "預期保留登入案例",
            )
            metrics["deferred"] = len(evidence["fixtures"])
        else:
            check("PASS F-X0a" in output, "正式映像彙總驗收沒有通過")
    return metrics


def harness_packages(source: str, arch: str) -> list[str]:
    check(arch in ("x64", "arm64"), "不支援的 npm 平台")
    lines = [
        line
        for line in source.splitlines()
        if "cd /opt/harness && npm install " in line
    ]
    check(len(lines) == 1, "找不到唯一的 real-harness 安裝步驟")
    command = lines[0].split("npm install ", 1)[1].split("&&", 1)[0]
    packages = [
        word.replace("${npm_arch}", arch)
        for word in command.split()
        if not word.startswith("--")
    ]
    check(
        bool(packages)
        and all(re.fullmatch(r"@[\w.-]+/[\w.-]+@[\w.-]+", word) for word in packages),
        "無法解析 real-harness 套件",
    )
    return packages


def harness_dependencies(run: Run) -> dict:
    # 先解析相依版本，不執行安裝腳本。兩個平台皆使用全新的暫存目錄。
    source = (run.root / "docker/Dockerfile").read_text()
    resolved = {}
    failed = []
    for arch in ("x64", "arm64"):
        root = run.work / arch
        root.mkdir()
        packages = harness_packages(source, arch)
        dependencies = dict(spec.rsplit("@", 1) for spec in packages)
        # npm 只對 optionalDependencies 使用 --cpu，其他項目會依主機架構檢查。
        # 僅在這份暫存清單將平台套件分列，解析後仍逐一要求所有套件都在 lockfile。
        manifest = {"private": True, "dependencies": {}, "optionalDependencies": {}}
        for name, version in dependencies.items():
            group = (
                "optionalDependencies"
                if name.endswith("-linux-" + arch)
                else "dependencies"
            )
            manifest[group][name] = version
        (root / "package.json").write_text(json.dumps(manifest))
        result = run.run(
            "npm",
            "install",
            "--no-audit",
            "--no-fund",
            "--package-lock-only",
            "--ignore-scripts",
            "--os=linux",
            f"--cpu={arch}",
            "--libc=glibc",
            cwd=root,
            env={
                "NPM_CONFIG_USERCONFIG": str(root / "user.npmrc"),
                "NPM_CONFIG_GLOBALCONFIG": str(root / "global.npmrc"),
            },
            require_success=False,
        )
        if result.exit_code:
            failed.append(f"{arch} {result.stderr.name}")
            continue
        versions = json.loads((root / "package-lock.json").read_bytes())["packages"]
        resolved[arch] = {}
        for name in dependencies:
            item = versions.get("node_modules/" + name, {})
            check(bool(item.get("version")), f"缺少 {name} 版本")
            for key, expected in (("os", "linux"), ("cpu", arch), ("libc", "glibc")):
                allowed = item.get(key, [])
                if isinstance(allowed, str):
                    allowed = [allowed]
                check(not allowed or expected in allowed, f"{name} 不支援 {expected}")
            resolved[arch][name] = item["version"]
    check(not failed, "npm 無法解析 real-harness 相依套件，請查閱 " + "、".join(failed))
    return {"platforms": len(resolved), "resolved": resolved}
