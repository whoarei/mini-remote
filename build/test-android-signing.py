"""Exercise the actual APK signing path with a disposable local certificate only."""
import base64
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
from android_release import sign, verify
from version import check

unsigned = Path("android/app/build/outputs/apk/release/app-release-unsigned.apk")
version = check()
with tempfile.TemporaryDirectory() as tmp:
    tmp = Path(tmp)
    key = tmp / "test.p12"
    os.environ["ANDROID_KEYSTORE_PASSWORD"] = secrets.token_hex(20)
    os.environ.pop("ANDROID_KEY_PASSWORD", None)
    os.environ["ANDROID_KEY_ALIAS"] = "test"
    subprocess.run(["keytool", "-genkeypair", "-keystore", key, "-storetype", "PKCS12",
                    "-storepass:env", "ANDROID_KEYSTORE_PASSWORD", "-alias", "test",
                    "-keyalg", "RSA", "-validity", "10", "-dname", "CN=Disposable test"], check=True)
    os.environ["ANDROID_KEYSTORE_BASE64"] = base64.b64encode(key.read_bytes()).decode()
    sign(unsigned, tmp, version, None, "")
    pin = (tmp / "ANDROID-CERT-SHA256.txt").read_text().strip()
    apk = tmp / f"mini-remote-android-{version}.apk"
    verify(apk, version, pin)
    try:
        verify(apk, version, "0"*64)
    except SystemExit as error:
        assert "certificate mismatch" in str(error)
    else:
        raise AssertionError("Incorrect signing certificate accepted")
    print("Three-secret signing and wrong-certificate rejection OK")
