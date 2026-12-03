#!/usr/bin/env python3
"""F-SEC2 host checker for the M4 container security parameter baseline."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import uuid

FIXTURE = "F-SEC2 m5_sec2_container_security_unchanged_cap_drop_no_new_privileges_no_docker_sock"
ROOT = Path(__file__).resolve().parents[2]
COMMON_SH = ROOT / "scripts" / "container" / "thala-ctl.d" / "common.sh"
BASELINE_FILE = ROOT / "docker" / "tests" / "fixtures" / "m5-rc" / "sec2-baseline.json"
FIELDS = ("Privileged", "ReadonlyRootfs", "CapDrop", "CapAdd", "SecurityOpt",
          "PidMode", "PidsLimit", "Devices", "Mounts", "User")
CANONICAL_VOLUMES = ("thala-state", "thala-git", "thala-claim", "thala-releases")
PROTECTED_RESOURCES = {"thala-runtime", *CANONICAL_VOLUMES}


def _unique_sorted(values):
    return sorted({str(value) for value in (values or [])})


def _normalize_caps(values):
    return sorted({str(value).removeprefix("CAP_").removeprefix("cap_")
                   for value in (values or [])})


def _security_options(values):
    normalized = set()
    for value in values or []:
        text = str(value)
        if text == "no-new-privileges" or text.startswith("no-new-privileges:"):
            text = "no-new-privileges"
        normalized.add(text)
    return sorted(normalized)


def _normalize_devices(devices):
    result = []
    for device in devices or []:
        result.append({
            "PathOnHost": str(device.get("PathOnHost", "")),
            "PathInContainer": str(device.get("PathInContainer", "")),
            "CgroupPermissions": str(device.get("CgroupPermissions", "")),
        })
    return sorted({json.dumps(item, sort_keys=True): item for item in result}.values(),
                  key=lambda item: (item["PathInContainer"], item["PathOnHost"], item["CgroupPermissions"]))


def _normalize_mounts(mounts):
    result = []
    for mount in mounts or []:
        mount_type = str(mount.get("Type", ""))
        source = str(mount.get("Name") or mount.get("Source", ""))
        destination = str(mount.get("Destination", ""))
        if mount_type == "bind" and source.startswith("/"):
            for suffix in ("/skills", "/creds", "/config"):
                if source.endswith(suffix):
                    source = "$THALA_HOST_ROOT" + suffix
                    break
        result.append({"Type": mount_type, "Source": source,
                       "Destination": destination})
    return sorted({json.dumps(item, sort_keys=True): item for item in result}.values(),
                  key=lambda item: (item["Destination"], item["Type"], item["Source"]))


def normalize_snapshot(snapshot):
    """Normalize either docker inspect output or the canonical snapshot form."""
    if "HostConfig" in snapshot:
        host = snapshot.get("HostConfig") or {}
        config = snapshot.get("Config") or {}
        mounts = snapshot.get("Mounts") or []
    else:
        host = snapshot
        config = {"User": snapshot.get("User", "")}
        mounts = snapshot.get("Mounts") or []
    try:
        pids_limit = int(host.get("PidsLimit", 0) or 0)
    except (TypeError, ValueError):
        pids_limit = 0
    return {
        "Privileged": bool(host.get("Privileged", False)),
        "ReadonlyRootfs": bool(host.get("ReadonlyRootfs", False)),
        "CapDrop": _normalize_caps(host.get("CapDrop", [])),
        "CapAdd": _normalize_caps(host.get("CapAdd", [])),
        "SecurityOpt": _security_options(host.get("SecurityOpt", [])),
        "PidMode": str(host.get("PidMode", "") or ""),
        "PidsLimit": pids_limit,
        "Devices": _normalize_devices(host.get("Devices", [])),
        "Mounts": _normalize_mounts(mounts),
        "User": str(config.get("User", "") or ""),
    }


def snapshot_from_run_args(args):
    """Translate common.sh's run-argument array into the inspect snapshot fields."""
    snapshot = {"Privileged": False, "ReadonlyRootfs": False, "CapDrop": [],
                "CapAdd": [], "SecurityOpt": [], "PidMode": "", "PidsLimit": 0,
                "Devices": [], "Mounts": [], "User": ""}
    i = 0
    while i < len(args):
        arg = args[i]
        if arg == "--read-only":
            snapshot["ReadonlyRootfs"] = True
        elif arg.startswith("--cap-drop="):
            snapshot["CapDrop"].append(arg.split("=", 1)[1])
        elif arg == "--cap-drop" and i + 1 < len(args):
            i += 1
            snapshot["CapDrop"].append(args[i])
        elif arg.startswith("--cap-add="):
            snapshot["CapAdd"].append(arg.split("=", 1)[1])
        elif arg == "--cap-add" and i + 1 < len(args):
            i += 1
            snapshot["CapAdd"].append(args[i])
        elif arg == "--security-opt" and i + 1 < len(args):
            i += 1
            snapshot["SecurityOpt"].append(args[i])
        elif arg.startswith("--security-opt="):
            snapshot["SecurityOpt"].append(arg.split("=", 1)[1])
        elif arg == "--pids-limit" and i + 1 < len(args):
            i += 1
            snapshot["PidsLimit"] = int(args[i])
        elif arg.startswith("--pids-limit="):
            snapshot["PidsLimit"] = int(arg.split("=", 1)[1])
        elif arg == "--privileged":
            snapshot["Privileged"] = True
        elif arg == "--pid" and i + 1 < len(args):
            i += 1
            snapshot["PidMode"] = args[i]
        elif arg.startswith("--pid="):
            snapshot["PidMode"] = arg.split("=", 1)[1]
        elif arg == "--device" and i + 1 < len(args):
            i += 1
            host_path, _, rest = args[i].partition(":")
            target, _, permissions = rest.partition(":")
            snapshot["Devices"].append({"PathOnHost": host_path, "PathInContainer": target,
                                        "CgroupPermissions": permissions or "rwm"})
        i += 1
    return normalize_snapshot(snapshot)


