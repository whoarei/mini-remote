"""Isolated smoke worker. Send the generated password over the SSH pipe."""
import json
import secrets
import subprocess
import sys

binary = '/usr/lib/mini-remote/mini-host'
password = secrets.token_urlsafe(24)


def helper(flag, value=None):
    return json.loads(subprocess.check_output([binary, flag], input=json.dumps(value), text=True))


policy = dict(keys=helper('--keys'), password=helper('--password', password))
with subprocess.Popen([binary, sys.argv[1], '--access'], stdin=subprocess.PIPE,
                      stdout=subprocess.PIPE, text=True, bufsize=1) as worker:
    worker.stdin.write(json.dumps(policy) + '\n')
    for line in worker.stdout:
        if line.strip() == 'READY':
            print('READY', password, flush=True)
        else:
            print(line, end='', flush=True)
    sys.exit(worker.wait())
