#!/usr/bin/env python3
"""Run the image-budget instrumentation on a connected arm64 Android device or emulator."""
import os
from pathlib import Path
import platform
import subprocess
import tempfile
import zipfile

HERE = Path(__file__).resolve().parent
CRATE = HERE.parents[1]
ROOT = CRATE.parents[1]
SDK = Path(os.environ.get("ANDROID_HOME") or os.environ["ANDROID_SDK_ROOT"])


def latest_version(directory):
    stable = [p for p in directory.iterdir() if p.is_dir() and all(n.isdigit() for n in p.name.split("."))]
    return max(stable, key=lambda p: tuple(map(int, p.name.split("."))))


TOOLS = latest_version(SDK / "build-tools")
NDK = Path(os.environ["ANDROID_NDK_HOME"]) if "ANDROID_NDK_HOME" in os.environ else latest_version(SDK / "ndk")
HOST = {"Darwin": "darwin-x86_64", "Linux": "linux-x86_64", "Windows": "windows-x86_64"}[platform.system()]
BIN = NDK / "toolchains/llvm/prebuilt" / HOST / "bin"
TRIPLE = "aarch64-linux-android"
JAR = SDK / "platforms/android-35/android.jar"
TARGET = (ROOT / os.environ.get("CARGO_TARGET_DIR", "target")).resolve()
ADB = SDK / "platform-tools/adb"
JDK = Path(os.environ["JAVA_HOME"]) / "bin"


def run(*args, **kwargs):
    return subprocess.run([str(a) for a in args], check=True, **kwargs)


def main():
    linker = BIN / (TRIPLE + "26-clang" + (".cmd" if os.name == "nt" else ""))
    env = dict(os.environ, CC_aarch64_linux_android=str(linker), AR_aarch64_linux_android=str(BIN / "llvm-ar"),
               CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=str(linker))
    run("cargo", "build", "--locked", "-p", "nsh-platform-android", "--no-default-features",
        "--target", TRIPLE, "--example", "image_budget_regression", cwd=ROOT, env=env)
    library = TARGET / TRIPLE / "debug/examples/libimage_budget_regression.so"
    with tempfile.TemporaryDirectory() as directory:
        out = Path(directory)
        classes = out / "classes"
        classes.mkdir()
        run(JDK / "javac", "--release", "17", "-encoding", "UTF-8", "-cp", JAR, "-d", classes,
            *sorted((CRATE / "java").rglob("*.java")),
            CRATE / "tests/java/com/longbridge/nsh/ImageBudgetRegression.java")
        run(JDK / "jar", "cf", out / "classes.jar", "-C", classes, ".")
        run(TOOLS / "d8", "--min-api", "26", "--lib", JAR, "--output", out, out / "classes.jar")
        apk = out / "test.apk"
        run(TOOLS / "aapt2", "link", "-I", JAR, "--manifest", HERE / "AndroidManifest.xml", "-o", apk)
        with zipfile.ZipFile(apk, "a", zipfile.ZIP_DEFLATED) as bundle:
            bundle.write(out / "classes.dex", "classes.dex")
            bundle.write(library, "lib/arm64-v8a/libnsh.so")
        key = TARGET / "image-budget-test.jks"
        if not key.exists():
            run(JDK / "keytool", "-genkeypair", "-keystore", key, "-storepass", "android", "-keypass",
                "android", "-alias", "debug", "-dname", "CN=Android Debug", "-keyalg", "RSA", "-validity", "3650")
        run(TOOLS / "apksigner", "sign", "--ks", key, "--ks-pass", "pass:android", apk)
        run(ADB, "install", "-r", "-t", apk)
        result = run(ADB, "shell", "am", "instrument", "-w", "-r",
                     "com.longbridge.nsh.imagebudgetchecks/com.longbridge.nsh.ImageBudgetRegression",
                     capture_output=True, text=True)
        print(result.stdout)
        if "ImageBudgetRegression: PASS" not in result.stdout or "INSTRUMENTATION_CODE: -1" not in result.stdout:
            raise SystemExit("Image budget regression failed")


if __name__ == "__main__":
    main()
