"""外連邊界驗收。QEMU 不接主機網路，來賓使用獨立的 Docker 與拋棄式磁碟。"""

from __future__ import annotations

import os
import re
import shutil
import tempfile
import time
from pathlib import Path

from .build import PROBES, digest
from .containers import images, key
from .process import Run, check
from .root import test_executables

ARM_FILES = ("kernel", "initrd", "check.ext4")
DEFAULT_IMAGE = "thala-testpilot-arm:local"


def required(value: str) -> str:
    name = "THALA_TESTPILOT_" + value
    if not (s := os.environ.get(name)):
        raise FileNotFoundError(name)
    return s


def tool_image(run: Run, image: str) -> str:
    check(bool(image) and not image.startswith("-"), "虛擬機工具映像名稱無效")
    return (
        run.run("docker", "image", "inspect", "--format", "{{.Id}}", image)
        .text()
        .strip()
    )


def boot_dir(run: Run) -> Path:
    return run.target / "testpilot-arm-boot"


def prepare_arm(run: Run) -> dict:
    boot = boot_dir(run)
    check(not boot.exists(), "這個 target 已有來賓磁碟，請使用空白 target 建置")
    disk = os.environ.get("THALA_TESTPILOT_ARM_DISK_IMAGE")
    if not disk:
        trust = images(run, "ci-release")[key("ci-release")]
        values = dict(
            re.findall(
                r"^(UBUNTU_VERSION|UBUNTU_DIGEST|UBUNTU_SNAPSHOT)=(\S+)$",
                (run.root / "docker/versions.env").read_text(),
                re.MULTILINE,
            )
        )
        check(len(values) == 3, "缺少 Ubuntu 基礎版本或快照")
        values["TRUST_IMAGE"] = trust
        context = run.work / "context"
        context.mkdir()
        shutil.copyfile(PROBES / "arm.Dockerfile", context / "Dockerfile")
        disk = "thala-testpilot-disk:" + digest(context / "Dockerfile")[:12]
        for stage, name in [("runner", DEFAULT_IMAGE), ("disk", disk)]:
            run.run(
                "docker",
                "build",
                "--target",
                stage,
                "--tag",
                name,
                *(
                    v
                    for k, value in values.items()
                    for v in ("--build-arg", f"{k}={value}")
                ),
                context,
                merge=True,
            )
    image = tool_image(run, disk)
    boot.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=boot.parent, prefix="arm-") as temp:
        dest = Path(temp) / "boot"
        dest.mkdir()
        run.run(
            "docker",
            "run",
            "--pull",
            "never",
            "--rm",
            "--network",
            "none",
            "-v",
            f"{dest}:/disk:rw",
            "-v",
            f"{PROBES / 'arm-init.sh'}:/init-guest:ro",
            "--entrypoint",
            "/bin/bash",
            image,
            "-euc",
            """install -m 755 /init-guest /guest/usr/local/sbin/thala-vm
                  gzip -dc /guest/boot/vmlinuz >/disk/kernel
                  cp -L /guest/boot/initrd.img /disk/initrd
                  truncate -s 26G /disk/check.ext4
                  mke2fs -q -t ext4 -F -m 0 -d /guest /disk/check.ext4
                  chown "$1" /disk/*""",
            "disk",
            f"{os.getuid()}:{os.getgid()}",
            merge=True,
        )
        check(all((dest / f).stat().st_size > 0 for f in ARM_FILES), "來賓磁碟未建齊")
        dest.rename(boot)
    return {
        "image": image,
        "boot_files": len(ARM_FILES),
        "kernel_sha256": digest(boot / "kernel"),
    }


