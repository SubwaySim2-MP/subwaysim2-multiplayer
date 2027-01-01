"""The check of a map mod's version: the mod's real Lua client (MP_MapCheck.lua) against the
Rust server (mapcheck.rs), on a small made-up map of a mod. Players with the server's map,
with other timetables, with another track, with other signals, and without the map.

  cargo build                          (debug build is enough)
  pip install lupa
  python tests/test_mapcheck.py [-v] [--release]
"""
import copy
import json
import os
import shutil
import subprocess
import sys
import tempfile

import harness as H

UDP_PORT, WS_PORT = 47904, 47905
MAP_NAME = "mods.TestMod.Test"
TEST_MAP = os.path.join(H.ROOT, "mp-server", "tests", "data", "MP_Map_Berlin_Test.lua")

# the map as the game has it, from the export's data: timetables, track, signals
GAME_MAP = r'''
local name = ...
map = map or {}
map.timetables, map.segments, map.signals = {}, {}, {}
Vector2 = { new = function(_, x, y) return { x = x, y = y } end }
function addTimetable(t) table.insert(map.timetables, t) end
function addSegment(id, s) map.segments[id] = s end
function addSignal(id, segment, main)
  map.signals[id] = { persistentId = id, segmentId = segment, getIsAutoBlockEnabled = main and function() return false end or nil }
end
local class = Class("ModMap")
function class:new()
  map.created = (map.created or 0) + 1
  return setmetatable({ timetables = map.timetables, stations = {} }, class._mt)
end
local get = g_contentManager.getDataTable
g_contentManager.getDataTable = function(self, kind, prefix, wanted)
  if kind == "map" and wanted == name then return { contentName = name, title = name, class = class } end
  return get(self, kind, prefix, wanted)
end
RailwaySystem = {
  isRailwaySystemPresent = function() return false end,  -- keeps the trains and signals of the other scripts out
  getBounds = function() return { x = 0, y = 0 }, { x = 160, y = 50 } end,
  -- one direction only, in no order: the other one comes from flipSegment
  getSegmentIds = function()
    local ids = {}
    for id, s in pairs(map.segments) do if s.reverse == nil or id > s.reverse then table.insert(ids, id) end end
    return ids
  end,
  flipSegment = function(id, distance) return map.segments[id].reverse, map.segments[id].length - distance end,
  getSegmentLength = function(id) return map.segments[id].length end,
  getNextSegments = function(id) return map.segments[id].next end,
}
-- the map has loaded
function loaded()
  g_controlCenter = { getAreSignalsRegistered = function() return true end, getStaticSignals = function() return map.signals end }
  g_scenario.isLoading, g_scenario.hasGameStarted = false, true
end
'''


# the game's dialogue box, which MP_GameMode opens in the running map
DIALOG = r'''
SSB_DialogueBox = {}
g_GUI = { showPopup = function()
  return { init = function(_, text, buttons) popup, popupButtons = text, table.concat(buttons, " ") end }
end }
'''


def lua(v):
    if v is None:
        return "nil"
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, (int, float)):
        return repr(v)
    if isinstance(v, str):
        return json.dumps(v, ensure_ascii=False)
    if isinstance(v, list):
        return "{" + ", ".join(lua(x) for x in v) + "}"
    return "{" + ", ".join(f"[{lua(k)}] = {lua(x)}" for k, x in v.items() if x is not None) + "}"


def stops_of(data, tt):
    stops = tt.get("stops") or []
    if isinstance(stops, dict):
        stops = data["stopLists"][str(stops["$stops"])]
    return stops


