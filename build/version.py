"""Synchronise packaging inputs from the workspace; use without --write as a CI gate."""
from pathlib import Path
import argparse
import json
import re
import tomllib

ROOT = Path(__file__).resolve().parents[1]


def android_code(version):
    if not re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", version):
        raise ValueError("Expected stable X.Y.Z")
    major, minor, patch = map(int, version.split("."))
    code = major * 1_000_000 + minor * 1000 + patch
    if minor >= 1000 or patch >= 1000 or not 1 <= code <= 2_100_000_000:
        raise ValueError("Android version out of range")
    return code


def product_version():
    return tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]


def check(write=False):
    version = product_version()
    android_code(version)
    for path, pattern in [
        ("client/tauri.conf.json", r'("version"\s*:\s*")[^"]+'),
        ("build/deb/control", r"^(Version: ).+$"),
    ]:
        file = ROOT / path
        old = file.read_text(encoding="utf-8")
        text, count = re.subn(pattern, lambda m: m[1] + version, old, flags=re.M)
        if count != 1:
            raise ValueError(f"Invalid version field in {path}")
        if text != old:
            if not write:
                raise ValueError(f"Run python build/version.py --write to update {path}")
            file.write_text(text, encoding="utf-8", newline="\n")
    assert json.loads((ROOT / "client/tauri.conf.json").read_text(encoding="utf-8"))["version"] == version
    return version


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--write", action="store_true")
    print(check(parser.parse_args().write))