def network(run: Run, family: str) -> dict:
    check(family in ("4", "6"), "未知的通訊協定")
    boot = Path(os.environ.get("THALA_TESTPILOT_ARM_BOOT") or boot_dir(run)).resolve()
    if not all((boot / f).is_file() for f in ARM_FILES):
        raise FileNotFoundError("THALA_TESTPILOT_ARM_BOOT")
    group = Path("/dev/kvm").stat().st_gid
    tools = tool_image(
        run, os.environ.get("THALA_TESTPILOT_ARM_QEMU_IMAGE") or DEFAULT_IMAGE
    )
    image = images(run, "ci-test")[key("ci-test")]
    root = run.work / "payload"
    code = root / "code"
    tools_dir = root / "bin"
    tools_dir.mkdir(parents=True)
    code.mkdir()
    git_archive = run.work / "code.tar"
    run.run("git", "archive", "--format=tar", "-o", git_archive, "HEAD")
    run.run("tar", "-xf", git_archive, "-C", code)
    fixtures = PROBES / "network-tests.txt"
    names = [line.split() for line in fixtures.read_text().splitlines()]
    tests = test_executables(run, *sorted({name for name, _ in names}))
    selected = {test for name, test in names if ("ipv6" in test) == (family == "6")}
    for name, path in tests.items():
        available = set(run.run(path, "--list", "--ignored").text().splitlines())
        check(
            all(test + ": test" in available for exe, test in names if exe == name),
            "未找到外連測試",
        )
        shutil.copy2(path, tools_dir / name)
    for item in ("docker", "fixtures"):
        src = (
            fixtures
            if item == "fixtures"
            else Path(
                os.environ.get("THALA_TESTPILOT_ARM_DOCKER") or shutil.which("docker")
            )
        )
        shutil.copyfile(src, tools_dir / item)
    run.run("docker", "save", "-o", root / "ci-test.tar", image)
    for name, value in [
        ("family", family),
        ("source-path", str(run.root)),
        ("image-name", image),
        ("epoch", str(int(time.time()))),
    ]:
        (root / name).write_text(value + "\n")
    shutil.copyfile(PROBES / "arm-network.sh", root / "run")
    disk = run.work / "payload.ext4"
    with disk.open("xb") as f:
        f.truncate(6 << 30)
    run.run("mke2fs", "-q", "-t", "ext4", "-F", "-m", "0", "-d", root, disk)
    result = run.run(
        "docker",
        "run",
        "--rm",
        "--pull",
        "never",
        "--network",
        "none",
        "--device",
        "/dev/kvm",
        "--user",
        f"{os.getuid()}:{os.getgid()}",
        "--group-add",
        str(group),
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        *[v for name in ARM_FILES for v in ("-v", f"{boot / name}:/boot/{name}:ro")],
        "-v",
        f"{disk}:/inputs.ext4:ro",
        "--entrypoint",
        "qemu-system-aarch64",
        tools,
        "-machine",
        "virt,accel=kvm,gic-version=host",
        "-cpu",
        "host",
        "-smp",
        "4",
        "-m",
        "6G",
        "-nographic",
        "-nodefaults",
        "-serial",
        "stdio",
        "-monitor",
        "none",
        "-no-reboot",
        "-kernel",
        "/boot/kernel",
        "-initrd",
        "/boot/initrd",
        "-append",
        "root=/dev/vda rw console=ttyAMA0 init=/usr/local/sbin/thala-vm loglevel=3 systemd.unified_cgroup_hierarchy=1 net.ifnames=0",
        "-drive",
        "file=/boot/check.ext4,format=raw,if=virtio,snapshot=on",
        "-drive",
        "file=/inputs.ext4,format=raw,if=virtio,readonly=on",
        "-netdev",
        "hubport,id=none,hubid=0",
        "-device",
        "virtio-net-device,netdev=none",
        merge=True,
        limit=1500,
    )
    output = result.text()
    passed = re.findall(r"^VM_PASS (\S+)$", output, re.MULTILINE)
    check(
        len(passed) == len(selected)
        and set(passed) == selected
        and f"VM_TOTAL {len(selected)}" in output.splitlines(),
        "來賓沒有通過完整的外連測試",
    )
    check(
        "VM_DONE=0" in output.splitlines()
        and "reboot: Power down" in output
        and "VM_FAIL " not in output,
        "來賓未正常關機或有未通過的測試",
    )
    return {
        **result.metrics(),
        "passed": len(passed),
        "family": int(family),
        "tools": tools,
    }


def executables(entries):
    # Cargo 的 Doc-tests 無獨立執行檔，整份 suite 仍需計入其結果。
    for _, path, doc, row in entries:
        if not doc:
            check(bool(path), "測試報告缺少執行檔路徑")
            yield path, row


