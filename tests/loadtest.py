"""How many players can a server take? Fake players (mp-load: they drive, ride along and walk)
on servers of its own on this PC, one after the other or, with --parallel, all at once. Prints
what each server and its players measured. No test that passes or fails.

  cargo build --release -p mp-server
  pip install lupa psutil
  python tests/loadtest.py [--map Berlin] [--players 16,32,48] [--seconds 60] [--parallel]

  --time 7:30        the world's time at the start (7:30: the most trains)
  --server, --load   other mp-server / mp-load binaries, for comparing with an older build
  --out file.json    the results as JSON
  anything after --  for mp-load (--drive 0.5 --ride 0.25 --together 0.5 --loading 10)

CPU is that of the whole server process, 100 % is one processor. "join" is the time in which
everybody joins and loads the map, the rest is measured after it.
"""
import argparse
import json
import os
import re
import socket
import sys
import tempfile
import threading
import time

import psutil

ap = argparse.ArgumentParser()
ap.add_argument("--map", default="Berlin")
ap.add_argument("--players", default="16,32,48")
ap.add_argument("--seconds", type=float, default=60)
ap.add_argument("--warmup", type=float, default=40)
ap.add_argument("--time", default="7:30")
ap.add_argument("--date", default="2026-12-16")
ap.add_argument("--server")
ap.add_argument("--load")
ap.add_argument("--parallel", action="store_true")
ap.add_argument("--out")
own = sys.argv[1:sys.argv.index("--")] if "--" in sys.argv else sys.argv[1:]
rest = sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else []
args = ap.parse_args(own)
sys.argv = [sys.argv[0], "--release"]       # what the harness looks at

import harness as H  # noqa: E402

# nobody is taken off a train: these drivers don't answer
CONFIG = "idle_takeover = 0\nidle_take_back = 0\nwrong_way_take_back = 0\nstrikes = 0\ndriving_offences = 0\nafk_kick = 0\nmax_players = 200\n"
LINE = re.compile(r"^\s+(.+?)\s+([\d.]+) /s\s+(\d+) B/s$")
HEAD = re.compile(r"tick ([\d.]+) ms, longest ([\d.]+) ms; busy ([\d.]+) %; queue at most (\d+); (\d+) resent")


def net(server):
    """The server's `net` report, and a new one begins."""
    n = len(server.lines)
    server.command("net")
    H.wait(10, lambda: any("Network of the last" in line for line in server.lines[n:]))
    time.sleep(0.3)
    lines = server.lines[n:]
    at = next(i for i, line in enumerate(lines) if "Network of the last" in line)
    keys = ("tick_ms", "tick_max_ms", "busy", "queue_max", "resent")
    out = dict(zip(keys, map(float, HEAD.search(lines[at]).groups())), sent={}, received={})
    table = None
    for line in lines[at + 1:]:
        m = LINE.match(line)
        if m is None:
            break
        name, rate, size = m[1], float(m[2]), float(m[3])
        if name in ("sent to a player", "received from one"):
            table = out["sent" if name.startswith("sent") else "received"]
            name = "all"
        table[name] = (rate, size)
    return out


def free_port():
    """One that is free for UDP and TCP (Windows keeps whole ranges for itself)."""
    while True:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as tcp, socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
            tcp.bind(("127.0.0.1", 0))
            port = tcp.getsockname()[1]
            try:
                udp.bind(("127.0.0.1", port))
            except OSError:
                continue
            return port


def measure(players, results):
    port = free_port()
    with tempfile.NamedTemporaryFile("w", suffix=".toml", delete=False) as f:
        f.write(CONFIG)
    server = H.Proc(f"server {players}", [
        args.server or H.binary("mp-server"), "--config", f.name, "--map", args.map, "--data-dir", H.DATA_DIR, "--bind", "127.0.0.1",
        "--port", str(port), "--ws-port", str(port), "--time", args.time, "--date", args.date])
    try:
        if not H.wait(60, lambda: server.has("WebSocket (mp-relay, launcher)")):
            raise RuntimeError("the server doesn't start:\n" + "\n".join(server.lines[-20:]))
        process = psutil.Process(server.p.pid)
        load = H.Proc(f"load {players}", [
            args.load or H.binary("mp-load"), "--server", f"ws://127.0.0.1:{port}", "--map", args.map, "--data-dir", H.DATA_DIR,
            "--players", str(players), "--warmup", str(args.warmup), "--seconds", str(args.seconds), *rest])
        try:
            H.wait(60, lambda: load.has("ready"))
            net(server)
            time.sleep(args.warmup - 0.5)
            join = net(server)
            cpu, start = process.cpu_times(), time.monotonic()
            time.sleep(args.seconds)
            took = time.monotonic() - start
            used = process.cpu_times()
            steady = net(server)
            steady["cpu"] = (used.user + used.system - cpu.user - cpu.system) / took * 100
            server.command("status")
            H.wait(30, lambda: load.p.poll() is not None)
            found = [line for line in load.lines if line.startswith("{")]
            if not found:
                raise RuntimeError("mp-load failed:\n" + "\n".join(load.lines[-20:]))
            world = next((line for line in server.lines if line.startswith("World 2")), "")
            results[players] = {"join": join, "steady": steady, "players": json.loads(found[0]), "world": world.split(", ")[2:3],
                                "problems": [line for line in server.lines if "too many" in line or "doesn't take" in line or "timed out" in line]}
        finally:
            load.stop()
    finally:
        server.stop()
        os.unlink(f.name)


