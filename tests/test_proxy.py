"""End-to-end test of a server behind a reverse proxy: the real launcher, the relay with the mod's
Lua clients and the live map's requests, through a small stand-in for Caddy or nginx that has the
server at /berlin-1 and adds X-Forwarded-For. Each of its ports is another player's address.

  python tests/test_proxy.py [-v] [--release]      (lupa; after cargo build)
"""
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading

import harness as H
from test_livemap import Page, free_port
from test_server import client

PATH = "/berlin-1"
ANNA, BEN = "203.0.113.7", "2001:db8::8"


class Proxy:
    """Passes on what comes to PATH, with or without a / after it, and adds who it is from.
    /moved redirects to PATH/, /away to another host, /down is a server that isn't running; the
    rest is not found."""

    def __init__(self, address, target):
        self.address, self.target = address, target
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self._accept, daemon=True).start()

    def _accept(self):
        while True:
            try:
                s, _ = self.listener.accept()
            except OSError:
                return
            threading.Thread(target=self._serve, args=(s,), daemon=True).start()

    def _serve(self, s):
        head = b""
        while b"\r\n\r\n" not in head:
            part = s.recv(4096)
            if not part:
                return s.close()
            head += part
        head, rest = head.split(b"\r\n\r\n", 1)
        line, *headers = head.decode().split("\r\n")
        method, path, version = line.split(" ")
        if path != PATH and not path.startswith(PATH + "/"):
            status = {"/down": "502 Bad Gateway", "/moved": f"308 Permanent Redirect\r\nLocation: {PATH}/",
                      "/away": "302 Found\r\nLocation: https://a.example/berlin-1"}.get(path, "404 Not Found")
            s.sendall(f"HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".encode())
            return s.close()
        before = [h.split(":", 1)[1].strip() for h in headers if h.lower().startswith("x-forwarded-for:")]
        headers = [h for h in headers if not h.lower().startswith("x-forwarded-for:")]
        headers.append("X-Forwarded-For: " + ", ".join(before + [self.address]))
        up = socket.create_connection(("127.0.0.1", self.target), 10)
        up.settimeout(None)
        up.sendall("\r\n".join([f"{method} {path[len(PATH):] or '/'} {version}", *headers]).encode() + b"\r\n\r\n" + rest)
        threading.Thread(target=self._pump, args=(up, s), daemon=True).start()
        self._pump(s, up)

    @staticmethod
    def _pump(a, b):
        try:
            while data := a.recv(65536):
                b.sendall(data)
        except OSError:
            pass
        for s in (a, b):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


def get(port, path):
    with socket.create_connection(("127.0.0.1", port), 10) as s:
        s.sendall(f"GET {path} HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n".encode())
        out = b""
        while part := s.recv(65536):
            out += part
    return out


def main():
    check = H.check
    udp, ws = free_port(socket.SOCK_DGRAM), free_port(socket.SOCK_STREAM)
    tmp = tempfile.mkdtemp(prefix="mp_proxy_")
    cfg = os.path.join(tmp, "mp-server.toml")
    with open(cfg, "w", encoding="utf-8") as f:
        f.write('name = "Proxy test"\nmap = "Berlin"\ncheck_map = false\nweb_map = true\ntrusted_proxies = ["192.0.2.1"]\n')
    args = [H.binary("mp-server"), "--config", cfg, "--port", str(udp), "--ws-port", str(ws), "--data-dir", H.DATA_DIR,
            "--date", "2026-12-16", "--time", "07:00"]
    out = subprocess.run([*args, "--trusted-proxies", "caddy"], capture_output=True, text=True, timeout=60)
    check(out.returncode != 0 and '"caddy" is no address or network' in out.stdout, "a name in trusted_proxies: the server doesn't start and says why")

    server = H.Proc("server", [*args, "--trusted-proxies", "127.0.0.1, fd00::/8"])
    anna_proxy, ben_proxy = Proxy(ANNA, ws), Proxy(BEN, ws)
    relays = []

    def info(address):
        out = subprocess.run([H.binary("mp-launcher"), "info", address], capture_output=True, text=True, encoding="utf-8", timeout=30)
        return out.stdout

    try:
        check(H.wait(60, lambda: server.has("Live map for browsers")), "server up")
        check(server.has("Trusted proxies: 127.0.0.1, fd00::/8"), "the command line's proxies count, not the file's")

        print("== launcher")
        at = f"127.0.0.1:{anna_proxy.port}"
        for address in (f"ws://{at}{PATH}", f"http://{at}{PATH}/", f"{at}{PATH}", f"ws://{at}/moved", f"{at}/moved"):
            text = info(address)
            check(text.startswith("{") and json.loads(text.splitlines()[0])["name"] == "Proxy test", f"asks the server at {address}")
            check(not address.endswith("/moved") or f"ws://{at}{PATH}/" in text, "and says where it is")
        check("check the path" in info(f"ws://127.0.0.1:{anna_proxy.port}/berlin-2"), "says that the path is wrong")
        check("the server is down" in info(f"ws://127.0.0.1:{anna_proxy.port}/down"), "says that the server behind the proxy is down")
        check("another address: wss://a.example/berlin-1" in info(f"ws://{at}/away"), "names another host, but doesn't go there")
        text = info(f"wss://127.0.0.1:{ws}")
        check("ws:// instead of wss://" in text and f"answers at ws://127.0.0.1:{ws}, without encryption" in text, "says that this server has no TLS")

        print("== live map")
        for path in (PATH, PATH + "/"):
            page = get(anna_proxy.port, path)
            check(page.startswith(b"HTTP/1.1 200") and b"<canvas" in page, f"the page at {path}")
            page = Page(anna_proxy.port, path)
            check(page.status == 101 and page.ask(type="map").get("tracks"), f"its connection to {path}")

        print("== players")

        def join(name, proxy, path=PATH):
            port = free_port(socket.SOCK_DGRAM)
            relay = H.Proc("relay" + name, [H.binary("mp-relay"), "--server", f"ws://127.0.0.1:{proxy.port}{path}", "--port", str(port)])
            relays.append(relay)
            check(H.wait(10, lambda: relay.has("Relay on UDP")), f"{name}'s relay up")
            c = client(name, port)
            c.ex("MP_Session:join()")
            return c

        anna, ben = join("Anna", anna_proxy), join("Ben", ben_proxy, "/moved")
        both = [anna, ben]
        check(H.run(both, 10, lambda: all(c.ev("MP_Session.state") == "connected" for c in both)), "Anna and Ben join")
        check(server.has(f"Anna joined from {ANNA} via 127.0.0.1:") and server.has(f"Ben joined from {BEN} via 127.0.0.1:"), "the log has their addresses")
        server.command("ban Anna 2h spam")
        check(H.run(both, 5, lambda: anna.ev("MP_Session.role") is None) and server.has(f"Banned {ANNA} (Anna)"), "Anna is banned by name")
        H.run([ben], 1)
        check(ben.ev("MP_Session.state") == "connected", "Ben stays")
        anna.ex("MP_Session:join()")
        H.run(both, 10, lambda: anna.ev("MP_Session.role") is None)
        check("You are banned" in (anna.ev("MP_Session.lastStopReason") or ""), "Anna can't come back")
        check(ben.ev("MP_Session.state") == "connected" and server.p.poll() is None, "Ben still plays")
        ben.ex("MP_Session:stop('test')")
    finally:
        for r in relays:
            r.stop()
        server.stop()
        for p in (anna_proxy, ben_proxy):
            p.listener.close()
        shutil.rmtree(tmp, ignore_errors=True)
    return H.result()


if __name__ == "__main__":
    sys.exit(main())
