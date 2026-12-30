"""Checks and user-confirmed installation of the matching native DEB."""
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import platform
import user_store
import re
import subprocess
import tempfile
import time
from urllib.parse import urlsplit
from urllib.request import build_opener, HTTPRedirectHandler, Request


REPOSITORY = 'whoarei/mini-remote'
LATEST = f'https://api.github.com/repos/{REPOSITORY}/releases/latest'
MAX_SIZE = 128 * 1024 * 1024
ARCH = {'aarch64': 'arm64', 'x86_64': 'amd64'}.get(platform.machine())


def filename(version):
    if ARCH is None:
        raise ValueError('Unsupported DEB architecture')
    version_number(version)
    return f'mini-remote_{version}_{ARCH}.deb'


def running_version():
    here = Path(__file__).resolve().parent
    try:
        return (here / 'VERSION').read_text(encoding='ascii').strip()
    except FileNotFoundError:  # Running from a source checkout.
        control = (here.parent / 'build/deb/control').read_text(encoding='utf-8')
        return next(line.split()[1] for line in control.splitlines() if line.startswith('Version:'))


CURRENT = running_version()
WEEK = 7 * 24 * 60 * 60


def read_check(path):
    try:
        data = json.loads(user_store.read(path))
        if data['current'] == CURRENT and type(data['checked']) is int:
            latest = data['latest']
            if not latest or version_number(latest) > version_number(CURRENT):
                return data['checked'], latest
    except (OSError, ValueError, KeyError, TypeError):
        pass
    return 0, None


class GitHubRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        url = urlsplit(newurl)
        if url.scheme != 'https' or url.netloc not in (
                'github.com', 'release-assets.githubusercontent.com', 'objects.githubusercontent.com'):
            raise ValueError('Unexpected redirect')
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def fetch(url):
    request = Request(url, headers={'User-Agent': f'mini-remote/{CURRENT}'})
    return build_opener(GitHubRedirect()).open(request, timeout=15)


def version_number(value):
    if not re.fullmatch(r'(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}', value):
        raise ValueError('Invalid version')
    return tuple(map(int, value.split('.')))


@dataclass(frozen=True)
class Release:
    version: str
    size: int
    sha256: str

    @property
    def filename(self):
        return filename(self.version)


def check(rollback=False):
    url = f'https://api.github.com/repos/{REPOSITORY}/releases/tags/v{CURRENT}' if rollback else LATEST
    with fetch(url) as response:
        data = json.loads(response.read(1024 * 1024))
    tag = data['tag_name']
    if data['draft'] or data['prerelease'] or not tag.startswith('v'):
        raise ValueError('Not a stable release')
    version = tag[1:]
    if rollback:
        if version != CURRENT:
            raise ValueError('Incorrect recovery release')
    elif version_number(version) <= version_number(CURRENT):
        return None
    asset, = [a for a in data['assets'] if a['name'] == filename(version)]
    size = asset['size']
    digest = re.fullmatch(r'sha256:([a-f0-9]{64})', asset['digest'])
    if not digest or type(size) is not int or not 0 < size <= MAX_SIZE:
        raise ValueError('Invalid asset metadata')
    return Release(version, size, digest.group(1))


def download(release, directory, cancelled):
    # Keep unverified bytes private and never launch a URL supplied by release notes.
    url = f'https://github.com/{REPOSITORY}/releases/download/v{release.version}/{release.filename}'
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    digest = hashlib.sha256()
    deadline = time.monotonic() + 180
    with tempfile.TemporaryDirectory(dir=directory) as tmp:
        path = Path(tmp) / release.filename
        with path.open('xb') as output, fetch(url) as response:
            remaining = release.size
            while not cancelled.is_set():
                if time.monotonic() > deadline:
                    raise TimeoutError()
                chunk = response.read(min(65536, remaining + 1))
                if not chunk:
                    break
                remaining -= len(chunk)
                if remaining < 0:
                    raise ValueError('Oversized package')
                output.write(chunk)
                digest.update(chunk)
        if cancelled.is_set():
            return None
        if remaining or digest.hexdigest() != release.sha256:
            raise ValueError('Checksum mismatch')
        fields = subprocess.check_output(
            ['/usr/bin/dpkg-deb', '-f', path, 'Package', 'Version', 'Architecture'],
            timeout=10, text=True, stderr=subprocess.DEVNULL)
        if set(fields.splitlines()) != {'Package: mini-remote', f'Version: {release.version}',
                                       f'Architecture: {ARCH}'}:
            raise ValueError('Unexpected package')
        return path.replace(directory / release.filename)
