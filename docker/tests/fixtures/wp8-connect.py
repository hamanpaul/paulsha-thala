"""A descendant of the fake job proves network access on both sides of the gate."""

import json
import os
import pathlib
import socket
import time

configuration = pathlib.Path("/etc/thala")
gateway = (configuration / "wp8-gateway").read_text().strip()
log = pathlib.Path(os.environ["HOME"]) / "wp8-connections.jsonl"
for phase in ("before", "after"):
    deadline = time.monotonic() + 120
    while True:
        if time.monotonic() >= deadline:
            raise SystemExit(f"job did not connect during {phase}")
        if (configuration / "wp8-phase").read_text().strip() != phase:
            time.sleep(0.05)
            continue
        try:
            with socket.create_connection((gateway, 2375), timeout=0.5):
                pass
        except OSError:
            time.sleep(0.05)
            continue
        with log.open("a") as stream:
            stream.write(json.dumps({"phase": phase, "uid": os.getuid(), "pid": os.getpid()}) + "\n")
        break
