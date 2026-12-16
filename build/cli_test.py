"""Exercise the actual CLI while the isolated GTK test pumps its main loop."""
import json
import os
import subprocess


def attach(module, app, wait):
    app.cli = module['cli_server'].Server(app)

    def cli(*args, secret=None, expected=0):
        child = subprocess.Popen([os.environ['LAB_CLI'], '--json', *args], stdin=subprocess.PIPE,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if secret is not None:
            child.stdin.write(secret+'\n')
        child.stdin.close()
        wait(lambda: child.poll() is not None)
        output = child.stdout.read()
        assert not child.stderr.read()
        assert not secret or secret not in output
        assert child.returncode == expected, (args, child.returncode, output)
        return json.loads(output)

    return cli
