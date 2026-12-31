"""End-to-end test of the live map: a WebSocket client that logs in and asks as the page
does, against mp-server on Berlin, with one of the mod's real Lua clients as a player. Runs
by itself, also next to test_server.py (other ports).

  python tests/test_livemap.py [-v] [--release]      (lupa; after cargo build)
"""
import base64
import hashlib
import hmac
import json
import os
import shutil
import socket
import struct
import sys
import tempfile
import urllib.error
import urllib.request

import harness as H
from test_server import client

PASSWORD = "Gleis 3 ¾"


def free_ports():
    """One port that is free for both, UDP and TCP."""
    while True:
        port = free_port(socket.SOCK_DGRAM)
        with socket.socket() as s:
            try:
                s.bind(("0.0.0.0", port))
                return port
            except OSError:
                pass


def free_port(kind):
    """A port nobody uses: another program's outgoing connection may sit on a fixed one."""
    with socket.socket(socket.AF_INET, kind) as s:
        s.bind(("0.0.0.0", 0))
        return s.getsockname()[1]


UDP = WS = free_ports()     # --port alone is for both


class Page:
    """The page's side of the connection: JSON text messages, one answer each."""

    def __init__(self, port=WS, path="/"):
        self.s = socket.create_connection(("127.0.0.1", port), 10)
        key = base64.b64encode(os.urandom(16)).decode()
        self.s.sendall((f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                        f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").encode())
        head = b""
        while not head.endswith(b"\r\n\r\n"):
            head += self._read(1)
        self.status = int(head.split()[1])

    def _read(self, n):
        out = b""
        while len(out) < n:
            part = self.s.recv(n - len(out))
            if not part:
                raise ConnectionError("closed")
            out += part
        return out

    def ask(self, **request):
        body, mask = json.dumps(request).encode(), os.urandom(4)
        size = bytes([0x80 | len(body)]) if len(body) < 126 else b"\xfe" + struct.pack(">H", len(body))
        self.s.sendall(b"\x81" + size + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(body)))
        while True:
            kind, n = self._read(2)
            n = struct.unpack(">H", self._read(2))[0] if n == 126 else struct.unpack(">Q", self._read(8))[0] if n == 127 else n
            answer = self._read(n)
            if kind & 15 == 1:      # not one of the server's pings
                return json.loads(answer)

    def login(self, password):
        nonce = self.ask(type="challenge")["nonce"]
        return self.ask(type="auth", proof=hmac.new(password.encode(), nonce.encode(), hashlib.sha256).hexdigest())


def main():
    check = H.check
    tmp = tempfile.mkdtemp(prefix="mp_livemap_")
    cfg = os.path.join(tmp, "mp-server.toml")
    with open(cfg, "w", encoding="utf-8") as f:
        f.write(f'name = "Map test"\nmap = "Berlin"\npassword = "{PASSWORD}"\nweb_map = true\ncheck_map = false\n')
    server = H.Proc("server", [H.binary("mp-server"), "--config", cfg, "--port", str(UDP),
                             "--data-dir", H.DATA_DIR, "--date", "2026-12-16", "--time", "07:00", "--timescale", "20"])
    try:
        check(H.wait(60, lambda: server.has("Live map for browsers")), "server up, with the live map")
        check(server.has(f"listening on UDP 0.0.0.0:{UDP}") and server.has(f"on ws://0.0.0.0:{UDP}"), "--port is for UDP and TCP")
        with urllib.request.urlopen(f"http://127.0.0.1:{WS}/", timeout=10) as r:
            check(r.status == 200 and b"<canvas" in r.read(), "the page")
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{WS}/mp-server.toml", timeout=10)
            check(False, "no other files")
        except urllib.error.HTTPError as e:
            check(e.code == 404, "no other files")

        page = Page()
        check(page.ask(type="info").get("password") is True, "info: a password is needed")
        check(page.ask(type="map")["type"] == "error" and page.ask(type="live")["type"] == "error", "nothing without a login")
        check(not page.login("wrong")["ok"] and page.ask(type="live")["type"] == "error", "nor with a wrong password")
        check(page.login(PASSWORD)["ok"], "login")
        net = page.ask(type="map")
        check(net["type"] == "map" and net["tracks"] and net["stations"] and net["signals"], "the track network")

        anna = client("Anna", UDP)
        anna.ex("MP_Session:join()")
        check(H.run([anna], 10, lambda: anna.ev("MP_Session.state") == "connected"), "a player joins")
        live = {}

        def busy():
            live.update(page.ask(type="live"))
            return len(live["trains"]) > 10 and live["signals"]

        H.wait(30, busy, [anna])
        check([n for _, n in live["players"]] == ["Anna"], "the map knows the player")
        check(len(live["trains"]) > 10 and all(t["line_xy"] for t in live["trains"]), f"{len(live['trains'])} trains, each with its place")
        check(all(t["course"] > 0 for t in live["trains"]), "every train's course number")
        if server.has("No car numbers in this file"):
            print("  (no car numbers: the map was exported before 2026-12-21)")
        else:
            check(all(no for t in live["trains"] for _, no in t["cars"]) and sum(len(t["cars"]) for t in live["trains"]) > 10, "car numbers")
        check(live["signals"] and all(0 <= i < len(net["signals"]) for i, _ in live["signals"]), "signals with a route")
        check(page.ask(type="dispatch", action="hold", train=live["trains"][0]["id"])["type"] == "error", "the map only shows, it changes nothing")
        check(server.p.poll() is None, "server still runs")
        anna.ex("MP_Session:stop('test')")
    finally:
        server.stop()
        shutil.rmtree(tmp, ignore_errors=True)
    return H.result()


if __name__ == "__main__":
    sys.exit(main())
