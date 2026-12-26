#!/usr/bin/env python3
"""Checks on a device the Content-Type `fetch` sends with a body.

`ANDROID_SERIAL` selects the device, `NSH` the CLI (`nsh` by default).
"""

import http.server
import os
import pathlib
import subprocess
import sys
import threading

PORT = 8934


class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        if self.headers.get("Transfer-Encoding") == "chunked":
            while size := int(self.rfile.readline(), 16):
                self.rfile.read(size + 2)
            self.rfile.readline()
        else:
            self.rfile.read(int(self.headers.get("Content-Length", 0)))
        answer = self.headers.get("Content-Type", "none").encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(answer)))
        self.end_headers()
        self.wfile.write(answer)

    def log_message(self, *args):
        pass


def main():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    serial = os.environ.get("ANDROID_SERIAL")
    adb = ["adb"] + (["-s", serial] if serial else [])
    subprocess.run(adb + ["reverse", f"tcp:{PORT}", f"tcp:{PORT}"], check=True, stdout=subprocess.DEVNULL)
    try:
        test = pathlib.Path(__file__).parent / "type.test.tsx"
        command = [os.environ.get("NSH", "nsh"), "test", str(test), "--target", "android"]
        return subprocess.run(command + (["--device", serial] if serial else [])).returncode
    finally:
        subprocess.run(adb + ["reverse", "--remove", f"tcp:{PORT}"], stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    sys.exit(main())
