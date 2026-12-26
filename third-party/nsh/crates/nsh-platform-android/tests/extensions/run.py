#!/usr/bin/env python3
"""Build and run the extensions regression (an APK's app and the signed extension it ships) against the local dev runtime."""
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import zipfile
import zlib

ROOT = Path(__file__).resolve().parents[4]
SDK = Path(os.environ.get("ANDROID_HOME") or os.environ["ANDROID_SDK_ROOT"])
TOOLS = sorted((SDK / "build-tools").iterdir())[-1]
OUT = ROOT / ".nsh" / "android-extensions"
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
RUNTIME = TARGET / "android" / "debug-dev"
JAVA = Path(os.environ["JAVA_HOME"]) / "bin" if "JAVA_HOME" in os.environ else None


def run(*args, **kwargs):
    return subprocess.run([str(arg) for arg in args], check=True, **kwargs)


def jdk(name):
    return JAVA / name if JAVA else name


OUT.mkdir(parents=True, exist_ok=True)
(OUT / "classes").mkdir(exist_ok=True)
(OUT / "dex").mkdir(exist_ok=True)
android_jar = SDK / "platforms" / "android-35" / "android.jar"
source = Path(__file__).resolve().parent.parent / "java" / "com" / "longbridge" / "nsh" / "ExtensionsRegression.java"
nsh = TARGET / "debug" / "nsh"
app_id = "com.longbridge.nsh.extensionchecks"
run(nsh, "build", Path(__file__).with_name("App.tsx"), "--out", OUT / "app")
# The extension, signed by a key the app's root certifies.
keys = OUT / "keys"
shutil.rmtree(keys, ignore_errors=True)
for key in ("root", "release"):
    run(nsh, "keygen", keys / key)
run(nsh, "certify", "--root", keys / "root.secret", "--key", keys / "release.pub", "--apps", app_id + ".*", "-o", keys / "release.cert")
def publish(entry, package):
    run(nsh, "publish", entry, "--extension", "--host", app_id, "--api", "1.0",
        "--key", keys / "release.secret", "--cert", keys / "release.cert", "-o", OUT / package)


def png(size):
    """A `size` px square."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = (b"\0" + b"\x30\x80\xe0" * size) * size
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


extensions = Path(__file__).parent
publish(extensions / "tools" / "Tools.tsx", "tools.nshpkg")
# Two builds of one extension, whose pictures of one name differ in size.
for build, size in ((1, 64), (2, 32)):
    later = OUT / f"later-{build}"
    later.mkdir(exist_ok=True)
    shutil.copy(extensions / "later" / "Later.tsx", later)
    config = json.loads((extensions / "later" / "nsh.json").read_text())
    (later / "nsh.json").write_text(json.dumps(config | {"version": f"1.0.{build}", "build": build}))
    (later / "picture.png").write_bytes(png(size))
    publish(later / "Later.tsx", f"later-{build}.nshpkg")
# What `nsh package` writes for `"extensions"` in nsh.json.
updater = {"id": app_id, "version": "1.0.0", "build": 1,
           "extensions": {"api": "1.0", "roots": [(keys / "root.pub").read_text().strip()]}}
run(jdk("javac"), "--release", "17", "-encoding", "UTF-8", "-cp", os.pathsep.join(map(str, [android_jar, RUNTIME / "classes.jar"])), "-d", OUT / "classes", source)
run(jdk("jar"), "cf", OUT / "tests.jar", "-C", OUT / "classes", ".")
run(TOOLS / "d8", "--min-api", "26", "--lib", android_jar, "--output", OUT / "dex", RUNTIME / "classes.jar", OUT / "tests.jar")
run(TOOLS / "aapt2", "link", "-I", android_jar, "--manifest", Path(__file__).with_name("AndroidManifest.xml"), "-o", OUT / "unsigned.apk")
with zipfile.ZipFile(OUT / "unsigned.apk", "a", compression=zipfile.ZIP_DEFLATED, compresslevel=1) as apk:
    apk.write(OUT / "dex" / "classes.dex", "classes.dex")
    for name in ("bundle.nshc", "capabilities.json"):
        apk.write(OUT / "app" / name, "assets/nsh/" + name)
    apk.writestr("assets/nsh/app.json", json.dumps({"id": app_id}))
    apk.writestr("assets/nsh/assets/nsh-updater.json", json.dumps(updater))
    # One the launcher installs, and two the app installs while it runs.
    apk.write(OUT / "tools.nshpkg", "assets/nsh/assets/extensions/tools.nshpkg")
    for name in ("later-1.nshpkg", "later-2.nshpkg"):
        apk.write(OUT / name, "assets/nsh/assets/" + name)
    for library in (RUNTIME / "lib").glob("*/libnsh.so"):
        apk.write(library, "lib/" + library.relative_to(RUNTIME / "lib").as_posix())
key = OUT / "debug.jks"
if not key.exists():
    run(jdk("keytool"), "-genkeypair", "-keystore", key, "-storepass", "android", "-keypass", "android", "-alias", "androiddebugkey", "-dname", "CN=Android Debug,O=Android,C=US", "-keyalg", "RSA", "-keysize", "2048", "-validity", "3650")
run(TOOLS / "zipalign", "-f", "4", OUT / "unsigned.apk", OUT / "aligned.apk")
run(TOOLS / "apksigner", "sign", "--ks", key, "--ks-pass", "pass:android", "--key-pass", "pass:android", "--out", OUT / "test.apk", OUT / "aligned.apk")
adb = [SDK / "platform-tools" / "adb"]
if os.environ.get("ANDROID_SERIAL"):
    adb += ["-s", os.environ["ANDROID_SERIAL"]]
run(*adb, "install", "-r", "-t", OUT / "test.apk")
try:
    result = run(*adb, "shell", "am", "instrument", "-w", "-r", "com.longbridge.nsh.extensionchecks/com.longbridge.nsh.ExtensionsRegression", capture_output=True, text=True)
finally:
    run(*adb, "uninstall", "com.longbridge.nsh.extensionchecks")
print(result.stdout)
if "ExtensionsRegression: PASS" not in result.stdout or "INSTRUMENTATION_CODE: -1" not in result.stdout:
    raise SystemExit("Extensions regression failed")
