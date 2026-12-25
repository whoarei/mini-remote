"""Check, sign or verify the GitHub APK. No Gradle process receives the signing secrets."""
import argparse
import base64
import hashlib
import os
from pathlib import Path
import re
import subprocess
import tempfile
from zipfile import ZipFile

from version import android_code, check


def require(ok, reason):
    if not ok:
        raise SystemExit(reason)


def sdk(tool, *args):
    ext = (".bat" if tool == "apksigner" else ".exe") if os.name == "nt" else ""
    program = Path(os.environ["ANDROID_HOME"]) / "build-tools" / "36.0.0" / (tool + ext)
    return subprocess.check_output([str(program), *map(str, args)], encoding="utf-8", errors="replace")


def inspect(path, version):
    info = sdk("aapt", "dump", "badging", path)
    expected = f"package: name='org.miniremote' versionCode='{android_code(version)}' versionName='{version}'"
    require(info.startswith(expected), "Unexpected Android package name or version")
    require("application-debuggable" not in info, "Refusing debuggable APK")
    require("sdkVersion:'29'" in info and "targetSdkVersion:'36'" in info, "Unexpected SDK")
    require("android.permission.REQUEST_INSTALL_PACKAGES" in info, "Missing installer permission")
    sdk("zipalign", "-c", "-P", "16", "4", path)
    with ZipFile(path) as apk:
        names = apk.namelist()
        require(len(names) == len(set(names)), "Duplicate APK entries")
        libs = sorted(n for n in names if n.endswith("/libmini.so"))
        require(libs == ["lib/arm64-v8a/libmini.so", "lib/x86_64/libmini.so"], "Both ABIs required")
        for name in libs:
            lib = apk.read(name)
            require(b"fixture.rs" not in lib and b"fixture_error" not in lib, "Lab build detected")
            for symbol in (b"init", b"call", b"poll"):
                require(b"Java_org_miniremote_Native_" + symbol in lib, "Missing JNI export")
    print(f"org.miniremote {version} ({android_code(version)}), arm64-v8a + x86_64, zipalign OK")


def verify(path, version, expected_cert):
    require(path.name == f"mini-remote-android-{version}.apk", "Incorrect APK file name")
    inspect(path, version)
    result = sdk("apksigner", "verify", "--verbose", "--print-certs", path)
    matches = re.findall(r"^Signer #\d+ certificate SHA-256 digest: ([a-fA-F0-9]{64})\s*$", result, re.M)
    require(len(matches) == 1 and "CN=Android Debug" not in result, "Invalid release signer")
    require("Verified using v2 scheme (APK Signature Scheme v2): true" in result or
            "Verified using v3 scheme (APK Signature Scheme v3): true" in result, "Missing modern signature")
    cert = matches[0].upper()
    if expected_cert:
        require(cert == expected_cert.replace(":", "").strip().upper(), "Signing certificate mismatch")
    print("Certificate SHA-256", cert)
    print("APK SHA-256", hashlib.sha256(path.read_bytes()).hexdigest())
    return cert


def sign(unsigned, dest, version, local_key, expected_cert):
    inspect(unsigned, version)
    alias = os.environ["ANDROID_KEY_ALIAS"]
    require(re.fullmatch(r"[\w.-]{1,128}", alias), "Invalid key alias")
    require(os.environ.get("ANDROID_KEYSTORE_PASSWORD"), "Missing store password")
    if not os.environ.get("ANDROID_KEY_PASSWORD"):
        os.environ["ANDROID_KEY_PASSWORD"] = os.environ["ANDROID_KEYSTORE_PASSWORD"]
    dest.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory() as temp:
        if local_key:
            keystore = local_key
        else:
            keystore = Path(temp) / "signing.store"
            raw = "".join(os.environ.pop("ANDROID_KEYSTORE_BASE64").split())
            keystore.write_bytes(base64.b64decode(raw, validate=True))
        signed = Path(temp) / f"mini-remote-android-{version}.apk"
        sdk("apksigner", "sign", "--ks", keystore, "--ks-key-alias", alias,
            "--ks-pass", "env:ANDROID_KEYSTORE_PASSWORD", "--key-pass", "env:ANDROID_KEY_PASSWORD",
            "--v4-signing-enabled", "false", "--out", signed, unsigned)
        cert = verify(signed, version, expected_cert)
        (dest / signed.name).write_bytes(signed.read_bytes())
        (dest / "ANDROID-CERT-SHA256.txt").write_text(cert + "\n", encoding="ascii", newline="\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["inspect", "sign", "verify"])
    parser.add_argument("apk", type=Path)
    parser.add_argument("--out", type=Path, default=Path("dist"))
    parser.add_argument("--keystore", type=Path)
    args = parser.parse_args()
    version = check()
    pin = os.environ.get("ANDROID_CERT_SHA256", "")
    if args.action == "inspect":
        inspect(args.apk, version)
    elif args.action == "sign":
        sign(args.apk, args.out, version, args.keystore, pin)
    else:
        verify(args.apk, version, pin)