def _load_baseline():
    data = json.loads(BASELINE_FILE.read_text(encoding="utf-8"))
    expected = data["snapshot"]
    if set(expected) != set(FIELDS):
        raise ValueError("invalid baseline fields")
    return data, normalize_snapshot(expected), hashlib.sha256(BASELINE_FILE.read_bytes()).hexdigest()


def _parse_volume_maps(entries):
    """Validate explicit canonical-to-T0 volume mappings and their run scope."""
    if not entries:
        return {}
    mapping = {}
    run_ids = set()
    for entry in entries:
        canonical, separator, target = entry.partition("=")
        if not separator or canonical not in CANONICAL_VOLUMES or canonical in mapping:
            raise ValueError("invalid volume mapping")
        if target in PROTECTED_RESOURCES:
            raise ValueError("protected resource mapping")
        suffix = "-" + canonical.removeprefix("thala-")
        prefix = "thala-m5-t0-"
        if not target.startswith(prefix) or not target.endswith(suffix):
            raise ValueError("T0 volume mapping must use its matching resource suffix")
        run_id = target[len(prefix):-len(suffix)]
        if (not run_id or not all(char.isalnum() or char == "-" for char in run_id)
                or run_id.startswith("-") or run_id.endswith("-")):
            raise ValueError("invalid T0 run id in volume mapping")
        run_ids.add(run_id)
        mapping[canonical] = target
    if set(mapping) != set(CANONICAL_VOLUMES) or len(run_ids) != 1:
        raise ValueError("all four volumes must map to one T0 run")
    return mapping


def _t0_run_id(volume_map):
    if not volume_map:
        return None
    first = next(iter(volume_map.items()))
    canonical, target = first
    suffix = "-" + canonical.removeprefix("thala-")
    return target[len("thala-m5-t0-"):-len(suffix)]


def _normalize_container_name(name):
    """Normalize Docker's inspect Name (and a CLI /name selector) safely."""
    if not isinstance(name, str):
        return ""
    return name[1:] if name.startswith("/") else name


def _inspected_container_name(inspect_data):
    """Return the inspected container identity, requiring Docker's Name field."""
    if not isinstance(inspect_data, dict):
        raise ValueError("invalid inspected container identity")
    name = inspect_data.get("Name")
    normalized = _normalize_container_name(name)
    if not normalized or normalized.startswith("/") or "/" in normalized:
        raise ValueError("invalid inspected container identity")
    return normalized


