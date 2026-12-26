#!/usr/bin/env python3
"""Checks on a device that a stream without a duration, as a live one, plays on when it is sought.

Serves the streams itself: silent MP3s sent without a length, one of them endless.

`ANDROID_SERIAL` selects the device, `NSH` the CLI (`nsh` by default).
"""

import http.server
import os
import pathlib
import subprocess
import sys
import threading
import time

# The port App.tsx asks, on the device.
PORT = 8786
# A frame of silence: MPEG 1 layer III, 128 kbit/s, 44.1 kHz, 26 ms.
FRAME = b"\xff\xfb\x90\x00" + bytes(413)
SECOND = FRAME * 38


class Streams(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "audio/mpeg")
        self.end_headers()
        try:
            if self.path == "/short.mp3":
                self.wfile.write(SECOND)
                return
            # Some seconds ahead, then as it plays.
            self.wfile.write(SECOND * 10)
            while True:
                self.wfile.write(SECOND)
                time.sleep(1)
        except OSError:
            pass  # The player is gone.

    def log_message(self, *args):
        pass


def main():
    serial = os.environ.get("ANDROID_SERIAL")
    adb = ["adb"] + (["-s", serial] if serial else [])
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Streams)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    subprocess.run(adb + ["reverse", f"tcp:{PORT}", f"tcp:{server.server_port}"], check=True, stdout=subprocess.DEVNULL)
    try:
        test = pathlib.Path(__file__).parent / "live-seek.test.tsx"
        command = [os.environ.get("NSH", "nsh"), "test", str(test), "--target", "android"]
        command += ["--device", serial] if serial else []
        return subprocess.run(command).returncode
    finally:
        subprocess.run(adb + ["reverse", "--remove", f"tcp:{PORT}"], check=False)


if __name__ == "__main__":
    sys.exit(main())
