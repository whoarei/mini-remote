"""Only mini-core opens the database. Keep 0.20 mirrors for downgrade."""
import json
import subprocess
from pathlib import Path

HOST = Path(__file__).resolve().with_name('mini-host')


def request(op, **fields):
    output = subprocess.check_output([HOST, '--storage'],
        input=json.dumps(dict(op=op, **fields)).encode() + b'\n',
        timeout=60, stderr=subprocess.DEVNULL)
    return json.loads(output)


def optional(op, **fields):
    try:
        return request(op, **fields)
    except (ValueError, OSError, subprocess.SubprocessError):
        return None


def read(path):
    value = optional('read', key=path.name)
    if value is None:
        return path.read_text()
    return json.dumps(value) if path.suffix == '.json' else value


def mirror(path):
    optional('mirror', key=path.name)
