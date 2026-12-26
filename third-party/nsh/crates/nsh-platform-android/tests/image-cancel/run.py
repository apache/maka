#!/usr/bin/env python3
"""Checks on a device that cancelled image downloads free their threads.

Six images wait for a server that takes 10 seconds, then leave the page; the image that takes their place, which the
server sends at once, has to load without waiting for them.

`ANDROID_SERIAL` selects the device, `NSH` the CLI (`nsh` by default).
"""

import base64
import http.server
import os
import pathlib
import subprocess
import sys
import threading
import time

PORT = 8933
PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
)


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/slow"):
            time.sleep(10)
        try:
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.send_header("Content-Length", str(len(PNG)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(PNG)
        except OSError:
            pass  # The app closed the connection.

    def log_message(self, *args):
        pass


def main():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    serial = os.environ.get("ANDROID_SERIAL")
    adb = ["adb"] + (["-s", serial] if serial else [])
    subprocess.run(adb + ["reverse", f"tcp:{PORT}", f"tcp:{PORT}"], check=True, stdout=subprocess.DEVNULL)
    try:
        test = pathlib.Path(__file__).parent / "cancel.test.tsx"
        command = [os.environ.get("NSH", "nsh"), "test", str(test), "--target", "android"]
        return subprocess.run(command + (["--device", serial] if serial else [])).returncode
    finally:
        subprocess.run(adb + ["reverse", "--remove", f"tcp:{PORT}"], stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    sys.exit(main())
