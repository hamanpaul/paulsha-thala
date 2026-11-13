#!/usr/bin/python3 -I
"""T0 fake JEV transport; bound read-only at curl's formal lookup path.

No sockets, credentials in output, or direct store writes. The daemon still
constructs outbound records, runs curl at judgment UID, parses replies and
records provider calls/results through its normal worker.
"""
import json
import os
from pathlib import Path
import sys


def main():
    args = sys.argv[1:]
    if not args or os.getuid() != 23013 or args[-1] != "https://api.typesafe.ai/v1/systemone":
        return 2
    if args[args.index("--proxy") + 1] != "http://127.0.0.1:39443":
        return 2
    # Consume the stdin header privately, just as curl -K - does.
    sys.stdin.buffer.read()
    source = Path(args[args.index("--data-binary") + 1].removeprefix("@"))
    if source.parent != Path("/run/thala/judgment"):
        return 2
    request = json.loads(source.read_text())
    if not request.get("questions") or request.get("model") != "jev-latest":
        return 2
    # Exercise the formal provider-unavailable path. An Answer requires a real
    # passed CONNECT proxy event; never forge that event in an offline fixture.
    sys.stdout.write(json.dumps({"error": "T0 offline fake JEV unavailable"}))
    sys.stdout.write("\n- 0 503")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