def x86_linux(run: Run) -> dict:
    import shlex

    from .inventory import RESULT, reports, summary

    boot = Path(
        os.environ.get("THALA_TESTPILOT_X86_BOOT") or run.target / "testpilot-x86-boot"
    ).resolve()
    if not all((boot / file).is_file() for file in ("base.cpio", "kernel.img")):
        raise FileNotFoundError("THALA_TESTPILOT_X86_BOOT")
    image = tool_image(run, required("X86_QEMU_IMAGE"))
    runner = run.work / "runner"
    shutil.copyfile(PROBES / "x86-runner.sh", runner)
    runner.chmod(0o755)
    native = run.work / "native"
    key_name = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER"
    command = shlex.split(run.env.get(key_name, ""))
    native.write_text(
        "#!/bin/sh\nexec " + (shlex.join(command) + " " if command else "") + '"$@"\n'
    )
    native.chmod(0o755)
    expected = set((PROBES / "x86-targets.txt").read_text().splitlines())
    target = "x86_64-unknown-linux-gnu"
    env = {
        key_name: str(runner),
        "RUST_TEST_THREADS": "2",
        "PROPTEST_CASES": "512",
        "VM_BOOT": str(boot),
        "VM_PROBES": str(PROBES),
        "VM_IMAGE": image,
        "VM_NATIVE": str(native),
        "VM_WORK": str(run.work),
    }
    suite = run.run(
        "python3",
        "-I",
        "scripts/run_workspace_tests.py",
        "cargo",
        "test",
        "--locked",
        "--target",
        target,
        "-p",
        "thala-domain",
        "-p",
        "thala-store",
        "-p",
        "thala-git",
        "--no-fail-fast",
        env=env,
        merge=True,
    )
    text = suite.text()
    selected = {}
    for path, row in executables(reports(text)):
        exe = (run.root / path).resolve()
        name = exe.name.rsplit("-", 1)[0]
        if name not in expected:
            continue
        check(
            exe.parent == run.target / target / "debug/deps"
            and name not in selected
            and exe.is_file(),
            "虛擬機執行檔與 Cargo 清單不符",
        )
        check(f"{digest(exe)}  {exe}" in text, "未找到來賓執行檔的摘要")
        selected[name] = (exe, row)
    check(
        set(selected) == expected and text.count("VM_STATUS=0") == len(expected),
        "未逐一執行全部來賓檔案",
    )
    # 再把同一批二進位檔放進單一來賓。每一個目標的完整測試計數都必須相同。
    repeat = run.run(
        runner, *(exe for exe, _ in selected.values()), env=env, merge=True, limit=2100
    )
    blocks = re.split(r"^BINARY=(\w+)$", repeat.text(), flags=re.MULTILINE)
    check(len(blocks) == 1 + 2 * len(selected), "來賓重跑目標數量不符")
    seen = set()
    for name, block in zip(blocks[1::2], blocks[2::2]):
        check(name in selected and name not in seen, "來賓重跑清單有誤")
        seen.add(name)
        exe, row = selected[name]
        check(
            RESULT.findall(block) == [row] and f"{digest(exe)}  {exe}" in repeat.text(),
            "重跑的測試計數或檔案摘要不同",
        )
    return {
        **summary(suite),
        "guest_executables": len(seen),
        "guest_passed": sum(int(row[1]) for _, row in selected.values()),
        "guest_repeat_ns": repeat.elapsed_ns,
        "qemu": image,
    }


def locked_install(run: Run) -> dict:
    from .inventory import summary

    # 此路徑可選用只給這次測試的 buildx 設定，不讀取使用者的 Docker 登入資訊。
    env = {}
    if config := os.environ.get("THALA_TESTPILOT_BUILDX_CONFIG"):
        env["DOCKER_CONFIG"] = str(Path(config).resolve())
        env["BUILDX_BUILDER"] = required("BUILDX_BUILDER")
    result = run.run(
        "cargo",
        "test",
        "--locked",
        "-p",
        "thala-daemon",
        "--features",
        "test-support",
        "--test",
        "m5_copilot",
        "--",
        "--ignored",
        "--exact",
        "s11_12_copilot_locked_dependencies_install_in_docker_image",
        "--nocapture",
        env=env,
        merge=True,
    )
    return summary(result)


def prepare_x86(run: Run) -> dict:
    # 只解開清單內 SHA-256 一致的套件，無須以主機 root 安裝套件。
    cache = Path(required("X86_PACKAGES")).resolve()
    dest = run.target / "testpilot-x86-boot"
    check(not dest.exists(), "這個 target 已有 x86_64 來賓磁碟")
    root = run.work / "guest"
    root.mkdir()
    packages = (PROBES / "x86-packages.sha256").read_text().splitlines()
    for line in packages:
        expected, name = line.split()
        check(
            Path(name).name == name and name.endswith("_amd64.deb"), "不支援的套件名稱"
        )
        check(digest(cache / name) == expected, f"{name} 摘要不符")
        run.run("dpkg-deb", "-x", cache / name, root)
    for item in ("proc", "sys", "dev", "sbin", "work", "tmp", "home/check"):
        (root / item).mkdir(parents=True, exist_ok=True)
    for link, value in [
        ("lib", "usr/lib"),
        ("lib64", "usr/lib64"),
        ("bin/sh", "../usr/bin/dash"),
        ("bin/busybox", "../usr/bin/busybox"),
        ("etc/mtab", "/proc/mounts"),
    ]:
        (root / link).symlink_to(value)
    (root / "etc/passwd").write_text(
        "root:x:0:0:root:/root:/bin/sh\ncheck:x:1000:1000:check:/home/check:/bin/sh\n"
    )
    (root / "etc/group").write_text("root:x:0:\ncheck:x:1000:\n")
    shutil.copyfile(PROBES / "x86-init.sh", root / "init")
    (root / "init").chmod(0o755)
    (kernel,) = list((root / "boot").glob("vmlinuz-*"))
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dest.parent, prefix="x86-") as parent:
        out = Path(parent) / "boot"
        out.mkdir()
        shutil.copyfile(kernel, out / "kernel.img")
        run.run(
            "bash",
            "-euo",
            "pipefail",
            "-c",
            'find . -path ./boot -prune -o -print0 | cpio -o -0 --quiet -H newc --owner=0:0 > "$1"',
            "cpio",
            out / "base.cpio",
            cwd=root,
        )
        check((out / "base.cpio").stat().st_size > 0, "未建出 x86_64 來賓檔案系統")
        out.rename(dest)
    return {
        "packages": len(packages),
        "kernel_sha256": digest(dest / "kernel.img"),
        "initrd_sha256": digest(dest / "base.cpio"),
    }