def show(results):
    counts = sorted(results)

    def row(name, value):
        cells = []
        for n in counts:
            v = value(results[n])
            cells.append("-" if v is None else v if isinstance(v, str) else f"{v:.0f}" if abs(v) >= 100 else f"{v:.2f}".rstrip("0").rstrip("."))
        print(f"| {name} | " + " | ".join(cells) + " |")

    print(f"\n{args.map}, {args.time}: {', '.join(results[counts[0]]['world'])}\n")
    print("| players | " + " | ".join(map(str, counts)) + " |")
    print("|---|" + "---|" * len(counts))
    row("server CPU, % of a processor", lambda r: r["steady"]["cpu"])
    row("its one task busy, %", lambda r: r["steady"]["busy"])
    row("tick / longest, ms", lambda r: f"{r['steady']['tick_ms']:.2f} / {r['steady']['tick_max_ms']:.0f}")
    row("longest send queue, messages", lambda r: r["steady"]["queue_max"])
    row("resent (join / after)", lambda r: f"{r['join']['resent']:.0f} / {r['steady']['resent']:.0f}")
    row("to one player, messages/s", lambda r: r["steady"]["sent"]["all"][0])
    row("to one player, KB/s", lambda r: r["steady"]["sent"]["all"][1] / 1000)
    row("while joining, KB/s", lambda r: r["join"]["sent"]["all"][1] / 1000)
    row("from the server, Mbit/s", lambda r: r["steady"]["sent"]["all"][1] * counts_of(r, results) * 8 / 1e6)
    row("from one player, messages/s", lambda r: r["steady"]["received"]["all"][0])
    names = {}
    for r in results.values():
        for name, (_, size) in r["steady"]["sent"].items():
            names[name] = max(names.get(name, 0), size)
    for name in sorted(names, key=lambda n: -names[n]):
        if name != "all" and names[name] >= 5:
            row(f"&nbsp; {name}, messages/s, B/s", lambda r: "{:.2f}, {:.0f}".format(*r["steady"]["sent"].get(name, (0, 0))))
    row("ping p50 / p99, ms", lambda r: f"{r['players']['ping_ms']['p50']} / {r['players']['ping_ms']['p99']}")
    for key, name in (("shown_near", "player's train, near"), ("shown_far", "player's train, far"), ("step_near", "AI train, near"),
                      ("step_far", "AI train, far")):
        row(f"{name}: off by p50 / p99 / max, m", lambda r: "{p50} / {p99} / {max}".format(**r["players"][key]))
    row("horn heard after p50 / p99, ms", lambda r: "{p50} / {p99}".format(**r["players"]["horn_ms"]))
    row("a train to drive after p50 / max, s", lambda r: "{p50} / {max}".format(**r["players"]["wait_s"]))
    row("wanted to drive, had no train at the end", lambda r: str(r["players"].get("without_train", "-")))
    row("driven, km / stops", lambda r: f"{r['players']['km_driven']} / {r['players']['stops']}")
    for n in counts:
        p = results[n]["players"]
        print(f"\n{n}: given back {p['given_back']}, refused {p['refused']}, lost {p['lost'][:5]}, {results[n]['problems'][:5]}", end="")
    print()


def counts_of(result, results):
    return next(n for n, r in results.items() if r is result)


def main():
    results = {}
    counts = [int(n) for n in args.players.split(",")]
    threads = [threading.Thread(target=measure, args=(n, results)) for n in counts]
    for t in threads:
        t.start()
        if not args.parallel:
            t.join()
    for t in threads:
        t.join()
    if len(results) != len(counts):
        sys.exit(1)
    show(results)
    if args.out:
        with open(args.out, "w", encoding="utf-8") as f:
            json.dump(results, f, indent=1)


if __name__ == "__main__":
    main()
