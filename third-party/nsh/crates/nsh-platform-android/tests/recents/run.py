#!/usr/bin/env python3
"""Build and run the check that Android bringing the app back does not report a notification press or a link again, against the local dev runtime.

AppActivity and DevActivity are started by a press or a link, killed in the background and opened again, as from the
launcher or Recents, or finished and opened again from Recents. This needs the process to end, so it drives the
activities over adb rather than from an instrumentation.
"""
import os
from pathlib import Path
import re
import subprocess
import time
import zipfile

ROOT = Path(__file__).resolve().parents[4]
SDK = Path(os.environ.get("ANDROID_HOME") or os.environ["ANDROID_SDK_ROOT"])
TOOLS = sorted((SDK / "build-tools").iterdir())[-1]
OUT = ROOT / ".nsh" / "android-recents"
RUNTIME = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "android" / "debug-dev"
JAVA = Path(os.environ["JAVA_HOME"]) / "bin" if "JAVA_HOME" in os.environ else None


def run(*args, **kwargs):
    return subprocess.run([str(arg) for arg in args], check=True, **kwargs)


def jdk(name):
    return JAVA / name if JAVA else name


OUT.mkdir(parents=True, exist_ok=True)
(OUT / "classes").mkdir(exist_ok=True)
(OUT / "dex").mkdir(exist_ok=True)
android_jar = SDK / "platforms" / "android-35" / "android.jar"
source = Path(__file__).resolve().parent.parent / "java" / "com" / "longbridge" / "nsh" / "RecentsProbe.java"
run(jdk("javac"), "--release", "17", "-encoding", "UTF-8", "-cp", os.pathsep.join(map(str, [android_jar, RUNTIME / "classes.jar"])), "-d", OUT / "classes", source)
run(jdk("jar"), "cf", OUT / "tests.jar", "-C", OUT / "classes", ".")
run(TOOLS / "d8", "--min-api", "26", "--lib", android_jar, "--output", OUT / "dex", RUNTIME / "classes.jar", OUT / "tests.jar")
run(TOOLS / "aapt2", "link", "-I", android_jar, "--manifest", Path(__file__).with_name("AndroidManifest.xml"), "-o", OUT / "unsigned.apk")
with zipfile.ZipFile(OUT / "unsigned.apk", "a", compression=zipfile.ZIP_DEFLATED, compresslevel=1) as apk:
    apk.write(OUT / "dex" / "classes.dex", "classes.dex")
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
PACKAGE = "com.longbridge.nsh.recentschecks"
FROM_RECENTS = 0x00100000  # Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY
NEW_TASK, SINGLE_TOP = 0x10000000, 0x20000000


def shell(*args):
    return run(*adb, "shell", *args, capture_output=True, text=True).stdout.strip()


def process():
    return subprocess.run([*map(str, adb), "shell", "pidof", PACKAGE], capture_output=True, text=True).stdout.strip()


def wait(what, done):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        value = done()
        if value:
            return value
        time.sleep(0.2)
    raise SystemExit(f"timed out: {what}")


LAUNCH = ["-a", "android.intent.action.MAIN", "-c", "android.intent.category.LAUNCHER"]
# What opens the activity, and the count of the probe's log it adds one to.
OPENS = {
    "press": ("presses", [*LAUNCH, "--es", "com.longbridge.nsh.NOTIFICATION", "one"]),
    "link": ("links", ["-a", "android.intent.action.VIEW", "-d", "recents://one"]),
}


def start(activity, intent=LAUNCH, flags=NEW_TASK):
    """Opens `activity` with `intent`, by default as the launcher does; the presses and links its process then
    reported, and whether the system restored the activity."""
    shell("logcat", "-c")
    shell("am", "start", *intent, "-f", hex(flags), "-n", f"{PACKAGE}/com.longbridge.nsh.{activity}")
    line = wait(f"{activity} shows", lambda: re.search(rf"{activity} presses=(\d+) links=(\d+) restored=(\w+)",
                                                       shell("logcat", "-d", "-s", "nsh-recents")))
    return {"presses": int(line.group(1)), "links": int(line.group(2))}, line.group(3) == "true"


def kill():
    """Ends the process in the background, as the system does for memory: its task and activity stay."""
    shell("input", "keyevent", "KEYCODE_HOME")

    def gone():
        shell("am", "kill", PACKAGE)
        return not process()

    wait("the process ends", gone)


failed = []


def check(name, result, count, want, restored):
    counts, was_restored = result
    got = counts[count]
    if was_restored != restored:
        raise SystemExit(f"{name}: the activity was {'' if was_restored else 'not '}restored, so this checks nothing")
    print(f"{'PASS' if got == want else 'FAIL'} {name}: {got} {count}, expected {want}")
    if got != want:
        failed.append(name)


run(*adb, "install", "-r", "-t", OUT / "test.apk")
try:
    for activity in ["AppActivity", "DevActivity"]:
        for what, (count, intent) in OPENS.items():
            shell("am", "force-stop", PACKAGE)
            check(f"{activity} started by a {what}", start(activity, intent), count, 1, restored=False)
            kill()
            check(f"{activity} started by a {what}, opened again after its process was killed", start(activity),
                  count, 0, restored=True)
            kill()
            check(f"{activity} opened by a {what} after its process was killed",
                  start(activity, intent, NEW_TASK | SINGLE_TOP), count, 1, restored=True)
            shell("am", "force-stop", PACKAGE)
            check(f"{activity} started by a {what} and finished, opened again from Recents",
                  start(activity, intent, NEW_TASK | FROM_RECENTS), count, 0, restored=False)
finally:
    run(*adb, "uninstall", PACKAGE)
if failed:
    raise SystemExit("A notification press or a link was reported again")