def _is_within(path, parent):
    try:
        path.relative_to(parent)
        return True
    except ValueError:
        return False


def _validate_t0_raw_mounts(inspect_data, host_root, run_id, volume_map, baseline):
    """Check original Docker inspect bind and data-volume permissions before normalization."""
    if not isinstance(inspect_data, dict) or not isinstance(inspect_data.get("Mounts"), list):
        raise ValueError("invalid raw inspect mounts")
    root = Path(host_root).expanduser().resolve(strict=False)
    if (not root.is_absolute() or root.name != "host"
            or root.parent.name != f"thala-m5-t0-{run_id}"):
        raise ValueError("T0 host root must be inside the mapped run root")
    home = Path.home().resolve(strict=False)
    protected_roots = (home / "thala-host", home / ".thala-cred-src")
    if any(_is_within(root, protected.resolve(strict=False)) for protected in protected_roots):
        raise ValueError("T0 host root overlaps a protected host directory")
    expected = {
        "/skills": root / "skills",
        "/run/thala-cred-src": root / "creds",
        "/etc/thala": root / "config",
    }
    found = set()
    expected_volumes = {
        volume_map[mount["Source"]]: mount["Destination"]
        for mount in baseline["snapshot"]["Mounts"]
        if mount.get("Type") == "volume" and mount.get("Source") in volume_map
    }
    found_volumes = set()
    for mount in inspect_data["Mounts"]:
        if not isinstance(mount, dict):
            continue
        mode = {part.strip().lower() for part in str(mount.get("Mode", "")).split(",") if part.strip()}
        destination = mount.get("Destination")
        if destination in expected:
            source = Path(str(mount.get("Source", ""))).expanduser().resolve(strict=False)
            if (mount.get("Type") != "bind" or source != expected[destination]
                    or any(_is_within(source, protected.resolve(strict=False))
                           for protected in protected_roots)
                    or mount.get("RW") is not False or "rw" in mode):
                raise ValueError("T0 bind source or readonly mode mismatch")
            found.add(destination)
        elif mount.get("Type") == "volume" and mount.get("Name") in expected_volumes:
            name = mount["Name"]
            if (destination != expected_volumes[name] or mount.get("RW") is not True
                    or "ro" in mode):
                raise ValueError("T0 data volume must remain writable")
            found_volumes.add(name)
    if found != set(expected):
        raise ValueError("T0 bind mounts are incomplete")
    if found_volumes != set(expected_volumes):
        raise ValueError("T0 data volumes are incomplete")


def _baseline_with_volume_map(baseline, volume_map):
    expected = {"snapshot": dict(baseline["snapshot"])}
    if volume_map:
        expected["snapshot"]["Mounts"] = [
            dict(mount, Source=volume_map.get(mount.get("Source"), mount.get("Source")))
            if mount.get("Type") == "volume" else dict(mount)
            for mount in baseline["snapshot"]["Mounts"]
        ]
    return expected


def compare_snapshot(actual, baseline, volume_map=None):
    """Return field-level differences, including security invariants."""
    snapshot = normalize_snapshot(actual)
    expected_source = baseline["snapshot"] if "snapshot" in baseline else baseline
    if volume_map:
        expected_source = _baseline_with_volume_map({"snapshot": expected_source}, volume_map)["snapshot"]
    expected = normalize_snapshot(expected_source)
    differences = {}
    for field in FIELDS:
        if snapshot[field] != expected[field]:
            differences[field] = {"expected": expected[field], "actual": snapshot[field]}

    if snapshot["Privileged"]:
        differences.setdefault("Privileged", {"expected": False, "actual": True})
    if not snapshot["ReadonlyRootfs"]:
        differences.setdefault("ReadonlyRootfs", {"expected": True, "actual": False})
    if "no-new-privileges" not in snapshot["SecurityOpt"]:
        differences.setdefault("SecurityOpt", {"required": "no-new-privileges",
                                               "actual": snapshot["SecurityOpt"]})
    allowed_caps = set(expected["CapAdd"])
    extra_caps = sorted(set(snapshot["CapAdd"]) - allowed_caps)
    if extra_caps:
        differences.setdefault("CapAdd", {"allowed": sorted(allowed_caps), "extra": extra_caps})
    if snapshot["PidMode"].lower() == "host":
        differences.setdefault("PidMode", {"required_not": "host", "actual": "host"})
    if snapshot["PidsLimit"] <= 0:
        differences.setdefault("PidsLimit", {"required_min": 1, "actual": snapshot["PidsLimit"]})
    docker_mounts = [mount for mount in snapshot["Mounts"]
                     if any(marker in (mount["Source"] + " " + mount["Destination"]).lower()
                            for marker in ("docker.sock", "/var/run/docker"))]
    if docker_mounts:
        differences.setdefault("Mounts", {"forbidden": "docker.sock", "count": len(docker_mounts)})
    return differences