def install_map(ex, name, data, track):
    """The game's map for a client: `ex(code, *args)` runs Lua in it."""
    ex(GAME_MAP, name)
    lists = {}
    code = []
    for tid in data["schedule"]:
        tt = data["timetables"][str(tid)]
        stops = [{"station": {"nameShort": s["station"]["$station"]}, "platform": s.get("platform"),
                  "departure": s.get("departure")} for s in stops_of(data, tt)]
        key = lua(stops)
        if key not in lists:              # trips share their stop list, as in the game
            lists[key] = len(lists) + 1
            ex(f"stopLists = stopLists or {{}}; stopLists[{lists[key]}] = {key}")
        fields = {k: tt.get(k) for k in ("line", "departureTime", "dayMask", "isServiceRun")}
        code.append(f"addTimetable((function() local t = {lua(fields)}; t.stops = stopLists[{lists[key]}]; return t end)())")
    for s in track["segments"]:
        code.append(f"addSegment({s['id']}, {lua({'length': s['length'], 'reverse': s.get('reverse'), 'next': s.get('next') or []})})")
    for s in track["signals"]:
        code.append(f"addSignal({lua(s['id'])}, {lua(s.get('segment'))}, {lua('autoBlock' in s)})")
    for i in range(0, len(code), 500):
        ex("\n".join(code[i:i + 500]))


def test_data():
    """Exports of a made-up mod's map: the export test's network and a few timetables."""
    with open(TEST_MAP, encoding="utf-8-sig") as f:
        track = json.load(f)
    track["mapName"] = MAP_NAME
    stops = [{"station": {"$station": "Xs"}, "platform": "1", "departure": 0},
             {"station": {"$station": "Straße"}, "platform": 2, "departure": 2.5}]
    timetables = {str(i): {"id": i, "line": line, "departureTime": t, "dayMask": mask, "stops": {"$stops": 1},
                           "trainCompositions": {}, "isServiceRun": service}
                  for i, (line, t, mask, service) in enumerate([("U1", 300, 62, False), ("U1", 310.25, 62, False),
                                                                ("", 1445, None, True)], 1)}
    data = {"format": "SWS2_Multiplayer.gamedata", "version": 1, "mapName": MAP_NAME, "levelName": "Test",
            "importedAt": "2026-12-25", "mapPlugin": {"kind": "mod", "name": "TestMod"}, "map": {}, "lines": {},
            "stations": {"Xs": {}, "Straße": {}}, "schedule": [1, 2, 3], "dayPlans": {str(d): [] for d in range(1, 8)},
            "compositions": {}, "timetables": timetables, "stopLists": {"1": stops}, "interlockingSystem": None,
            "interlockings": {}, "enums": {}, "warnings": []}
    return data, track


def start_server(folder, *extra, map_name=MAP_NAME):
    server = H.Proc("server", [H.binary("mp-server"), "--port", str(UDP_PORT), "--ws-port", str(WS_PORT), "--data-dir", folder,
                               "--map", map_name, "--date", "2026-12-16", "--time", "05:00", *extra])
    H.check(H.wait(20, lambda: server.has("WebSocket (mp-relay")), "server up")
    return server


def client(name, data=None, track=None, map_name=MAP_NAME, build=None):
    c = H.Client(name, UDP_PORT)
    if data is not None:
        install_map(c.L.execute, map_name, data, track)
    if build is not None:
        c.ex(f"g_buildVersion = '{build}'")
    return c


def join(c):
    c.ex("MP_Session:join()")
    H.run([c], 8, lambda: c.ev("MP_Session.state") == "connected" or c.ev("MP_Session.role") is None)
    return c.ev("MP_Session.state") == "connected"


def load(c):
    """Lets the client load the map; still in the session after its track was checked?"""
    H.run([c], 5, lambda: c.ev("g_scenario ~= nil"))
    c.ex(DIALOG + "loaded()")
    H.run([c], 1.5, lambda: c.ev("MP_Session.role") is None)
    return c.ev("MP_Session.state") == "connected"


def asked(c):
    """The buttons of the dialog about the ended session, once it is up."""
    H.run([c], 1, lambda: c.ev("popup ~= nil"))
    return c.ev("popupButtons")


def reason(c):
    return c.ev("MP_Session.lastStopReason") or ""


def leave(c):
    c.ex("if MP_Session.role ~= nil then MP_Session:stop('test') end")


