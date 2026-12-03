"""Produce stop counterexamples with the production sealer and a real source process."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys

helper, raw, mode = sys.argv[1:]
spec = importlib.util.spec_from_file_location('capture', helper)
capture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(capture)
raw = Path(raw)
receipt_path = Path(str(raw) + '.integrity.json')
data = json.loads(receipt_path.read_text())
end = data['ended_unix_ms']
source = subprocess.Popen(['sleep', '30'])
try:
    data['boot_id'] = Path('/proc/sys/kernel/random/boot_id').read_text().strip()
    data['processes'] = [[source.pid, capture.process_start(source.pid)]]
    data['ended_unix_ms'] = None
    data.pop('events_sha256', None)
    data['checked_unix_ms'] = end - 1000
    receipt_path.write_text(json.dumps(data))
    # The source is live at the last check, then is forcibly terminated or ends before sealing.
    capture.time.time_ns = lambda: (end - 1000) * 1_000_000
    assert capture.receipt('check', raw, [data['container_id'], data['container_ip']])
    if mode == 'kill':
        source.kill()
    else:
        source.terminate()
        for name in ('conntrack', 'docker0'):
            Path(str(raw) + f'.{name}.drained').write_text('complete\n')
    source.wait()
    capture.time.time_ns = lambda: end * 1_000_000
    capture.receipt('seal', raw, [data['container_id'], data['container_ip']])
finally:
    if source.poll() is None:
        source.kill()
        source.wait()