def snapshot_passes(actual, baseline, volume_map=None):
    return not compare_snapshot(actual, baseline, volume_map)


def pass_line():
    return "PASS " + FIXTURE


def _redact_mount_sources(value):
    if isinstance(value, dict):
        return {key: ("<redacted>" if key == "Source" else _redact_mount_sources(item))
                for key, item in value.items()}
    if isinstance(value, list):
        return [_redact_mount_sources(item) for item in value]
    return value


def evidence_document(image_id, baseline_digest, snapshot, differences):
    safe_snapshot = _redact_mount_sources(normalize_snapshot(snapshot))
    return {"fixture": FIXTURE, "image_id": str(image_id),
            "baseline_digest": baseline_digest, "snapshot": safe_snapshot,
            "differences": _redact_mount_sources(differences)}


def _run_args_from_common():
    command = (
        'source "$1"; unset THALA_DOCKER_NETWORK THALA_MEMORY THALA_PIDS_LIMIT; '
        'thala_ctl_run_args; printf "%s\\0" "${THALA_CTL_RUN_ARGS[@]}"'
    )
    env = {"PATH": "/usr/bin:/bin"}
    try:
        result = subprocess.run(["bash", "--noprofile", "--norc", "-c", command,
                                 "m5-sec2", str(COMMON_SH)], env=env,
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=10, check=False)
    except (OSError, subprocess.SubprocessError):
        raise RuntimeError("common.sh run arguments unavailable") from None
    if result.returncode != 0:
        raise RuntimeError("common.sh run arguments unavailable")
    return [part.decode("utf-8", errors="strict") for part in result.stdout.split(b"\0") if part]


def _docker_inspect(container):
    try:
        result = subprocess.run(["docker", "inspect", "--type", "container", container],
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=30, check=False)
    except subprocess.TimeoutExpired:
        raise RuntimeError("docker inspect timed out") from None
    except OSError:
        raise RuntimeError("docker inspect could not start") from None
    if result.returncode != 0:
        raise RuntimeError(f"docker inspect command failed (exit {result.returncode})")
    try:
        rows = json.loads(result.stdout)
        if not isinstance(rows, list) or len(rows) != 1:
            raise ValueError
        data = rows[0]
        image_id = data.get("Image")
        if (not isinstance(image_id, str) or len(image_id) != 71
                or not image_id.startswith("sha256:")
                or any(char not in "0123456789abcdef" for char in image_id[7:])):
            raise ValueError
        return image_id, data
    except (ValueError, TypeError, KeyError):
        raise RuntimeError("docker inspect data invalid") from None


def _start_throwaway(image):
    name = "thala-m5-sec2-" + uuid.uuid4().hex
    run_args = _run_args_from_common()
    # Network isolation is mandatory even if the common function is later extended.
    try:
        result = subprocess.run(["docker", "run", "-d", *run_args, "--name", name,
                                 "--network", "none", "--entrypoint", "sleep", image, "infinity"],
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=120, check=False)
        if result.returncode != 0:
            _remove_throwaway(name)
            raise RuntimeError("temporary container launch failed")
    except (OSError, subprocess.SubprocessError):
        _remove_throwaway(name)
        raise RuntimeError("temporary container launch failed") from None
    return name


def _remove_throwaway(name):
    try:
        result = subprocess.run(["docker", "rm", "-f", name], stdin=subprocess.DEVNULL,
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                timeout=30, check=False)
        return result.returncode == 0
    except (OSError, subprocess.SubprocessError):
        return False