def game_map(folder, data, track):
    """The game's own maps: the contents count, not the build or branch."""
    check = H.check
    print("== a map of the game")
    name = "Testmap"
    data, track = copy.deepcopy(data), copy.deepcopy(track)
    data.update(mapName=name, mapPlugin=None, gameVersion="df3001-Steam")
    track["mapName"] = name
    folder = os.path.join(folder, "game")
    os.makedirs(folder)
    for kind, content in (("Data", data), ("Map", track)):
        with open(os.path.join(folder, f"MP_{kind}_{name}.lua"), "w", encoding="utf-8") as f:
            json.dump(content, f, ensure_ascii=False)
    server = start_server(folder, map_name=name)

    def player(who, d=data, t=track, build="df3001"):
        return client(who, d, t, name, build)
    try:
        check(server.has("Map Testmap, exported with game df3001: players need the same version"), "the server says what it checks")
        for who, build in (("Lena", "df3001"), ("Mia", "df2997-Steam")):
            c = player(who, build=build)
            check(join(c) and load(c) and c.ev("MP_Session.server.trackChecked") is True, f"the same map, game {build}: may play {reason(c)}")
            check(not server.has(f"{who}: "), "  nothing to complain about")
            leave(c)

        other = copy.deepcopy(data)
        other["timetables"]["2"]["departureTime"] += 1
        c = player("Nora", other, build="df2997")
        check(not join(c) and "your game is df2997, the server's map is from df3001" in reason(c), reason(c))

        mains = [s for s in track["signals"] if "autoBlock" in s]
        check(len(mains) > 0, f"{len(mains)} main signals of {len(track['signals'])}")
        fewer, signs, tracks = (copy.deepcopy(track) for _ in range(3))
        fewer["signals"] = [s for s in track["signals"] if s is not mains[0]]
        next(s for s in tracks["segments"] if s["id"] == 1)["length"] += 5
        signs["signals"].append({"id": "Construction sign", "segment": 1})
        c = player("Olga", t=fewer, build="df2997")
        check(join(c) and load(c), f"a main signal less (the U4's DLC), older game: may stay {reason(c)}")
        check(H.wait(3, lambda: server.has("Olga: the track is the same"), [c]), "  noted in the server's log")
        leave(c)
        c = player("Pia", t=tracks, build="df2997")
        check(join(c) and not load(c) and "the tracks differ" in reason(c), f"older game: {reason(c)[:90]}")
        c = player("Pia2", t=tracks)
        check(join(c) and load(c), "  the same game (a DLC, the date): may stay")
        check(H.wait(3, lambda: server.has("Pia2: the"), [c]), "  noted in the server's log")
        leave(c)
        c = player("Rita", t=signs, build="df2997")
        check(join(c) and load(c), "another sign in an older game: only main signals count")
        leave(c)
        c = player("Sara")
        c.ex("MP_MapCheck.forJoin = function() return '' end")
        check(join(c) and server.has("Testmap is not checked"), "an older multiplayer mod may join, noted in the log")
        leave(c)
    finally:
        server.stop()


