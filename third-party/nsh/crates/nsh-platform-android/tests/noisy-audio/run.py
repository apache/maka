#!/usr/bin/env python3
"""Checks on a device that media heard through headphones pauses when they are unplugged.

The broadcast is the system's alone: this sends it as root, so it needs an emulator image that allows `adb root`.

`ANDROID_SERIAL` selects the device, `NSH` the CLI (`nsh` by default).
"""

import os
import pathlib
import subprocess
import sys


def main():
    serial = os.environ.get("ANDROID_SERIAL")
    adb = ["adb"] + (["-s", serial] if serial else [])
    subprocess.run(adb + ["root"], check=True, stdout=subprocess.DEVNULL)
    subprocess.run(adb + ["wait-for-device"], check=True)
    if subprocess.run(adb + ["shell", "id", "-u"], check=True, capture_output=True, text=True).stdout.strip() != "0":
        sys.exit("needs a device with `adb root`: an emulator without Google Play")
    test = pathlib.Path(__file__).parent / "noisy.test.tsx"
    command = [os.environ.get("NSH", "nsh"), "test", str(test), "--target", "android"]
    command += ["--device", serial] if serial else []
    run = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    for line in run.stdout:
        print(line, end="", flush=True)
        if "READY" in line:
            action = "android.media.AUDIO_BECOMING_NOISY"
            subprocess.run(adb + ["shell", "am", "broadcast", "-a", action], check=True, stdout=subprocess.DEVNULL)
    return run.wait()


if __name__ == "__main__":
    sys.exit(main())