def _self_test():
    data, expected, _ = _load_baseline()
    if not snapshot_passes(expected, data):
        print("FAILED F-SEC2 baseline self-test")
        return 1
    print(pass_line())
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description="F-SEC2 M4 container security snapshot check")
    parser.add_argument("--release", metavar="IMAGE")
    parser.add_argument("--container", metavar="NAME")
    parser.add_argument("--volume-map", action="append", default=[], metavar="CANONICAL=T0_VOLUME",
                        help="explicitly map each canonical volume to the inspected T0 volume")
    parser.add_argument("--host-root", metavar="DIR",
                        help="explicit T0 run host root used to validate bind sources")
    parser.add_argument("--out", metavar="DIR")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)
    if args.self_test:
        return _self_test()
    if not args.release or not args.out:
        parser.error("--release IMAGE and --out DIR are required unless --self-test")

    throwaway = None
    status = 1
    stage = "baseline validation"
    output = f"FAILED F-SEC2 {stage} error"
    try:
        _, baseline, baseline_digest = _load_baseline()
        volume_map = _parse_volume_maps(args.volume_map)
        container = args.container
        run_id = None
        if volume_map:
            run_id = _t0_run_id(volume_map)
            expected_container = f"thala-m5-t0-{run_id}-runtime"
            if _normalize_container_name(container) != expected_container or not args.host_root:
                raise ValueError("T0 container must match the mapped resource run")
        elif args.host_root:
            raise ValueError("T0 host root requires explicit volume mappings")
        elif args.volume_map:
            raise ValueError("invalid T0 volume mapping")
        if container is None:
            stage = "temporary container launch"
            throwaway = _start_throwaway(args.release)
            container = throwaway
        stage = "container inspection"
        image_id, inspect_data = _docker_inspect(container)
        inspected_name = _inspected_container_name(inspect_data)
        inspected_t0 = inspected_name.startswith("thala-m5-t0-")
        selector_name = _normalize_container_name(container) if container is not None else None
        if inspected_t0:
            inspected_run_id = inspected_name[len("thala-m5-t0-"):-len("-runtime")] \
                if inspected_name.endswith("-runtime") else ""
            if (not inspected_run_id or not all(char.isalnum() or char == "-"
                                                for char in inspected_run_id)
                    or inspected_run_id.startswith("-") or inspected_run_id.endswith("-")):
                raise ValueError("invalid inspected T0 runtime identity")
            if not volume_map or not args.host_root:
                raise ValueError("inspected T0 runtime requires all volume mappings and a host root")
            if inspected_run_id != run_id:
                raise ValueError("inspected T0 runtime does not match mapped resource run")
            if selector_name and selector_name.startswith("thala-m5-t0-") \
                    and selector_name != inspected_name:
                raise ValueError("T0 selector does not match inspected runtime")
            _validate_t0_raw_mounts(inspect_data, args.host_root, run_id, volume_map,
                                    {"snapshot": dict(baseline)})
        elif volume_map:
            raise ValueError("T0 mappings resolved to a non-T0 container")
        snapshot = normalize_snapshot(inspect_data)
        comparison_baseline = {"snapshot": dict(baseline)}
        if throwaway is not None:
            # The disposable image probe has no runtime data/config mounts.
            comparison_baseline["snapshot"]["Mounts"] = []
        stage = "snapshot comparison"
        differences = compare_snapshot(snapshot, comparison_baseline, volume_map)
        document = evidence_document(image_id, baseline_digest, snapshot, differences)
        stage = "evidence write"
        out_dir = Path(args.out)
        out_dir.mkdir(parents=True, exist_ok=True)
        image_short = image_id.removeprefix("sha256:")[:12]
        evidence_path = out_dir / f"f-sec2-{image_short}.json"
        evidence_path.write_text(json.dumps(document, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        if differences:
            output = "FAILED F-SEC2 snapshot differences: " + ", ".join(sorted(differences))
        else:
            status = 0
            output = pass_line()
    except RuntimeError as error:
        output = f"FAILED F-SEC2 {stage} error: {error}"
    except (OSError, ValueError, KeyError, TypeError):
        output = f"FAILED F-SEC2 {stage} error"
    finally:
        if throwaway is not None and not _remove_throwaway(throwaway):
            status = 1
            output = "FAILED F-SEC2 temporary container cleanup failed"
    print(output)
    return status


if __name__ == "__main__":
    sys.exit(main())
