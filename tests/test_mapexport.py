"""Map export round trip: the export mod's real scripts (SWS2_MultiplayerServerExport:
MPX_MapExport.lua with MPX_Main/MPX_Job/MPX_Json, in LuaJIT via `lupa`) export a small fake
track network, then the Rust server's map loader reads and queries the result
(mp-server/tests/mapexport.rs; the file becomes its fixture). The timetable part
(MPX_GameData) is replaced by a stand-in here: it needs the real game.

Fake network (metres):        seg 1: A -> B, 100 m, switch at B to 2 or 3
                              seg 2: B -> C,  50 m
                              seg 3: B -> D,  80 m
Reverse directions are 101, 102, 103. getSegmentIds lists only the forward ids, the
export has to add the reverse ones itself.

  pip install lupa
  python tests/test_mapexport.py
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile

from paths import EXPORT_LUA, ROOT, need_export_mod  # noqa: E402
need_export_mod()

EXPORT_SCRIPTS = ["MPX_Job.lua", "MPX_Json.lua", "MPX_MapExport.lua", "MPX_GameData.lua", "MPX_Main.lua"]
RUST_DIR = ROOT
FIXTURE = os.path.join(RUST_DIR, "mp-server", "tests", "data", "MP_Map_Berlin_Test.lua")

from lupa import luajit21 as lj  # noqa: E402


FAKE_GAME = r'''
local outDir = ...
logs = {}
function printf(fmt, ...) table.insert(logs, string.format(fmt, ...)) end
function getTimeNoPause() return os.clock() end
EventManager = { listeners = {} }
function EventManager.addModListener(t) table.insert(EventManager.listeners, t) end
function callUpdate(dt) for _, t in ipairs(EventManager.listeners) do if t.updateNoPause then t:updateNoPause(dt) end end end
keysDown = {}
Input = { getKey = function(k) return keysDown[k] == true end, getKeyDown = function(k) return keysDown[k] == true end }
notes = {}
ScenarioSandboxMode = { name = "sandbox class" }

Vector2 = {}
function Vector2:new(x, y) return { x = x, y = y } end

saved = {}
launchFile = nil
File = {
  saveSettings = function(name, content)
    local f = assert(io.open(outDir .. "/" .. name .. ".lua", "wb"))
    f:write("\239\187\191", content)   -- the game writes a UTF-8 BOM
    f:close()
    saved[name] = #content
    return true
  end,
  loadSettings = function(name) if name == "MP_Launch" then return launchFile end end,
}

-- physical segments: id, length, from, to (x along a line, D branches off in y)
local P = { A = {0, 0, 0}, B = {100, 0, 0}, C = {150, 0, 0}, D = {160, 50, 0} }
local SEG = {
  [1] = { len = 100, a = "A", b = "B", next = {2, 3}, rev = 101, cp = {11, 12} },
  [2] = { len = 50,  a = "B", b = "C", next = {},     rev = 102, cp = {12, 13} },
  [3] = { len = 80,  a = "B", b = "D", next = {},     rev = 103, cp = {12, 14} },
  [101] = { len = 100, a = "B", b = "A", next = {},    rev = 1, cp = {12, 11} },
  [102] = { len = 50,  a = "C", b = "B", next = {101}, rev = 2, cp = {13, 12} },
  [103] = { len = 80,  a = "D", b = "B", next = {101}, rev = 3, cp = {14, 12} },
}
local CHANNELS = {
  SpeedLimit = { [1] = { 60, {40}, {"40"} }, [101] = { 40, {60}, {60} }, [2] = { 0, {}, {} } },
  SpeedLimit_Signal = { [1] = { 0, {90}, {25} } },
  OperationMode = {},
}

RailwaySystem = {
  isRailwaySystemPresent = function() return true end,
  getBounds = function() return { x = 0, y = 0 }, { x = 160, y = 50 } end,
  getSegmentIds = function(lo, hi) return { 1, 2, 3 } end,
  getSegmentLength = function(id) return SEG[id].len end,
  flipSegment = function(id, d) return SEG[id].rev, SEG[id].len - d end,
  getNextSegments = function(id) return SEG[id].next end,
  getControlPoints = function(id) return SEG[id].cp[1], SEG[id].cp[2] end,
  getChannelValueNumber = function(ch, id, d)
    local c = CHANNELS[ch] and CHANNELS[ch][id]
    if c == nil then return 0 end
    return c[1]
  end,
  getChannelValueChangePositions = function(ch, segs, from, to)
    local c = CHANNELS[ch] and CHANNELS[ch][segs[1]]
    if c == nil then return {}, {} end
    return c[2], c[3]
  end,
  getLocation = function(id, d)
    local s = SEG[id]; local a, b = P[s.a], P[s.b]; local f = d / s.len
    return { x = a[1] + (b[1] - a[1]) * f, y = a[2] + (b[2] - a[2]) * f, z = 0 }, { x = 1, y = 0, z = 0 }
  end,
  getSegmentRadius = function(id, d) if id == 3 then return 190.25 end return 0 end,
  getSwitchStates = function() return { [12] = 1 } end,
}

local function signal(id, cls, seg, dist, extra)
  local s = { persistentId = id, name = id, segmentId = seg, distanceAlongSegment = dist,
              location = { x = dist, y = 0, z = 0 }, angle = 0 }
  s.className = function() return cls end
  for k, v in pairs(extra or {}) do s[k] = v end
  return s
end
-- a main signal class like the game's (MainSignal.showAspect / getSpeedLimit) with a
-- Berlin-like onRouteSet: the interlocking's aspect, else by route speed, self-block Hp2
Signal_AspectType = { Clear = 1, Stop = 2, Caution = 3, OnSight = 4, Override = 5 }
FakeMain = {}
FakeMain.__index = FakeMain
function FakeMain:showAspect(name, so, tto)
  local a = self.aspects[name]
  if a == nil then return end
  self.currentAspect, self.aspect_signalSpeedOverride, self.aspect_ttSpeedOverride = name, so, tto
  local c = { speedLimit = a.speedLimit, aspect = a.aspect }
  if so ~= nil then
    if a.aspect == 4 or a.aspect == 5 then so = math.min(so, a.speedLimit) end
    c.speedLimit = so
  end
  if a.aspect == 2 then c.speedLimit = 0 end
  self.aspect = c
  self.shownCount = (self.shownCount or 0) + 1
end
function FakeMain:getSpeedLimit() if self.aspect.aspect == 2 then return 0 end return self.aspect.speedLimit or 999 end
function FakeMain:getIsAutoBlockEnabled() return self.autoBlock == true end
function FakeMain:getAutoBlockFreeBlocks(trip) return 0 end      -- the world now: block occupied
function FakeMain:best(speed)
  if speed ~= nil and speed <= 25 then return "Hp3" end
  if speed ~= nil and speed <= 40 then return "Hp2" end
  return "Hp1"
end
function FakeMain:updateRouteIndicators(rs) self.indicator = rs:getTargetSignal() or "none" end
function FakeMain:onRouteSet(rs)
  local speed = rs:getSignalSpeedLimit()
  if rs:getRequiresOnSight() then
    self:showAspect(self.noOnSight and "Hp0" or "Hp4", speed)
    return
  end
  local il = g_controlCenter:getInterlocking()
  local ilAspect = il ~= nil and il:hasRoutes(self) and il:getAspectForSection(rs) or nil
  if ilAspect ~= nil and self.aspects[ilAspect] ~= nil then
    il:onRouteShown(rs, nil)
    self:showAspect(ilAspect, nil, rs.speedLimit)
    self:updateRouteIndicators(rs)
    return
  end
  if self:getIsAutoBlockEnabled() then
    local n = math.max(self:getAutoBlockFreeBlocks(rs.trip), 1)
    local name = self:best(speed)
    if name == "Hp1" and n == 1 then name = "Hp2" end
    self:showAspect(name, speed)
    return
  end
  self:showAspect(self:best(speed), speed)
  self:updateRouteIndicators(rs)
end
BERLIN_ASPECTS = { Hp0 = { aspect = 2 }, Hp1 = { speedLimit = 70, aspect = 1 }, Hp2 = { speedLimit = 40, aspect = 1 },
                   Hp3 = { speedLimit = 25, aspect = 1 }, Hp4 = { speedLimit = 25, aspect = 4 } }
function newMain(s, extra)
  setmetatable(s, FakeMain)
  s.aspects = BERLIN_ASPECTS
  s:showAspect("Hp0")
  s.shownCount = nil
  for k, v in pairs(extra or {}) do s[k] = v end
  return s
end

local sigA = newMain(signal("Sig_A", "MainSignal", 1, 10, { canTerminateRoute = function() return true end }))
local sigC = signal("Sig_C", "MainSignal", 2, 45, { canTerminateRoute = function() return true end })
local sigD = signal("Sig_D", "MainSignal", 3, 70, { canTerminateRoute = function() return true end,
                                                 isRelevantForFilter = function(self, filter) return filter.shuntingMode or false end })
local sigV = signal("Lf_1", "SpeedLimitSignal", 1, 50, { getSpeedLimit = function() return 40 end,
                                                        getSpeedLimitType = function() return 2 end,
                                                        immediateSpeedLimitIncrease = true, supersedesAllLimits = true })
sigA.departingRoutes = {
  { targetTrigger = { signal = sigC, distance = 45 }, route = { 1, 2 }, routeLength = 135, routePriority = 1, isShunting = false },
  { targetTrigger = { signal = sigD, distance = 70 }, route = { 1, 3 }, routeLength = 160, routePriority = 2, isShunting = true },
}
for _, route in ipairs(sigA.departingRoutes) do route.sourceTrigger = { signal = sigA } end
-- the game's route section: the route to D is on sight, with 15 km/h then
RouteSection = {}
RouteSection.__index = RouteSection
function RouteSection:new(source, target, composition, path)
  return setmetatable({ sourceTrigger = source, targetTrigger = target, path = path, forceOnSight = false }, RouteSection)
end
function RouteSection:initialize() self.forceOnSight = self.targetTrigger.signal == sigD; return self.path ~= nil end
function RouteSection:register() error("the export must not register a route") end
function RouteSection:getRequiresOnSight() return self.useOnSight end
function RouteSection:getSignalSpeedLimit() return self.useOnSight and 15 or nil end
signalsRegistered = false
ControlCenterClass = { getInterlocking = function() return "the real interlocking" end }
g_controlCenter = setmetatable({
  getAreSignalsRegistered = function() return signalsRegistered end,
  getStaticSignals = function() return { Sig_A = sigA, Sig_C = sigC, Sig_D = sigD, Lf_1 = sigV } end,
}, { __index = ControlCenterClass })
sigA_ref = sigA
g_scenario = {
  mapName = "Berlin Test",
  inheritsFrom = function(self, cls) return cls == ScenarioSandboxMode end,
  playMessage = function(self, msgs) table.insert(notes, msgs[1].transcript) end,
  map = { stations = {
  Xs = { nameFull = "Teststraße \"Nord\"", platforms = { ["1"] = {
    segments = { 1, 2 }, sourceDistance = 90, targetDistance = 30, length = 40,
    aimSegments = { 2, 101 }, aimDistances = { 30, 10 }, centerSegment = 2, centerDistance = 10,
    platformBegin = { x = 90, y = 0, z = 0 }, platformEnd = { x = 130, y = 0, z = 0 } } },
    -- a stop board for trains up to 60 m in direction 1, none in direction 2
    getPlatformAimSegment = function(self, number, direction, length)
      local p = self.platforms[number]
      if direction == 1 and length <= 60 then return 2, 10 end
      return p.aimSegments[direction], p.aimDistances[direction]
    end },
} } }

-- a day's trips: the control center's list as the game fills it, one template after the other
function planOneDay()
  local real = { MPX_GameData.registered, MPX_GameData.validate, MPX_GameData.generateDays }
  local at = function(day) return os.time({ year = 2026, month = 12, day = day, hour = 0, min = 0, sec = 0 }) end
  local function trip(id, day, departure)
    return { id = id, departureTime = departure, getDate = function() return at(day) end }
  end
  local list = { trip("S3 old", 25, 1), trip("S3 a", 26, 430), trip("S3 b", 26, 440), trip("S9 a", 26, 420), trip("S9 b", 26, 430), trip("S3 new", 27, 1) }
  list[2].sourceTimetable, list[3].followupTimetable = list[1], list[6]
  MPX_GameData.registered = function() return { timetables = list } end
  MPX_GameData.validate = function() return {} end
  MPX_GameData.generateDays = function() end
  local ok, out = pcall(MPX_GameData.planDay, { new = function() end }, at(26), at(26))
  MPX_GameData.registered, MPX_GameData.validate, MPX_GameData.generateDays = unpack(real)
  if not ok then return out end
  local ids = {}
  for i, tt in ipairs(out) do ids[i] = tt.id end
  return table.concat(ids, ",")
end

-- the names of the train types, as the vehicle selection shows them
function compositionTitles()
  local kept = g_contentManager
  local group = function(title) return { title = title } end
  local of = function(groupName, modName) return { vehicleGroup = groupName, modName = modName, vehicles = {} } end
  g_contentManager = { dataTablesByContentType = {
    railVehicle = {},
    railVehicleGroup = { HK_Group = group("HK"), ["mods.M.H_Group"] = group("H97 / 01") },
    trainComposition = { HK_4x = of("HK_Group"), ["mods.M.H_1x"] = of("H_Group", "mods.M"),
                         ["mods.R.HK_4x"] = of("HK_Group", "mods.R"), Loose = of(nil) },
  } }
  local out = MPX_GameData.compositionTable()
  g_contentManager = kept
  local function title(name) local v = out[name].title; return type(v) == "string" and v or "-" end
  return table.concat({ title("HK_4x"), title("mods.M.H_1x"), title("mods.R.HK_4x"), title("Loose") }, ",")
end

-- the timetable part needs the real game: a stand-in
function stubGameData()
  MPX_GameData.run = function(self, state)
    state.progress("timetables (stand-in)")
    return { format = "SWS2_Multiplayer.gamedata", version = 1, mapName = "Berlin Test",
             levelName = "TestLevel", timetables = {}, dayPlans = {} },
           { timetables = 0, stopLists = 0, stations = 0, days = { 0, 0, 0, 0, 0, 0, 0 }, interlockings = 0, warnings = 0 }
  end
end
'''

FAILED = []


def check(cond, what):
    print(("  ok   " if cond else "  FAIL ") + what)
    if not cond:
        FAILED.append(what)


def main():
    out_dir = tempfile.mkdtemp(prefix="mp_mapexport_")
    lua = lj.LuaRuntime(unpack_returned_tuples=True)
    lua.execute(FAKE_GAME, out_dir.replace("\\", "/"))
    for name in EXPORT_SCRIPTS:
        with open(os.path.join(EXPORT_LUA, name), encoding="utf-8") as f:
            lua.execute(f.read())
    g = lua.globals()
    print("Day plan")
    plan = g.planOneDay()
    check(plan == "S3 a,S3 b,S9 a,S9 b", f"a day's trips in the order of the game's list ({plan})")
    titles = g.compositionTitles()
    check(titles == "HK,H97 / 01,HK,-", f"train types named as the game shows them, mods and repaints too ({titles})")
    g.stubGameData()
    export = g.MPX_MapExport
    job = g.MPX_Job
    job.BUDGET = 0                         # yield at every step: forces many frames

    def running():
        return job.isRunning()

    print("JSON encoder")
    for value in [0, -1, 1.5, 0.125, "a\"b\\c\n\x01", "Äöß", True]:
        enc = export.toJson(value)
        check(json.loads(enc) == value, f"toJson({value!r}) -> {enc}")
    check(export.toJson(lua.eval("{}")) == "[]", "empty table -> []")
    check(json.loads(export.toJson(lua.eval("{1, 2.5, {a = 'x'}}"))) == [1, 2.5, {"a": "x"}], "nested table")
    check(export.toJson(lua.eval("0/0")) == "null" and export.toJson(lua.eval("math.huge")) == "null", "nan/inf -> null")

    print("Launch request")
    g.launchFile = lua.eval('{ mode = "export" }')
    g.callUpdate(0.016)
    check(not running(), "waits until the signals are registered")
    g.signalsRegistered = True
    g.callUpdate(0.016)
    check(running(), "MP_Launch.lua mode=export starts the export")
    frames = 0
    for _ in range(5000):
        if not running():
            break
        g.callUpdate(0.016)
        frames += 1
    check(not running() and frames > 5, f"export finishes over several frames ({frames})")
    notes = list(g.notes.values())
    print("  notes: " + " | ".join(notes))
    check(any(n.startswith("[Server export] Export done") for n in notes), "export reports success")
    check(os.path.exists(os.path.join(out_dir, "MP_Data_Berlin_Test.lua")), "the timetable file is written too")
    g.keysDown = lua.eval('{ LeftControl = true, LeftShift = true, E = true }')
    g.callUpdate(0.016)
    g.keysDown = lua.eval('{}')
    check(running(), "Ctrl+Shift+E starts it again")
    while running():
        g.callUpdate(0.016)
    lua.execute("realInherits = g_scenario.inheritsFrom; g_scenario.inheritsFrom = function() return false end")
    check(g.MPX_Main.start() is False and "Sandbox" in list(g.notes.values())[-1], "refused outside Sandbox mode")
    lua.execute("g_scenario.inheritsFrom = realInherits")

    path = os.path.join(out_dir, "MP_Map_Berlin_Test.lua")
    check(os.path.exists(path), "file name MP_Map_Berlin_Test.lua (unsafe chars replaced)")

    print("Server loader (Rust: mp-server/tests/mapexport.rs on this file)")
    shutil.copyfile(path, FIXTURE)       # the Rust test's fixture: the export as it is now
    with open(path, encoding="utf-8-sig") as f:
        export_json = json.load(f)
    a = next(s for s in export_json["signals"] if s["id"] == "Sig_A")
    cargo = shutil.which("cargo")
    if cargo is None:
        print("SKIP: no cargo (the fixture was updated: run cargo test -p mp-server --test mapexport)")
    else:
        env = dict(os.environ, MP_MAP_EXPORT=path)
        out = subprocess.run([cargo, "test", "-q", "-p", "mp-server", "--test", "mapexport"], cwd=RUST_DIR, env=env,
                             capture_output=True, text=True, encoding="utf-8", errors="replace")
        check(out.returncode == 0, "the Rust server loads and queries the export")
        if out.returncode != 0:
            print("\n".join("   " + l for l in (out.stdout + out.stderr).splitlines()[-25:]))

    print("Route speed probe")
    rs = a.get("routeSpeeds") or {}
    rows = {r[0]: (r[1], r[2]) for r in rs.get("speeds") or []}
    check([s["id"] for s in export_json["signals"] if s.get("forShunting")] == ["Sig_D"], "signals for shunting trains only")
    flags = {s["id"]: (s.get("limitImmediate"), s.get("limitSupersedes")) for s in export_json["signals"]}
    check(flags["Lf_1"] == (True, True) and flags["Sig_A"] == (None, None), f"how a sign's limit takes effect ({flags})")
    check(rs.get("free") == ["Hp1", 70], f"no route speed: Hp1 70 ({rs.get('free')})")
    check(rows.get(25) == ("Hp3", 25) and rows.get(30) == ("Hp2", 30) and rows.get(40) == ("Hp2", 40)
          and rows.get(45) == ("Hp1", 45), "by route speed: aspect and the speed passed on")
    check(rs.get("interlocking") == {"Hp1": 70, "Hp2": 40, "Hp3": 25, "Hp4": 25}, f"interlocking aspects {rs.get('interlocking')}")
    check(rs.get("onSight") == ["Hp4", 25], f"on sight: Hp4 25 ({rs.get('onSight')})")
    check([r.get("onSight") for r in a["routes"]] == [None, ["Hp4", 15]], "the route the game runs on sight, with what the signal shows for it")
    check("oneBlock" not in rs, "no self-block answers for a signal without self-block")
    sig_a = g.sigA_ref
    check(sig_a.currentAspect == "Hp0" and sig_a.getSpeedLimit(sig_a) == 0, "the signal shows its old aspect again")
    check(lua.eval("rawget(sigA_ref, 'showAspect') == nil and rawget(sigA_ref, 'indicator') == nil "
                   "and rawget(sigA_ref, 'getAutoBlockFreeBlocks') == nil"), "added fields removed")
    check(lua.eval("rawget(g_controlCenter, 'getInterlocking') == nil and g_controlCenter:getInterlocking() == 'the real interlocking'"),
          "the control center is untouched")
    auto = lua.eval("newMain({ name = 'Auto' }, { autoBlock = true })")
    res = export.probeRouteSpeeds(auto, lua.eval("{ 30, 60 }"))
    check(list(res.free.values()) == ["Hp1", 70] and list(res.oneBlock.free.values()) == ["Hp2", 40],
          "self-block signal: Hp1 with free blocks, Hp2 with one free block")
    check(auto.currentAspect == "Hp0" and lua.eval("rawget(g_controlCenter, 'getInterlocking') == nil"), "self-block signal restored")
    stays = lua.eval("newMain({ name = 'NoOnSight' }, { noOnSight = true })")
    res = export.probeRouteSpeeds(stays, lua.eval("{ 30 }"))
    check(list(res.onSight.values()) == ["Hp0", 0], "a signal that stays at stop on sight says so")
    plain = lua.eval("{ name = 'NoScript', aspects = {}, showAspect = function() end, getSpeedLimit = function() return 0 end }")
    check(export.probeRouteSpeeds(plain, lua.eval("{ 30 }")) is None, "a signal without onRouteSet is not probed")
    broken = lua.eval("newMain({ name = 'Broken' }, { onRouteSet = function() error('boom') end })")
    check(export.probeRouteSpeeds(broken, lua.eval("{ 30 }")) is None and broken.currentAspect == "Hp0",
          "a signal whose onRouteSet fails gives no answer and stays as it was")
    shutil.rmtree(out_dir, ignore_errors=True)
    print("\nALL PASS" if not FAILED else f"\n{len(FAILED)} FAILED")
    return 1 if FAILED else 0


if __name__ == "__main__":
    sys.exit(main())