def main():
    check = H.check
    data, track = test_data()
    folder = tempfile.mkdtemp(prefix="mp_mapcheck_")
    for kind, content in (("Data", data), ("Map", track)):
        with open(os.path.join(folder, f"MP_{kind}_{MAP_NAME.replace('.', '_')}.lua"), "w", encoding="utf-8") as f:
            json.dump(content, f, ensure_ascii=False)
    server = start_server(folder)
    try:
        print("== the same map")
        check(server.has("Map mod TestMod: players need the same version"), "the server says what it checks")
        out = subprocess.run([H.binary("mp-launcher"), "info", f"127.0.0.1:{WS_PORT}"], capture_output=True, text=True, timeout=30)
        check('"mapMod":"TestMod"' in out.stdout.replace(" ", ""), "the server info names the map's mod")
        a = client("Anna", data, track)
        check(join(a), f"joined ({reason(a)})")
        check(load(a) and a.ev("MP_Session.server.trackChecked") is True, "still there after the map has loaded")
        check(not server.has("Anna: ") and not server.has("Anna removed"), "nothing to complain about")
        leave(a)

        print("== the same timetables in another order")
        other = copy.deepcopy(data)
        other["schedule"].reverse()
        b = client("Berta", other, track)
        check(join(b), "joined: the order does not matter")
        leave(b)

        print("== other timetables")

        def changed(change):
            d = copy.deepcopy(data)
            change(d)
            return d
        swapped = changed(lambda d: None)
        t1, t3 = swapped["timetables"]["1"], swapped["timetables"]["3"]
        t1["departureTime"], t3["departureTime"] = t3["departureTime"], t1["departureTime"]
        cases = {"a trip a minute later": changed(lambda d: d["timetables"]["2"].update(departureTime=311.25)),
                 "a trip less": changed(lambda d: d["schedule"].pop()),
                 "another platform": changed(lambda d: d["stopLists"]["1"][1].update(platform=3)),
                 "another line": changed(lambda d: d["timetables"]["1"].update(line="U2")),
                 "two trips that swapped their times": swapped}
        for i, (what, d) in enumerate(cases.items()):
            c = client(f"Carl{i}", d, track)
            check(not join(c) and "map mod TestMod is not the server's (the timetables differ)" in reason(c),
                  f"{what}: {reason(c)[:90]}")
            check(c.ev("g_scenario == nil") and not server.has(f"Carl{i} joined"), "  turned down before the map loads")

        print("== without the map")
        d = client("Dora")
        check(not join(d) and "needs the mod TestMod, which you don't have installed" in reason(d), reason(d))

        print("== another track")
        longer, joined = copy.deepcopy(track), copy.deepcopy(track)
        next(s for s in longer["segments"] if s["id"] == 1)["length"] += 5
        next(s for s in joined["segments"] if s["id"] == 1)["next"] = [2]
        for name, what, t in (("Emil", "a longer segment", longer), ("Frieda", "a missing junction", joined)):
            c = client(name, data, t)
            check(join(c), f"{what}: joins, the timetables are the same")
            check(not load(c) and "(the tracks differ)" in reason(c), "  turned down when the map has loaded")
            buttons = asked(c)
            check("the tracks differ" in (c.ev("popup") or ""), "  with the reason in a dialogue box")
            check(buttons == "$MP_Pause_LeaveServer", "  only to leave: joining again doesn't help")
            check(H.wait(3, lambda: server.has(f"{name} removed"), [c]), "  and gone from the server")

        print("== only other signals; a check that fails")
        signals = copy.deepcopy(track)
        signals["signals"].pop()
        g = client("Gustav", data, signals)
        check(join(g) and load(g), "other signals: may stay")
        check(H.wait(3, lambda: server.has("Gustav: the track is the same, but not all signals"), [g]), "  noted in the server's log")
        leave(g)
        h = client("Hanna", data, track)
        h.ex("map.timetables = { { stops = { { station = 5, departure = {} } } } }; RailwaySystem.getBounds = nil")
        check(join(h) and load(h), "a fingerprint that can't be made keeps nobody out")
        check(server.has("could not check the timetables") and server.has("Hanna: the game could not check the track"),
              "  noted in the server's log")
        leave(h)

        server.stop()
        print("== check_map_mod = false (the old name of check_map)")
        cfg = os.path.join(folder, "mp-server.toml")
        with open(cfg, "w", encoding="utf-8") as f:
            f.write("check_map_mod = false\n")
        server = start_server(folder, "--config", cfg)
        k = client("Karl", cases["a trip less"], longer)
        check(join(k) and load(k), "another version may play")
        check(server.has("the timetables in the map mod TestMod differ")
              and H.wait(3, lambda: server.has("the tracks in the map mod TestMod differ"), [k]), "the differences are in the log")
        leave(k)

        server.stop()
        game_map(folder, data, track)
    finally:
        server.stop()
        shutil.rmtree(folder, ignore_errors=True)
    return H.result()


if __name__ == "__main__":
    sys.exit(main())
