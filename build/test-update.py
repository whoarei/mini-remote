"""Offline tests for ARM64 release discovery and download. Run with Python 3."""
import hashlib
import io
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'host'))
import updates


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.body = b'example deb'
        self.asset = dict(name='mini-remote_0.10.0_arm64.deb', size=len(self.body),
                          digest='sha256:' + hashlib.sha256(self.body).hexdigest())
        self.metadata = dict(tag_name='v0.10.0', draft=False, prerelease=False, assets=[self.asset])
        self.fields = 'Package: mini-remote\nArchitecture: arm64\nVersion: 0.10.0\n'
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

    def download(self, body, fields):
        release = self.check()
        with patch.object(updates, 'fetch', return_value=io.BytesIO(body)) as fetch, \
             patch.object(updates.subprocess, 'check_output', return_value=fields):
            path = updates.download(release, self.directory, self.cancel)
            fetch.assert_called_once_with(
                'https://github.com/whoarei/mini-remote/releases/download/v0.10.0/mini-remote_0.10.0_arm64.deb')
            return path

    def test_download(self):
        path = self.download(self.body, self.fields)
        self.assertEqual(path.name, self.asset['name'])
        self.assertEqual(path.read_bytes(), self.body)

    def test_invalid_package_never_published(self):
        for body in (self.body[:-1], self.body + b'!', b'!' + self.body[1:]):
            with self.assertRaises(ValueError):
                self.download(body, self.fields)
        for field in ('arm64', '0.10.0', 'mini-remote'):
            with self.assertRaises(ValueError):
                self.download(self.body, self.fields.replace(field, 'wrong'))
        self.cancel.set()
        self.assertIsNone(self.download(self.body, self.fields))
        self.assertEqual(list(self.directory.iterdir()), [])


if __name__ == '__main__':
    unittest.main()
