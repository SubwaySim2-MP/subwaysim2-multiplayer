"""End-to-end test: the mod's real Lua client code against the Rust server (mp-server),
one client directly over UDP, one through the relay (mp-relay) over WebSocket, one
started by the launcher (mp-launcher, without its window). A second server with a
config file checks the password login (relay and launcher) and repaints.

The server runs the real world (map export and game data of Berlin), so the clients get
real AI trains, routes and the clock. Clients: tests/harness.py.

  cargo build                          (debug build is enough)
  pip install lupa
  python tests/test_server.py [-v] [--release]
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile

import harness as H

UDP_PORT, WS_PORT, RELAY_PORT, LAUNCH_RELAY_PORT = 47894, 47895, 47896, 47897
def client(name, port, before=None):
    c = H.Client(name, port, before=before)
    # the server runs Berlin: the stand-in content manager has it
    c.ex('''local get = g_contentManager.getDataTable
      g_contentManager.getDataTable = function(self, kind, prefix, name)
        if kind == "map" and name == "Berlin" then return { contentName = "Berlin", title = "Berlin", class = TestMap } end
        return get(self, kind, prefix, name)
      end''')
    return c


FILE_STUB = r'''
local dir = ...
File = {
  loadSettings = function(name)
    local f = io.open(dir .. "/" .. name .. ".lua", "r"); if f == nil then return nil end
    local text = f:read("*a"); f:close()
    local fn = loadstring(text); return fn and fn() or nil
  end,
  saveSettings = function(name, text)
    local f = io.open(dir .. "/" .. name .. ".lua", "w"); f:write(text); f:close(); return true
  end,
}
'''


def launcher_checks(server, a):
    """mp-launcher without a window: server info, mod check, relay, launch file; a Lua
    client that reads the launch file joins by itself."""
    check = H.check
    print("== launcher: server info")
    out = subprocess.run([H.binary("mp-launcher"), "info", f"127.0.0.1:{WS_PORT}"], capture_output=True, text=True, timeout=30)
    info = json.loads(out.stdout.splitlines()[0]) if out.returncode == 0 else {}
    check(info.get("name") == "Rust test" and info.get("map") == "Berlin" and info.get("players") == 1,
          f"info: name, map, players ({out.stdout.strip()[:120]})")
    check("mod" not in info and (info.get("trains") or 0) > 0 and "freeTrains" in info and info.get("worldTime"),
          "info: trains, world time, no mod files offered")

    print("== launcher: Play (no game): mod, relay, launch file")
    game_dir = tempfile.mkdtemp(prefix="mp_launcher_test_")
    mods = os.path.join(game_dir, "Mods")
    os.makedirs(mods)
    # the "game" the launcher looks for is this Python with its clients
    env = dict(os.environ, MP_GAME_DIR=game_dir, MP_GAME_PROCESS=os.path.basename(sys.executable))
    out = subprocess.run([H.binary("mp-launcher"), "play", f"ws://127.0.0.1:{WS_PORT}", "--name", "Carl", "--no-game",
                          "--relay-port", str(LAUNCH_RELAY_PORT)], capture_output=True, text=True, timeout=30, env=env)
    check(out.returncode != 0 and "the mod is not installed" in out.stdout and not os.listdir(mods),
          "without the mod: the launcher stops and installs nothing")
    with open(os.path.join(mods, "SWS2_Multiplayer_v1.pak"), "wb"):
        pass    # the launcher only looks for the file
    launcher = H.Proc("launcher", [H.binary("mp-launcher"), "play", f"ws://127.0.0.1:{WS_PORT}", "--name", "Carl \"C\"",
                                 "--no-game", "--relay-port", str(LAUNCH_RELAY_PORT)], env=env)
    try:
        check(H.wait(15, lambda: launcher.has("[ready]") or launcher.has("error:")), "launcher ready")
        check(launcher.has("Using the installed mod") and os.listdir(mods) == ["SWS2_Multiplayer_v1.pak"], "the installed pak used, nothing added")
        launch_text = open(os.path.join(game_dir, "MP_Launch.lua"), encoding="utf-8").read()
        check(f"port = {LAUNCH_RELAY_PORT}" in launch_text and 'mode = "join"' in launch_text, "MP_Launch.lua written")

        print("== game joins through the launch file")
        stub = (FILE_STUB, game_dir.replace("\\", "/"))
        c = H.Client("Carl0", gate=True, before=stub)
        check(c.ev("MP_Gate.active") and c.ev("MP_Gate.reason") == "started by the MP launcher",
              "the mod is active: the launcher started the game")
        c.ex("MP_Session.LAUNCH_CHECK_INTERVAL = 0.2")
        check(H.run([a, c], 12, lambda: c.ev("MP_Session.state") == "connected"), "client joined from the main menu by itself")
        check(c.ev("MP_Config.PORT") == LAUNCH_RELAY_PORT and c.ev("MP_Session.getPlayerName()") == 'Carl "C"',
              "with the launcher's port and name")
        check(H.wait(3, lambda: server.has('Carl "C" joined from 127.0.0.1')), "server sees Carl as a WebSocket player")
        check(launcher.has("[relay] Game") and launcher.has("connected to the server"), "launcher reports the game")
        check(os.path.exists(os.path.join(game_dir, "MP_State.lua")), "launch id remembered")
        print("== pause menu: Reconnect")
        c.ex('g_scenario = { onEndPlay = function() end }; MP_GameMode.reconnect(); g_scenario = nil')
        check("reconnect = {" in open(os.path.join(game_dir, "MP_State.lua"), encoding="utf-8").read() and c.ev("MP_Session.role") is None,
              "reconnect marker written, session left")
        check(H.wait(3, lambda: server.has('Carl "C" left')), "the server sees Carl leave")
        cr = H.Client("Carl0r", gate=True, before=stub)   # the Lua VM after the scenario ended
        check(cr.ev("MP_Gate.active") and cr.ev("MP_Gate.freshReconnect()") is not None, "the mod is active again, the marker is there")
        cr.ex("MP_Session.LAUNCH_CHECK_INTERVAL = 0.2")
        check(H.run([a, cr], 12, lambda: cr.ev("MP_Session.state") == "connected"), "joined the same server again by itself")
        check(cr.ev("MP_Config.PORT") == LAUNCH_RELAY_PORT and cr.ev("MP_Session.getPlayerName()") == 'Carl "C"',
              "with the same port and name")
        check(cr.ev("MP_Gate.freshReconnect()") is None, "the marker is used once")
        cr.ex('MP_Session:stop("test")')
        c2 = H.Client("Carl1", gate=True, before=stub)   # the Lua VM after leaving a map: same launch file
        c2.ex("MP_Session.LAUNCH_CHECK_INTERVAL = 0.2")
        H.run([a, c2], 2)
        check(c2.ev("MP_Session.role") is None, "the same launch is not joined again")

        if os.name == "nt":
            print("== the game's broadcast doesn't reach the relay: the launcher has it called")
            check(not launcher.has("answered a direct call"), "no calls needed so far")
            lost = H.Client("Dora", LAUNCH_RELAY_PORT)
            lost.native.broadcast_lost = True
            lost.ex("MP_Session:join()")
            check(H.run([a, lost], 12, lambda: lost.ev("MP_Session.state") == "connected"), "joined without a broadcast")
            check(launcher.has("answered a direct call"), "launcher reports it")
            check(a.ev("MP_Session.state") == "connected", "calls don't disturb a connected game")
            lost.ex('MP_Session:stop("test")')

        launcher.command("stop")
        check(H.wait(10, lambda: launcher.has("[stopped]")), "launcher stopped")
        check('mode = "none"' in open(os.path.join(game_dir, "MP_Launch.lua"), encoding="utf-8").read(),
              "launch file cleared")
        c3 = H.Client("Carl2", gate=True, before=stub)   # the game started without the launcher
        H.run([a, c3], 1)
        check(not c3.ev("MP_Gate.active") and c3.ev("MP_Session.role") is None and not c3.ev("MP_Net:isOpen()"),
              "without the launcher the mod stays inactive")
    finally:
        launcher.stop()
        shutil.rmtree(game_dir, ignore_errors=True)


PW_UDP, PW_WS, PW_RELAY = 47898, 47899, 47900


def password_checks():
    """A server with a config file: password, max players, and every Berlin composition
    repainted (a made-up repaint name: TRAIN_SPAWN carries it plus the base composition)."""
    check = H.check
    data = json.load(open(os.path.join(H.DATA_DIR, "MP_Data_Berlin.lua"), encoding="utf-8-sig"))    # JSON inside
    used = sorted({c for t in data["timetables"].values() for c in (t.get("trainCompositions") or {})})
    tmp = tempfile.mkdtemp(prefix="mp_pw_")
    cfg = os.path.join(tmp, "mp-server.toml")
    with open(cfg, "w", encoding="utf-8") as f:
        f.write('name = "Locked test"\nmap = "Berlin"\ncheck_map = false\npassword = "Gleis 3 ¾"\nmax_players = 3\nmin_mod_version = "99.1"\n'
                'afk_kick = 45\nidle_take_back = 0\nstrikes = 2\nstrike_pause = 5\nkeep_apart = false\n')
        for c in used:
            f.write(f'\n[repaints."{c}"]\n"Repaint_{c}" = 1\n')
    server = H.Proc("pw-server", [H.binary("mp-server"), "--config", cfg, "--port", str(PW_UDP), "--ws-port", str(PW_WS),
                                "--data-dir", H.DATA_DIR,
                                "--date", "2026-12-16", "--time", "07:00", "--timescale", "10"])
    relays = []
    try:
        print("== password server: config file")
        check(H.wait(60, lambda: server.has("WebSocket (mp-relay")), "server with config file up")
        check(server.has("Config: ") and server.has("'Locked test'") and server.has("max 3 players")
              and server.has("World starts 2026-12-16 07:00"), "name, map and max players from the config file")
        check(server.has("removed after 45 min without input") and server.has("not taken back (idle_take_back = 0)")
              and server.has("2 times in half an hour, then 5 min") and server.has("keep_apart = false"), "the rules from the config file")
        check(server.has("Repaints: ") and server.has("is not in the game data"),
              "repaints loaded; unknown repaint names reported")
        out = subprocess.run([H.binary("mp-launcher"), "info", f"127.0.0.1:{PW_WS}"], capture_output=True, text=True, timeout=30)
        info = json.loads(out.stdout.splitlines()[0]) if out.stdout else {}
        check(info.get("password") is True and info.get("name") == "Locked test", "server info says: password")

        def relay(port, *extra):
            r = H.Proc(f"relay{port}", [H.binary("mp-relay"), "--server", f"127.0.0.1:{PW_WS}", "--port", str(port), *extra])
            relays.append(r)
            check(H.wait(10, lambda: r.has("Relay on UDP")), f"relay on {port} up")
            return r

        print("== password server: relay without and with a wrong password")
        r1 = relay(PW_RELAY)
        c1 = client("Nopw", PW_RELAY)
        c1.ex("MP_Session:join()")
        H.run([c1], 4)
        check(c1.ev("MP_Session.state") != "connected", "no password: no join")
        check(H.wait(3, lambda: r1.has("this server needs a password"), [c1]), "relay reports: password needed")
        check(server.has("game traffic without logging in"), "server closed the connection")
        c1.ex("MP_Session:stop('test')")
        r1.stop()
        r2 = relay(PW_RELAY, "--password", "wrong")
        c2 = client("Wrong", PW_RELAY)
        c2.ex("MP_Session:join()")
        H.run([c2], 4)
        check(c2.ev("MP_Session.state") != "connected" and r2.has("login failed: wrong password"), "wrong password refused")
        c2.ex("MP_Session:stop('test')")
        r2.stop()

        print("== password server: right password, repaints")
        r3 = relay(PW_RELAY, "--password", "Gleis 3 ¾")
        c3 = client("Right", PW_RELAY)
        c3.ex("MP_Session:join()")
        H.run([c3], 10, lambda: c3.ev("MP_Session.role") is None)
        check("needs 99.1 or newer" in (c3.ev("MP_Session.lastStopReason") or ""), "min_mod_version in the config file: this mod is too old")
        c3.ex("MP_Config.MOD_VERSION = '99.1'; MP_Session:join()")
        check(H.run([c3], 10, lambda: c3.ev("MP_Session.state") == "connected"), "right password: joined through the relay")
        check(r3.has("connected to the server") and server.has("logged in"), "relay logged in")
        check(H.run([c3], 10, lambda: (c3.ev("MP_World.trainCount") or 0) > 5), "trains arrive")
        pairs = c3.ev("(function() local n, ok = 0, 0 for _, t in pairs(MP_World.trains) do n = n + 1 "
                      "if t.composition == 'Repaint_' .. tostring(t.baseComposition) then ok = ok + 1 end end "
                      "return ok .. '/' .. n end)()")
        ok, n = (int(x) for x in pairs.split("/"))
        check(n > 0 and ok == n, f"every train is its repaint, with the base composition as fallback ({pairs})")

        print("== password server: the game on the server's PC over UDP")
        c4 = client("Local", PW_UDP)
        c4.ex("MP_Config.MOD_VERSION = '99.2'; MP_Session:join()")
        check(H.run([c3, c4], 8, lambda: c4.ev("MP_Session.state") == "connected"), "the game on the server's PC (UDP) needs no login")
        out = subprocess.run([H.binary("mp-launcher"), "play", f"127.0.0.1:{PW_WS}", "--name", "L", "--no-game",
                              "--relay-port", "47901"], capture_output=True, text=True, timeout=30,
                             env={**os.environ, "MP_GAME_DIR": tmp, "MP_PASSWORD": ""})
        check("needs a password" in out.stdout, "launcher without a password stops before starting anything")

        print("== console: kick and ban")
        # what a player on the map would be asked with (MP_Session:lose)
        c3.ex("""local lose = MP_Session.lose
          function MP_Session:lose(reason, text, final) LOST = { text = text, final = final }; return lose(self, reason, text, final) end""")
        server.command('kick nobody')
        check(H.wait(3, lambda: server.has("No player 'nobody'"), [c3, c4]), "unknown player")
        server.command('kick "right" blocks the line')      # the name, case ignored
        check(H.run([c3, c4], 5, lambda: c3.ev("MP_Session.role") is None), "kicked player is out")
        check(c3.ev("MP_Session.lastStopReason") == "You were removed from this server: blocks the line", "and told why")
        check(c3.ev("LOST.final") is False, "offered to reconnect")
        check(H.wait(5, lambda: r3.has("session closed"), [c3, c4]) and c4.ev("MP_Session.state") == "connected",
              "its connection is closed, the other player stays")
        c3.ex("MP_Session:join()")
        check(H.run([c3, c4], 10, lambda: c3.ev("MP_Session.state") == "connected"), "may join again after a kick")
        server.command("ban Right 2h spam")
        check(H.run([c3, c4], 5, lambda: c3.ev("MP_Session.role") is None) and server.has("Banned Right by the player key")
              and c4.ev("MP_Session.state") == "connected", "a player with a local address is banned by the key")
        server.command("unban right")
        check(H.wait(3, lambda: server.has("right may join again"), [c3, c4]), "unban by name")
        c3.ex("MP_Session:join()")
        check(H.run([c3, c4], 10, lambda: c3.ev("MP_Session.state") == "connected"), "joined again")
        server.command("ban 127.0.0.1 2h spam")
        check(H.run([c3, c4], 5, lambda: c3.ev("MP_Session.role") is None), "banned address is out")
        check(c3.ev("LOST.final") is True, "not offered to reconnect")
        c3.ex("MP_Session:join()")
        H.run([c3, c4], 10, lambda: c3.ev("MP_Session.role") is None)
        reason = c3.ev("MP_Session.lastStopReason") or ""
        check("You are banned from this server for another 2 h: spam" in reason, f"and can't come back ({reason})")
        server.command("bans")
        server.command("unban 127.0.0.1")
        check(H.wait(3, lambda: server.has("127.0.0.1 may join again"), [c3, c4]) and server.has("another 2 h  spam"), "bans, unban")
        c3.ex("MP_Session:join()")
        check(H.run([c3, c4], 10, lambda: c3.ev("MP_Session.state") == "connected"), "joined again")

        print("== chat limit")
        for i in range(40):
            c3.ex(f'MP_Session:sendChat("x{i}")')
        H.run([c3, c4], 3)
        got = len(H.chats(c4, "x"))
        check(12 <= got <= 15, f"a flood of 40 messages is cut ({got} arrived)")
        check(len(H.chats(c3, "You are writing too fast")) == 1, "the writer is told once")

        print("== the server is closed")
        server.command("quit")
        check(H.run([c3, c4], 5, lambda: c3.ev("MP_Session.role") is None), "the player is told")
        check(c3.ev("LOST.text") == "$MP_Lost_ServerClosed" and c3.ev("LOST.final") is None, "offered to reconnect")
        for c in (c3, c4):
            c.ex("MP_Session:stop('test')")
    finally:
        for r in relays:
            r.stop()
        server.stop()
        shutil.rmtree(tmp, ignore_errors=True)


def main():
    check = H.check
    server = H.Proc("server", [H.binary("mp-server"), "--name", "Rust test", "--port", str(UDP_PORT), "--ws-port", str(WS_PORT),
                             "--data-dir", H.DATA_DIR, "--map", "Berlin",
                             "--date", "2026-12-16", "--time", "07:00", "--timescale", "10", "--max-players", "4"])
    relay = None
    try:
        check(H.wait(60, lambda: server.has("WebSocket (mp-relay")), "server up (UDP and WebSocket)")
        check(server.has("World starts 2026-12-16 07:00"), "world simulation runs")
        relay = H.Proc("relay", [H.binary("mp-relay"), "--server", f"127.0.0.1:{WS_PORT}", "--port", str(RELAY_PORT)])
        check(H.wait(10, lambda: relay.has("Relay on UDP")), "relay up")

        a, b = client("Anna", UDP_PORT), client("Bert", RELAY_PORT)
        clients = [a, b]
        a.ex("""seen = {}; local f = MP_World.onReliableMessage
          MP_World.onReliableMessage = function(self, t, d) seen[t] = (seen[t] or 0) + 1; return f(self, t, d) end""")

        print("== discovery and join: Anna over UDP, Bert through the relay")
        a.ex("MP_Session:join()")
        check(H.run(clients, 8, lambda: a.ev("MP_Session.state") == "connected"), "Anna joined directly")
        b.ex("MP_Session:join()")
        check(any("world time 2026-12-16 07:0" in line for line in a.logs()), "the join message shows the world's time")
        check(H.run(clients, 10, lambda: b.ev("MP_Session.state") == "connected"), "Bert joined through the relay")
        check(relay.has("connected to the server"), "relay opened a WebSocket session")
        check(server.has("Bert joined from") and server.has("(WebSocket"), "server sees Bert as a WebSocket peer")
        check(H.run(clients, 3, lambda: a.ev("#MP_Session.players") == 2 and b.ev("#MP_Session.players") == 2),
              "both player lists have 2 entries")

        print("== world: clock, trains, routes")
        check(H.run(clients, 5, lambda: (a.ev("MP_World:getTimeText()") or "").startswith("2026-12-16 07:")
                    and (b.ev("MP_World:getTimeText()") or "").startswith("2026-12-16 07:")), "both got the world clock")
        check(H.run(clients, 10, lambda: (a.ev("MP_World.trainCount") or 0) > 10), "Anna got the AI trains (world at x10)")

        def same_trains():
            ka = a.ev("(function() local r = {} for id in pairs(MP_World.trains) do r[#r+1] = id end table.sort(r) "
                      "return table.concat(r, ',') end)()")
            kb = b.ev("(function() local r = {} for id in pairs(MP_World.trains) do r[#r+1] = id end table.sort(r) "
                      "return table.concat(r, ',') end)()")
            return ka == kb and ka != ""
        check(H.run(clients, 5, same_trains), f"Bert (relay) has the same trains ({a.ev('MP_World.trainCount')})")

        identity = ("(function() local r = {} for id, t in pairs(MP_World.trains) do r[#r+1] = id .. '|' .. t.course .. '|' "
                    ".. t.cars:gsub('\\n', ' ') end table.sort(r) return table.concat(r, ';') end)()")
        check(H.run(clients, 5, lambda: a.ev(identity) == b.ev(identity)), "the same car and course numbers")
        rows = [r.split("|") for r in a.ev(identity).split(";")]
        check(all(int(course) > 0 for _, course, _ in rows), "every train has a course number")
        if server.has("No car numbers in this file"):
            print("  (no car numbers: the map was exported before 2026-12-21)")
        else:
            units = [d for _, _, cars in rows for d in cars.split() if d.startswith("unit=")]
            check(len(units) > 10 and len(set(units)) == len(units), f"every unit has its own number ({len(units)} units)")
        check(H.run(clients, 10, lambda: (a.ev("MP_World.routeCount") or 0) > 0 and (b.ev("MP_World.routeCount") or 0) > 0),
              "routes arrive")
        speeds = a.ev("(function() local n, t = 0, 0 for _, r in pairs(MP_World.routes) do t = t + 1 "
                      "if (r.speed or 0) > 0 then n = n + 1 end end return n .. '/' .. t end)()")
        print(f"   routes with a timetable speed limit: {speeds}")
        check(H.run(clients, 5, lambda: a.ev("(function() for _, t in pairs(MP_World.trains) do "
                                             "if (t.speed or 0) > 1 then return true end end return false end)()")),
              "train states: trains move")
        need = ["TRAIN_SPAWN", "TRAIN_STOP", "TRAIN_DEPART", "ROUTE_SET"]
        H.run(clients, 15, lambda: all(a.ev(f"seen[MP_Msg.{m}]") for m in need))
        counts = {m: a.ev(f"seen[MP_Msg.{m}] or 0") for m in need + ["ROUTE_CANCEL", "TRAIN_REMOVE"]}
        print(f"   world messages at Anna: {counts}")
        check(all(counts[m] > 0 for m in need), "spawns, stops, departures and routes arrive")

        print("== chat between UDP and WebSocket players, 30% loss at the clients, a long message")
        H.LOSS["value"] = 0.3
        long_text = ("Ä" * 20 + "x" * 150)[:170]      # 190 bytes: 2-byte length prefix
        for i in range(10):
            a.ex(f'MP_Session:sendChat("a{i}")')
            b.ex(f'MP_Session:sendChat("b{i}")')
            server.command(f"say s{i}")
            H.run(clients, 0.05)
        a.ex(f'MP_Session:sendChat("{long_text}")')
        H.run(clients, 6)
        H.LOSS["value"] = 0.0
        H.run(clients, 2)
        check(H.chats(b, "Ä") == [long_text], "long chat with umlauts arrived intact")
        check(H.chats(b, "a") == [f"a{i}" for i in range(10)], "Bert got Anna's chats in order")
        check(H.chats(a, "b") == [f"b{i}" for i in range(10)], "Anna got Bert's chats in order")
        check(H.chats(a, "s") == [f"s{i}" for i in range(10)] and H.chats(b, "s") == [f"s{i}" for i in range(10)],
              "both got the server's chats")
        check(a.ev("MP_Net:getPendingCount(MP_Session.server.connection)") == 0
              and b.ev("MP_Net:getPendingCount(MP_Session.server.connection)") == 0, "nothing unacked at the clients")

        print("== multiplayer game mode: started from the main menu with the server's world")
        check(a.ev("g_scenario ~= nil and g_scenario.isMultiplayer == true") and b.ev("g_scenario ~= nil and g_scenario.isMultiplayer == true"),
              "both clients started the multiplayer scenario")
        check(server.has("Anna is loading the map") and server.has("Bert is loading the map"), "server knows both are loading")
        check(a.ev("g_scenario.mapName") == "Berlin" and a.ev("g_scenario.isLoading") is True, "on the server's map, loading")
        a.ex("g_scenario:registerTimetables()")
        check(a.ev("g_scenario.map.registeredFor == g_scenario.gameConfig.date and g_scenario.map.registeredCC == g_scenario.controlCenter"),
              "timetables registered for the server's date")
        check(a.ev("g_scenario.controlCenter:_spawnTrainForTimetableAsync({}, 1) == nil"), "AI spawning switched off")
        titles = a.ev("(function() local r = {} for _, x in ipairs(g_scenario.freePlay:getMenuActions()) do r[#r+1] = x.title end "
                      "return table.concat(r, ',') end)()")
        check(titles == "$SSB_FreePlay_Menu_Teleport,$SSB_FreePlay_Menu_AuxCableTake,$SSB_FreePlay_Menu_HandOverService,$MP_Menu_Players,$MP_Menu_Server",
              f"sandbox menu, no train taken over: teleport, aux cable, hand over service (locked), players, server ({titles})")
        a.ex("local acts = g_scenario.freePlay:getMenuActions(); acts[#acts].callback()")
        info = a.ev("g_scenario.freePlay.popupText") or ""
        print("   " + info.replace("\n", "\n   "))
        check(info.startswith("Rust test") and "Map: Berlin" in info and "World time: 2026-12-16 " in info
              and "Weather: " in info and "Trains: " in info and "on foot" in info and f"Mod version: {a.ev('MP_Config.MOD_VERSION')} (protocol {a.ev('MP_Config.PROTOCOL_VERSION')})" in info,
              "server tile: name, map, time, weather, trains, you, protocol")
        a.ex("local acts = g_scenario.freePlay:getMenuActions(); acts[#acts - 1].callback()")
        check(a.ev("g_scenario.freePlay.popupText:find('Anna (you)', 1, true) ~= nil")
              and a.ev("g_scenario.freePlay.popupText:find('Bert', 1, true) ~= nil"), "player list tile")
        a.ex("g_scenario.freePlay:openWorldControl()")
        check(a.ev("g_scenario.freePlay.worldControlOpened") is None and a.ev("g_scenario.freePlay.lastMessage") == "$MP_NotInMultiplayer",
              "world control blocked with a message")
        a.ex("g_scenario.environment = FakeEnvironment:new(); g_scenario.isLoading = false; g_scenario:onScenarioStarted()")
        check(a.ev("g_scenario.baseStarted") is True and a.ev("g_scenario.spawnedAt") == "Alex", "player spawned on foot at the first station")
        check(abs(a.ev("g_scenario.environment.time - MP_World:getOSTime()")) < 2
              and a.ev("os.date('%Y-%m-%d', g_scenario.environment.time)") == "2026-12-16", "game clock set to the world clock")
        check(a.ev("g_scenario.environment.situation") is not None and a.ev("g_scenario.environment.duration") == float("inf"), "server weather set, no random changes")
        H.run(clients, 2)
        check(not server.has("Anna is playing"), "the level is still streamed in: Anna still counts as loading")
        a.ex("g_scenario.hasGameStarted = true")
        check(H.wait(3, lambda: server.has("Anna is playing"), clients), "Anna playing: normal timeout again")
        a.ex("g_scenario.environment.time = g_scenario.environment.time - 100; g_scenario:update(1.5)")
        check(abs(a.ev("g_scenario.environment.time - MP_World:getOSTime()")) < 2, "clock drift corrected")
        a.ex("GameplayStatics.setIsPaused(true)")
        check(a.ev("GameplayStatics.getIsPaused()") is False, "pause menu doesn't pause the world")
        b.ex("GameplayStatics.setIsPaused(true)")
        check(b.ev("GameplayStatics.getIsPaused()") is True, "while loading, the game may still pause")
        b.ex("GameplayStatics.setIsPaused(false)")

        print("== take-over through the relay")
        for c in clients:
            c.ex('''MP_Takeover.startDriving = function(self, p) self.granted = p.trainId end
              tfp = { msgs = {}, showMessage = function(fp, t) table.insert(fp.msgs, t) end }
              tcab = { currentUser = "player", setCurrentUser = function(c, u) c.currentUser = u end }''')
        granted = None
        b.ex("MP_Takeover:request(next(MP_World.trains), tfp, tcab)")
        check(H.run(clients, 3, lambda: "still loading" in (b.ev("tfp.msgs[1] or ''") or "")) and b.ev("MP_Takeover.granted") is None,
              "Bert's map is still loading: no train for them")
        b.ex("MP_Session:setLoading(false)")
        check(H.wait(3, lambda: server.has("Bert is playing"), clients), "Bert playing")
        for _ in range(5):
            tid = b.ev("(function() for id, t in pairs(MP_World.trains) do "
                       "if t.doors == 'open' and not t.hidden then return id end end end)()")
            if tid is None:
                H.run(clients, 2)
                continue
            b.ex(f"MP_Takeover.granted = nil; tfp.msgs = {{}}; MP_Takeover:request({tid}, tfp, tcab)")
            if H.run(clients, 3, lambda: b.ev("MP_Takeover.granted") is not None):
                granted = tid
                break
        check(granted is not None, f"Bert took over train {granted}")
        bert_id = b.ev("MP_Session.server.playerId")
        if granted is not None:
            check(H.run(clients, 3, lambda: a.ev(f"MP_World.trains[{granted}].driverId") == bert_id),
                  "Anna sees Bert drive it")
            a.ex(f"MP_Takeover:request({granted}, tfp, tcab)")
            check(H.run(clients, 3, lambda: "already driven" in (a.ev("tfp.msgs[1] or ''") or "")),
                  "Anna may not take it")
            seg, dist = b.ev(f"MP_World.trains[{granted}].segment"), b.ev(f"MP_World.trains[{granted}].distance")
            for i in range(5):
                b.ex(f"MP_Net:send(MP_Session.server.connection, MP_Msg.PLAYER_TRAIN, "
                     f"{{ trainId = {granted}, segment = {seg}, distance = {dist + i * 0.85}, speed = 8.5, doors = 1 }})")
                H.run(clients, 0.1)
            check(H.run(clients, 3, lambda: abs((a.ev(f"MP_World.trains[{granted}].speed") or 0) - 8.5) < 0.01),
                  "Bert's position reports reach the server and Anna")
            door_msg = ("MP_Net:send(MP_Session.server.connection, MP_Msg.PLAYER_DOORS, { trainId = %d, seq = %%d, "
                        "segment = 4321, distance = 77.25, cars = { { unlocked = 1, left = %%d, right = 0 }, "
                        "{ unlocked = 0, left = 0, right = 0 } } })" % granted)
            mirror = f"MP_World.trains[{granted}].doorMirror"
            b.ex(door_msg % (1, 6))
            check(H.run(clients, 3, lambda: a.ev(f"{mirror} ~= nil and {mirror}.cars[1].left == 6")),
                  "Bert's doors reach Anna (relay -> Rust server -> UDP)")
            check(abs((a.ev(f"{mirror}.distance") or 0) - 77.25) < 0.01 and a.ev(f"{mirror}.segment") == 4321
                  and a.ev(f"#{mirror}.cars") == 2 and a.ev(f"{mirror}.cars[1].unlocked") == 1, "  all fields")
            b.ex(door_msg % (3, 1))
            H.run(clients, 0.5)
            b.ex(door_msg % (2, 7))
            H.run(clients, 0.5)
            check(a.ev(f"{mirror}.seq") == 3 and a.ev(f"{mirror}.cars[1].left") == 1, "  a late, older state doesn't win")
            a.ex(door_msg.replace("seq = %d", "seq = 9") % 3)
            H.run(clients, 0.5)
            check(a.ev(f"{mirror}.seq") == 3, "  Anna can't send doors for Bert's train")
            a.ex(f"{mirror} = nil")
            check(H.run(clients, 3, lambda: a.ev(f"{mirror} ~= nil and {mirror}.seq == 3")), "  the server repeats them")
            # lights and cabs (v12): only what Anna says she sees
            veh_msg = ("MP_Net:sendReliable(MP_Session.server.connection, MP_Msg.PLAYER_VEHICLE, { trainId = %d, "
                       "level = %%d, entries = { { car = 1, key = '%%s', num = %%s, text = '%%s' } } })" % granted)
            interest = ("MP_Net:sendReliable(MP_Session.server.connection, MP_Msg.INTEREST, "
                        "{ trains = { { id = %d, level = %%d } } })" % granted)
            vm = f"MP_World.trains[{granted}].vehicleMirror"
            b.ex(veh_msg % (1, "hF1", 3, ""))
            b.ex(veh_msg % (2, "kF1:i:reverser", 2, ""))
            b.ex(veh_msg % (1, "pis", 5, "S9\\nSonderzug"))
            H.run(clients, 1)
            check(a.ev(f"{vm} == nil"), "Bert's lights don't reach Anna while she sees nothing of the train")
            a.ex(interest % 1)
            check(H.run(clients, 3, lambda: a.ev(f"{vm} ~= nil and {vm}[1][1] ~= nil and {vm}[1][1].hF1 ~= nil")),
                  "Anna comes near: she gets the outside")
            check(a.ev(f"{vm}[1][1].hF1.num") == 3 and a.ev(f"{vm}[1][1].pis.text") == "S9\nSonderzug"
                  and a.ev(f"{vm}[2][1] == nil"), "  values kept by the server, no cabs")
            # both know the server's clock, each by its own pings
            off = a.ev("MP_Session:serverNow()") - b.ev("MP_Session:serverNow()")
            check(abs(off) < 40, f"Anna and Bert agree on the server's clock ({off:.1f} ms)")
            # a position report is passed on at once, with its time, not at the next tick
            a.ex("""motions = {}
              local onMessage = MP_World.onMessage
              MP_World.onMessage = function(w, t, d)
                if t == MP_Msg.TRAIN_MOTION then table.insert(motions, { late = MP_Session:ageOf(d.time), distance = d.distance, accel = d.accel }) end
                return onMessage(w, t, d)
              end""")
            for i in range(20):
                b.ex(f"MP_Net:send(MP_Session.server.connection, MP_Msg.PLAYER_TRAIN, {{ trainId = {granted}, segment = {seg}, "
                     f"distance = {dist + 3.4 + i * 0.05}, speed = 1, doors = 1, time = MP_Session:serverNow(), accel = 0.5 }})")
                H.run(clients, 0.05)
            H.run(clients, 0.3)
            late = sorted(m.late for m in a.L.globals().motions.values())
            check(len(late) >= 18 and late[len(late) // 2] < 0.1, f"Bert's train moves on Anna's screen at once ({len(late)} of 20, "
                  f"typically {late[len(late) // 2] * 1000 if late else 0:.0f} ms old)")
            check(late and abs(a.ev("motions[#motions].distance") - (dist + 3.4 + 19 * 0.05)) < 0.01 and a.ev("motions[#motions].accel") == 0.5, "  all fields")
            # the horn: two quick presses in one message stay two
            b.ex("MP_Net:sendReliable(MP_Session.server.connection, MP_Msg.PLAYER_VEHICLE, { trainId = %d, level = 1, entries = { "
                 "{ car = 1, key = 'horn', num = 1, text = '' }, { car = 1, key = 'horn', num = 0, text = '60' }, "
                 "{ car = 1, key = 'horn', num = 1, text = '' }, { car = 1, key = 'horn', num = 0, text = '90' } } })" % granted)
            horns = f"MP_World.trains[{granted}].horns"
            check(H.run(clients, 3, lambda: a.ev(f"{horns} ~= nil and #{horns}[1].queue == 2"))
                  and a.ev(f"{horns}[1].queue[1].length") == 0.06 and a.ev(f"{horns}[1].queue[2].length") == 0.09,
                  "Bert's two quick presses of the horn are two for Anna")
            a.ex(interest % 2)
            check(H.run(clients, 3, lambda: a.ev(f"{vm}[2][1] ~= nil and {vm}[2][1]['kF1:i:reverser'] ~= nil")),
                  "  closer: the cabs too")
            b.ex(veh_msg % (1, "hF1", 2, ""))
            check(H.run(clients, 3, lambda: a.ev(f"{vm}[1][1].hF1.num") == 2), "  changes follow")
            # what is announced, and the clips of a stop with its own (MP_Announcements)
            b.ex(veh_msg % (3, "say", 5, "inside|hhaIbisRoutes|10|mods.Hochbahn_U3Ansagen|R|b|U3|1|BA|1|A\\n/A/B.B"))
            ev = f"MP_World.trains[{granted}].vehicleEvents"
            check(H.run(clients, 3, lambda: a.ev(f"{ev} ~= nil and {ev}[1].key == 'say' and {ev}[1].num == 5 and "
                                                 f"{ev}[1].text == 'inside|hhaIbisRoutes|10|mods.Hochbahn_U3Ansagen|R|b|U3|1|BA|1|A\\n/A/B.B'")),
                  "  an announcement reaches Anna as it was sent")
            a.ex(veh_msg % (1, "hF1", 9, ""))
            H.run(clients, 0.5)
            check(a.ev(f"{vm}[1][1].hF1.num") == 2, "  Anna can't send for Bert's train")
            # a passenger's click (v25): to the driver, only from somebody at the train
            b.ex("""uses = {}; local f = MP_World.onReliableMessage
              MP_World.onReliableMessage = function(self, t, d) if t == MP_Msg.TRAIN_USE then table.insert(uses, d) end return f(self, t, d) end""")
            use = ("MP_Net:sendReliable(MP_Session.server.connection, MP_Msg.PLAYER_USE, "
                   "{ trainId = %d, car = 1, kind = %%d, side = %%d, index = %%d, state = %%d })" % granted)
            a.ex(use % (1, 1, 2, 1))
            H.run(clients, 0.5)
            check(b.ev("#uses") == 0, "Anna isn't at the train: her click on a door goes nowhere")
            a.ex(f"testReport = {{ state = 2, x = 0, y = 0, z = 0, yaw = 0, trainId = {granted}, car = 1, lx = 0, ly = 0, lz = 0, lyaw = 0 }}")
            a.ex("MP_Avatars.capture = function() local r = {} for k, v in pairs(testReport) do r[k] = v end return r end")
            H.run(clients, 1)
            a.ex(use % (1, 2, 2, 1))        # not unlocked on that side
            a.ex(use % (1, 1, 2, 1))
            check(H.run(clients, 3, lambda: b.ev("#uses") == 1) and b.ev("uses[1].side") == 1 and b.ev("uses[1].index") == 2
                  and b.ev("uses[1].kind") == 1 and b.ev("uses[1].state") == 1 and b.ev("uses[1].car") == 1,
                  "she rides in it: Bert gets the click on the unlocked side, not the one on the locked side")
            b.ex(f"MP_Net:sendReliable(MP_Session.server.connection, MP_Msg.HANDBACK, {{ trainId = {granted} }})")
            check(H.run(clients, 3, lambda: a.ev(f"MP_World.trains[{granted}] == nil or MP_World.trains[{granted}].driverId == nil")),
                  "handed back")
            check(a.ev(f"MP_World.trains[{granted}] == nil or MP_World.trains[{granted}].doorMirror == nil"),
                  "  no more of Bert's doors")
            check(a.ev(f"MP_World.trains[{granted}] == nil or MP_World.trains[{granted}].vehicleMirror == nil"),
                  "  nor his lights and cabs")

        print("== avatars (v13): only to players near, looks to everyone")
        anna_id, bert_id = a.ev("MP_Session.server.playerId"), b.ev("MP_Session.server.playerId")
        for c, x in ((a, 100), (b, 300)):
            c.ex(f"""testReport = {{ state = 1, x = {x}, y = 0, z = 0, yaw = 0 }}
              MP_Avatars.capture = function() local r = {{}} for k, v in pairs(testReport) do r[k] = v end return r end""")
        a.ex('g_scenario.player = { characterData = { contentName = "MH_Sarah" } }')
        last_x = lambda c, pid: c.ev(f"(function() local r = MP_Avatars.remotes[{pid}] "
                                     f"return r and r.samples[#r.samples] and r.samples[#r.samples].world.x end)()")
        check(H.run(clients, 3, lambda: last_x(b, anna_id) == 100 and last_x(a, bert_id) == 300),
              "200 m apart: each sees the other (Bert through the relay)")
        check(H.run(clients, 3, lambda: b.ev(f"MP_Avatars.looks[{anna_id}]") == "MH_Sarah"), "Anna's character reaches Bert")
        check(server.has("Anna appears as MH_Sarah"), "  the server logs it")
        b.ex("testReport.state = 2; testReport.trainId = 77; testReport.car = 3; testReport.lx = 4.5; testReport.lyaw = -90")
        last = lambda c, pid, k: c.ev(f"(function() local r = MP_Avatars.remotes[{pid}] "
                                      f"return r and r.samples[#r.samples] and r.samples[#r.samples].{k} end)()")
        check(H.run(clients, 3, lambda: last(a, bert_id, "trainId") == 77 and last(a, bert_id, "car") == 3
                    and last(a, bert_id, "place.x") == 4.5 and last(a, bert_id, "yaw") == -90),
              "Bert rides in a train: train, car and place in the car arrive")
        b.ex("testReport = { state = 1, x = 1000, y = 0, z = 0, yaw = 0 }")
        H.run(clients, 1)
        a.ex("testReport.x = 110")
        H.run(clients, 1.5)
        check(last_x(b, anna_id) == 100 and last_x(a, bert_id) != 1000, "900 m apart: no more updates either way")
        place_x = lambda c, pid: c.ev(f"(function() for _, p in ipairs(MP_World.places) do if p.id == {pid} then return p.x end end end)()")
        check(H.run(clients, 4, lambda: place_x(a, bert_id) == 1000 and place_x(b, anna_id) == 110),
              "  but both still hear where the other is, for the track plan")
        b.ex("testReport.x = 400")
        check(H.run(clients, 3, lambda: last_x(b, anna_id) == 110 and last_x(a, bert_id) == 400),
              "near again: updates again")
        b.ex('g_scenario = g_scenario or {}; g_scenario.player = { characterData = { contentName = "MH_Lucas" } }')
        check(H.run(clients, 3, lambda: a.ev(f"MP_Avatars.looks[{bert_id}]") == "MH_Lucas"), "Bert's character reaches Anna")
        server.command("status")
        check(H.wait(3, lambda: server.has("Avatars: 2 placed"), clients), "status counts the avatars")

        print("== console")
        server.command("status")
        check(H.wait(3, lambda: server.has("2/4 players"), clients), "status command")
        server.command("weather Thunderstorm")
        check(H.run(clients, 3, lambda: b.ev("MP_World.clock.weather") == 8), "weather change reaches the relay client")

        print("== leave, rejoin")
        a.ex('MP_Session:stop("test")')
        check(H.wait(3, lambda: server.has("Anna left."), clients), "server dropped Anna on LEAVE")
        a.ex("MP_Session:join()")
        check(H.run(clients, 8, lambda: a.ev("MP_Session.state") == "connected"), "Anna rejoined (new socket, new port)")
        a.ex('MP_Session:sendChat("after-rejoin")')
        check(H.run(clients, 2, lambda: H.chats(b, "after") == ["after-rejoin"]), "reliable channel works after rejoin")
        check(H.run(clients, 5, lambda: (a.ev("MP_World.trainCount") or 0) > 10), "rejoined client got the trains again")
        check(H.run(clients, 3, lambda: a.ev(f"MP_Avatars.looks[{bert_id}]") == "MH_Lucas"),
              "rejoined: Anna gets Bert's character again (the server keeps the looks)")
        check(H.run(clients, 3, lambda: b.ev(f"MP_Avatars.looks[{a.ev('MP_Session.server.playerId')}]") == "MH_Sarah"),
              "  and Bert gets Anna's under her new player id")

        print("== relay gone: the server drops the WebSocket player")
        relay.stop()
        relay = None
        check(H.wait(5, lambda: server.has("Bert disconnected"), [a]), "server noticed the closed WebSocket")
        check(H.run([a], 3, lambda: a.ev("#MP_Session.players") == 1), "Anna's player list down to 1")

        print("== client crash, server timeout")
        d = client("Dora", UDP_PORT)
        d.ex("MP_Session:join()")
        check(H.run([a, d], 8, lambda: d.ev("MP_Session.state") == "connected"), "Dora joined")
        check(H.wait(3, lambda: server.has("Dora is loading the map"), [a, d]), "Dora is loading the map")
        d.frozen = True                # the game stalls while loading the map
        H.run([a], 12)
        check(not server.has("Dora timed out"), "server keeps a client that is loading the map (> 10 s silent)")
        d.frozen = False
        H.run([a, d], 0.5)
        check(d.ev("MP_Session.state") == "connected", "client doesn't count its own stall as the server's silence")
        d.ex("MP_Session:setLoading(false)")
        check(H.wait(3, lambda: server.has("Dora is playing"), [a, d]), "Dora playing")
        d.ex('''MP_Takeover.startDriving = function(self, p) self.granted = p.trainId end
          tfp = { msgs = {}, showMessage = function(fp, t) table.insert(fp.msgs, t) end }
          tcab = { currentUser = "player", setCurrentUser = function(c, u) c.currentUser = u end }''')
        dora_train = None
        for _ in range(5):
            tid = d.ev("(function() for id, t in pairs(MP_World.trains) do "
                       "if t.doors == 'open' and not t.hidden and t.driverId == nil then return id end end end)()")
            if tid is not None:
                d.ex(f"MP_Takeover.granted = nil; MP_Takeover:request({tid}, tfp, tcab)")
                if H.run([a, d], 3, lambda: d.ev("MP_Takeover.granted") is not None):
                    dora_train = tid
                    break
            H.run([a, d], 2)
        check(dora_train is not None and H.run([a, d], 3, lambda: a.ev(f"MP_World.trains[{dora_train}].driverId") is not None),
              f"Dora drives train {dora_train}")
        d.frozen = True
        check(H.wait(15, lambda: server.has("Dora timed out."), [a]), "server timed out Dora")
        check(dora_train is not None and H.run([a], 3, lambda: a.ev(f"MP_World.trains[{dora_train}] == nil "
                                                              f"or MP_World.trains[{dora_train}].driverId == nil")),
              "Anna sees her train back in the server's hands")
        check(H.run([a], 3, lambda: a.ev("#MP_Session.players") == 1), "Anna's player list down to 1")

        print("== protocol mismatch")
        c = client("Carl", UDP_PORT)
        c.ex("MP_Config.PROTOCOL_VERSION = 99; MP_Session:join()")
        H.run([a, c], 5, lambda: c.ev("MP_Session.role") is None)
        check(c.ev("MP_Session.role") is None and any("rotocol" in l for l in c.logs()), "mismatching client refused")
        check("server is older" in c.ev("MP_Session.lastStopReason"), "a newer mod: the server has to be updated")
        check("too old" in c.ev("MP_Session.protocolMismatchText(100)"), "an older mod: the player has to update")

        print("== mod too old")
        check(server.has(f"mod {a.ev('MP_Config.MOD_VERSION')})"), "the log says which mod Anna has")
        for old in ("0.8.9", ""):
            c = client("Olga", UDP_PORT)
            c.ex(f"MP_Config.MOD_VERSION = '{old}'; MP_Session:join()")
            H.run([a, c], 6, lambda: c.ev("MP_Session.role") is None)
            check(c.ev("MP_Session.role") is None and "is too old, this server needs" in (c.ev("MP_Session.lastStopReason") or ""),
                  f"mod '{old}' refused: {c.ev('MP_Session.lastStopReason')}")
        check(not server.has("Olga joined"), "Olga never joined")

        # the next checks don't run Anna's game: back to loading, so the server keeps her
        a.ex("g_scenario.hasGameStarted = false; MP_Session:setLoading(true)")
        check(H.wait(3, lambda: server.count("Anna is loading the map") == 2, [a]), "Anna loading again")
        launcher_checks(server, a)
        password_checks()

        print("== shutdown")
        # Anna was not polled during the password checks: empty her socket first, or the
        # server's LEAVE may be dropped by a full receive buffer (a real game reads every frame)
        H.run([a], 1)
        server.command("quit")
        check(H.run([a], 5, lambda: a.ev("MP_Session.role") is None), "Anna noticed the server shutdown")
        check(H.wait(5, lambda: server.p.poll() is not None), "server exited")
        check(server.p.returncode == 0, f"exit code 0 ({server.p.returncode})")

        print("== no server")
        a.ex("MP_Session:join()")
        check(H.run([a], 6, lambda: a.ev("MP_Session.role") is None), "client gives up when no server answers")
    finally:
        if relay is not None:
            relay.stop()
        server.stop()

    return H.result()


if __name__ == "__main__":
    sys.exit(main())
