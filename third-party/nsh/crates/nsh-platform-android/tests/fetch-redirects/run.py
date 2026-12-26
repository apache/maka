#!/usr/bin/env python3
"""Checks on a device that `fetch` reuses the connection of a redirect the engine follows.

`ANDROID_SERIAL` selects the device, `NSH` the CLI (`nsh` by default).
"""

import http.server
import os
import pathlib
import subprocess
import sys
import threading

PORT = 8935
connections = set()


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    # The head and the body in one packet or two, as they are written.
    disable_nagle_algorithm = True

    def answer(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        connections.add(self.client_address)
        path = self.path
        body = {
            "/moved": b"m" * 19,
            "/moved-chunked": b"m" * 19,
            "/moved-long": b"m" * 200_000,
            "/stalled": b"",
            "/connections": str(len(connections)).encode(),
        }.get(path, b"end")
        moved = path.startswith("/moved") or path == "/stalled"
        self.send_response(302 if moved else 200)
        if moved:
            self.send_header("Location", "/end")
        if path == "/moved-chunked":
            self.send_header("Transfer-Encoding", "chunked")
            body = b"%x\r\n%s\r\n0\r\n\r\n" % (len(body), body)
        else:
            self.send_header("Content-Length", "10" if path == "/stalled" else str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_GET = do_POST = answer

    def log_message(self, *args):
        pass


def main():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    serial = os.environ.get("ANDROID_SERIAL")
    adb = ["adb"] + (["-s", serial] if serial else [])
    subprocess.run(adb + ["reverse", f"tcp:{PORT}", f"tcp:{PORT}"], check=True, stdout=subprocess.DEVNULL)
    try:
        test = pathlib.Path(__file__).parent / "redirects.test.tsx"
        command = [os.environ.get("NSH", "nsh"), "test", str(test), "--target", "android"]
        return subprocess.run(command + (["--device", serial] if serial else [])).returncode
    finally:
        subprocess.run(adb + ["reverse", "--remove", f"tcp:{PORT}"], stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    sys.exit(main())
