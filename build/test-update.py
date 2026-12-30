"""Offline tests for both native Linux update paths, also on non-Linux builders."""
import hashlib
import io
import json
import runpy
import subprocess
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'host'))
import updates


class ReleaseTests(unittest.TestCase):
    arch = 'arm64'

    def setUp(self):
        self.other = 'amd64' if self.arch == 'arm64' else 'arm64'
        patcher = patch.object(updates, 'ARCH', self.arch)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.body = b'example deb'
        self.asset = dict(name=f'mini-remote_0.10.0_{self.arch}.deb', size=len(self.body),
                          digest='sha256:' + hashlib.sha256(self.body).hexdigest())
        self.metadata = dict(tag_name='v0.10.0', draft=False, prerelease=False, assets=[self.asset])
        self.fields = f'Package: mini-remote\nArchitecture: {self.arch}\nVersion: 0.10.0\n'
        self.cancel = threading.Event()
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.directory = Path(temp.name)

    def check(self, **overrides):
        response = io.BytesIO(json.dumps(dict(self.metadata, **overrides)).encode())
        with patch.object(updates, 'CURRENT', '0.9.0'), patch.object(updates, 'fetch', return_value=response):
            return updates.check()

    def test_stable_only(self):
        self.assertIsNone(self.check(tag_name='v0.9.0'))
        self.assertIsNone(self.check(tag_name='v0.8.9'))
        self.assertEqual(self.check().version, '0.10.0')
        for bad in ({'draft': True}, {'prerelease': True}, {'tag_name': 'v0.10.0-rc1'},
                    {'tag_name': 'v0.10.0/../../bin'}, {'assets': []},
                    {'assets': [dict(self.asset, digest='invalid')]},
                    {'assets': [dict(self.asset, size=updates.MAX_SIZE + 1)]}):
            with self.assertRaises(ValueError):
                self.check(**bad)

    def test_redirects(self):
        for url in ('http://github.com', 'https://github.com.example.org', 'file:///tmp/example'):
            with self.assertRaises(ValueError):
                updates.GitHubRedirect().redirect_request(None, None, 302, '', {}, url)

    def test_select_native_architecture_only(self):
        other = dict(self.asset, name=self.asset['name'].replace(self.arch, self.other), size=123)
        self.assertEqual(self.check(assets=[other, self.asset]).size, len(self.body))
        for assets in ([other], [self.asset, self.asset]):
            with self.assertRaises(ValueError):
                self.check(assets=assets)
        with patch.object(updates, 'ARCH', None), self.assertRaises(ValueError):
            self.check()

    def download(self, body, fields):
        release = self.check()
        with patch.object(updates, 'fetch', return_value=io.BytesIO(body)) as fetch, \
             patch.object(updates.subprocess, 'check_output', return_value=fields):
            path = updates.download(release, self.directory, self.cancel)
            fetch.assert_called_once_with(
                f'https://github.com/whoarei/mini-remote/releases/download/v0.10.0/mini-remote_0.10.0_{self.arch}.deb')
            return path

    def test_download(self):
        path = self.download(self.body, self.fields)
        self.assertEqual(path.name, self.asset['name'])
        self.assertEqual(path.read_bytes(), self.body)

    def test_invalid_package_never_published(self):
        for body in (self.body[:-1], self.body + b'!', b'!' + self.body[1:]):
            with self.assertRaises(ValueError):
                self.download(body, self.fields)
        for field in (self.arch, '0.10.0', 'mini-remote'):
            with self.assertRaises(ValueError):
                self.download(self.body, self.fields.replace(field, 'wrong'))
        self.cancel.set()
        self.assertIsNone(self.download(self.body, self.fields))
        self.assertEqual(list(self.directory.iterdir()), [])

    def test_recovery_tag_must_match_running_version(self):
        for current in ('0.9.0', '0.10.0'):
            with patch.object(updates, 'CURRENT', current), patch.object(
                    updates, 'fetch', return_value=io.BytesIO(json.dumps(self.metadata).encode())) as fetch:
                if current == '0.9.0':
                    with self.assertRaises(ValueError):
                        updates.check(rollback=True)
                else:
                    self.assertEqual(updates.check(rollback=True).version, current)
                self.assertTrue(fetch.call_args.args[0].endswith('/tags/v' + current))

    def helper(self):
        cpu = 'aarch64' if self.arch == 'arm64' else 'x86_64'
        with patch('platform.machine', return_value=cpu):
            return runpy.run_path(str(Path(updates.__file__).with_name('install-update')))['transaction'].__globals__

    def test_staging_rejects_truncation_substitutions_and_wrong_architecture(self):
        stage = self.helper()['stage']
        release = self.check()
        with patch.object(subprocess, 'check_output', return_value=self.fields) as fields:
            for i, body in enumerate([b'wrong', b'X' * len(self.body), self.body, self.body]):
                if i == 2:
                    fields.return_value = self.fields.replace(self.arch, self.other)
                if i == 3:
                    fields.return_value = self.fields
                    stage(self.directory/'good', release.version, release.sha256, release.size, io.BytesIO(body))
                else:
                    with self.assertRaises(ValueError):
                        stage(self.directory/str(i), release.version, release.sha256, release.size, io.BytesIO(body))

    @unittest.skipUnless(sys.platform.startswith('linux'), 'requires Linux pipes and fcntl')
    def test_worker_requires_explicit_commit_and_unchanged_baseline(self):
        from unittest.mock import Mock
        import os
        h = self.helper()
        args = ['0.10.0', hashlib.sha256(self.body).hexdigest(), str(len(self.body)),
                '0.9.0', hashlib.sha256(b'old').hexdigest(), '3']
        real_temp = tempfile.TemporaryDirectory
        for command, valid in [(b'', True), (b'INSTALL\n', False), (b'INSTALL\n', True)]:
            apply = Mock(return_value=0)
            r, w = os.pipe()
            os.write(w, self.body + b'old' + command)
            os.close(w)
            with os.fdopen(r, 'rb', buffering=0) as source, \
                    patch.dict(h, {'installed': Mock(side_effect=[True, valid]), 'active': Mock(return_value=False),
                                   'open': lambda *_: (self.directory/'lock').open('a'), 'apply': apply}), \
                    patch.object(tempfile, 'TemporaryDirectory', side_effect=lambda **_: real_temp()), \
                    patch.object(subprocess, 'check_output', side_effect=[self.fields, self.fields.replace('0.10.0', '0.9.0')]), \
                    patch.object(subprocess, 'run') as run, patch('builtins.print') as log:
                if valid:
                    self.assertEqual(h['transaction'](args, source), 0 if command else 2)
                else:
                    with self.assertRaises(ValueError):
                        h['transaction'](args, source)
                log.assert_called_once_with('READY', flush=True)
                self.assertIn('--simulate', run.call_args.args[0])
                self.assertIn('--no-remove', run.call_args.args[0])
                self.assertEqual(apply.called, bool(valid and command))

    def test_recovery_after_broken_service_or_partial_install(self):
        from unittest.mock import Mock
        h = self.helper()
        for failure in (None, subprocess.CalledProcessError(1, 'apt')):
            apt = Mock(side_effect=[failure, None])
            healthy = Mock(side_effect=[True] if failure else [False, True])
            with patch.dict(h, {'apt': apt, 'healthy': healthy}), \
                    patch.object(subprocess, 'check_output', return_value='0.10.0'):
                self.assertEqual(h['apply']('new', 'old', '0.10.0', '0.9.0', True), 3)
                apt.assert_called_with('old', '--allow-downgrades', '--reinstall')
                healthy.assert_called_with('0.9.0', True)

    def test_dpkg_must_confirm_exact_version(self):
        h = self.helper()
        (self.directory/'VERSION').write_text('0.10.0', encoding='ascii')
        with patch.dict(h, {'APP': self.directory}), patch.object(subprocess, 'check_output') as status:
            expected = f'install ok installed 0.10.0 {self.arch}'
            for value in (f'install ok unpacked 0.10.0 {self.arch}', f'install ok installed 0.9.0 {self.arch}',
                          f'install ok installed 0.10.0 {self.other}', expected):
                status.return_value = value
                self.assertEqual(h['installed']('0.10.0'), value == expected)

    def test_software_capture_needs_no_privileged_socket(self):
        from unittest.mock import Mock
        h = self.helper()
        with patch.dict(h, {'APP': self.directory, 'installed': Mock(return_value=True),
                            'active': Mock(return_value=False)}), patch.object(h['time'], 'sleep'):
            self.assertFalse(h['healthy']('0.10.0', False))
            (self.directory/'x11_capture.py').touch()
            self.assertTrue(h['healthy']('0.10.0', False))
            self.assertFalse(h['healthy']('0.10.0', True))
            if self.arch == 'arm64':
                h['active'].return_value = True
                with patch.object(Path, 'is_socket', return_value=False):
                    self.assertFalse(h['healthy']('0.10.0', False))


class Amd64ReleaseTests(ReleaseTests):
    arch = 'amd64'


if __name__ == '__main__':
    unittest.main()
