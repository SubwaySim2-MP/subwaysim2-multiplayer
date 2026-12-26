"""The export mod's recorder (MPX_Recorder.lua, in LuaJIT via `lupa`) on a small fake game:
one train runs a trip and starts the next, one comes and goes, one finds no room. Then the
Rust side reads the files (mp-server/tests/compare.rs; they become its fixture).

  pip install lupa
  python tests/test_recorder.py
"""
import glob
import json
import os
import shutil
import subprocess
import sys
import tempfile

from paths import EXPORT_LUA, ROOT, need_export_mod  # noqa: E402
need_export_mod()

from lupa import luajit21 as lj  # noqa: E402

SCRIPTS = ["MPX_Job.lua", "MPX_Json.lua", "MPX_Main.lua", "MPX_Recorder.lua"]
FIXTURES = os.path.join(ROOT, "mp-server", "tests", "data")

FAKE_GAME = r'''
local outDir = ...
logs, notes, keysDown = {}, {}, {}
local clock = os.time({ year = 2026, month = 12, day = 24, hour = 20, min = 0, sec = 0 })
local osDate = os.date
function os.date(fmt) clock = clock + 1; return osDate(fmt, clock) end   -- the PC's
function printf(fmt, ...) table.insert(logs, string.format(fmt, ...)) end
function getTimeNoPause() return os.clock() end
EventManager = { listeners = {} }
function EventManager.addModListener(t) table.insert(EventManager.listeners, t) end
function callListeners(name, ...) for _, t in ipairs(EventManager.listeners) do if t[name] then t[name](t, ...) end end end
Input = { getKey = function(k) return keysDown[k] == true end, getKeyDown = function(k) return keysDown[k] == true end }
RailwaySystem = { isRailwaySystemPresent = function() return true end }
File = {
  loadSettings = function() end,
  saveSettings = function(name, content)
    local f = assert(io.open(outDir .. "/" .. name .. ".lua", "wb"))
    f:write("\239\187\191", content)   -- the game writes a UTF-8 BOM
    f:close()
    return true
  end,
}
GameplaySettings = { aiLinesDensity = 3 }
SpeedLimitType = { Signal = 1, Sign = 2, TempSign = 3, TrackElement = 4, Vehicle = 5 }
TAIC_StopPhase = { approaching = 1, openingDoors = 2, finished = 10 }

-- like the game's classes: instances find their methods in the class table
local function class(t) t.__index = t; return t end

local date = { year = 2026, month = 12, day = 26, hour = 6, min = 0, sec = 0 }
local env = { time = os.time(date) }
midnight = os.time({ year = 2026, month = 12, day = 26, hour = 0, min = 0, sec = 0 })
function env:getOSTime() return self.time end
function env:getMidnightOSTime() return midnight end
function env:getOSDate() return date end
ScenarioSandboxMode = {}
sandbox = true
g_scenario = { mapName = "Berlin Test", environment = env,
  inheritsFrom = function() return sandbox end,
  playMessage = function(_, list) table.insert(notes, list[1].transcript) end }

-- stations and timetables
local function station(name) return { nameShort = name, getPlatform = function(_, n) return n ~= 99 and {} or nil end } end
local A, M, B = station("A"), station("M"), station("B")
Timetable = class({})
function Timetable:getLatestUniqueId() return self.id end
function Timetable:getStop(n) return self.stops[n] end
local function timetable(id, stops) return setmetatable({ id = id, stops = stops }, Timetable) end
local T1 = timetable("26-12-26_A:0360_B:0363", { { station = A, platform = 1 }, { station = M, platform = 1, stopAtStation = false },
  { station = B, platform = 2 } })
local T2 = timetable("26-12-26_B:0364_A:0367", { { station = B, platform = 2 }, { station = A, platform = 1 } })
local T3 = timetable("26-12-26_M:0361_M:0362", { { station = M, platform = 2 }, { station = M, platform = 99 } })
local T4 = timetable("26-12-26_B:0361_A:0364", { { station = B, platform = 1 }, { station = A, platform = 1 } })

-- trains
TrainComposition = class({})
function TrainComposition:getIsAIControlled() return self.ai end
function TrainComposition:getTrainFront(_, trueFront) assert(trueFront); return self.segment, self.distance end
function TrainComposition:getCurrentSpeed(abs) return abs and math.abs(self.speed) or self.speed end
function TrainComposition:getLength() return 100.0004 end
passedInGame = 0
function TrainComposition:onPassedSignal(signal) passedInGame = passedInGame + 1 end
function TrainComposition:onPassedStopSignal(signal) self.killPending = true end
local function train(tt, segment, distance)
  local c = setmetatable({ ai = true, segment = segment, distance = distance, speed = 0, speedLimits = { [5] = 70 },
    aiController = { timetable = tt, currentStopIndex = 1, currentStop = tt.stops[1], currentStopPhase = 2 } }, TrainComposition)
  return c
end

-- signals and routes
local function signal(id) return { persistentId = id, currentAspect = "Hp0", limit = 0, getSpeedLimit = function(s) return s.limit end } end
local sigA, sigB = signal("Sig_A"), signal("Sig_B")
RouteSection = class({})
function RouteSection:onRouteSet(restored)
  if restored then return end
  self.sourceTrigger.signal.currentAspect, self.sourceTrigger.signal.limit = "Hp2", 40
  return "result"
end
function route(composition, restored)
  local section = setmetatable({ trip = { trainComposition = composition }, sourceTrigger = { signal = sigA },
    targetTrigger = { signal = sigB } }, RouteSection)
  return section:onRouteSet(restored)
end

-- the control center
ControlCenter = class({})
function ControlCenter:getAreSignalsRegistered() return true end
function ControlCenter:_spawn_checkOtherCompositions() return roomForTrain end
function ControlCenter:_spawn_checkLocks() return true end
function ControlCenter:_spawn_lockPlatformRoute() return {} end
function ControlCenter:_spawnTrainForTimetableAsync(tt, stop)
  if not self:_spawn_checkOtherCompositions() then return nil end
  local c = train(tt, 5, 50)
  self.trainCompositions[c] = true
  return c
end
g_controlCenter = setmetatable({ trainCompositions = {} }, ControlCenter)
one = train(T1, 1, 100)
g_controlCenter.trainCompositions[one] = true

-- what happens when (s after 6:00)
local function go(index) return function()
  local ai = one.aiController
  ai.currentStopIndex, ai.currentStop, ai.currentStopPhase, one.speed = index, ai.timetable.stops[index], 1, 10
end end
local function stand() one.speed, one.aiController.currentStopPhase = 0, 2 end
local two
local plan = {
  { 20, function() route(one, true) end },
  { 30, function() routeResult = route(one) end },
  { 40, go(2) },
  { 41, function() one.speedLimits[1] = 40; one:onPassedSignal(sigA) end },
  { 50, function() roomForTrain = false; g_controlCenter:_spawnTrainForTimetableAsync(T4, 1) end },
  { 55, function() g_controlCenter:_spawnTrainForTimetableAsync(T4, 1) end },
  { 60, function() roomForTrain = true; two = g_controlCenter:_spawnTrainForTimetableAsync(T3, 1); two.isVirtual = true end },
  { 70, function() one.aiController.currentStopPhase = 10 end },            -- runs through M
  { 71, go(3) },
  { 100, function() one.segment, one.distance = 2, 0 end },
  { 110, stand },
  { 120, function() two.aiController.currentStopIndex, two.aiController.currentStop, two.speed = 2, T3.stops[2], 5 end },
  { 130, function() two.speed = 0 end },                                    -- off the map: no stop
  { 140, function() g_controlCenter.trainCompositions[two] = nil end },
  { 200, function() local ai = one.aiController; ai.timetable, ai.currentStopIndex, ai.currentStop = T2, 1, T2.stops[1] end },
  { 240, go(2) },
  { 320, function() one.ai = false end },
}
second = 0
function run(untilSecond)
  while second < untilSecond - 1e-9 do
    second = second + 0.1
    env.time = midnight + 360 * 60 + second
    one.distance = one.distance + one.speed * 0.1
    while plan[1] ~= nil and plan[1][1] <= second + 1e-9 do table.remove(plan, 1)[2]() end
    callListeners("updateNoPause", 0.1)
  end
end
function jump(seconds) second = second + seconds end
function key(k) keysDown = { LeftControl = true, LeftShift = true, [k] = true }; callListeners("updateNoPause", 0.016); keysDown = {} end
function hooked()
  return rawget(g_controlCenter, "_spawnTrainForTimetableAsync") ~= nil or RouteSection.onRouteSet ~= realRouteSet
    or TrainComposition.onPassedSignal ~= realPassed
end
realRouteSet, realPassed = RouteSection.onRouteSet, TrainComposition.onPassedSignal
'''

FAILED = []


def check(ok, name):
    print(("  ok    " if ok else "  FAIL  ") + name)
    if not ok:
        FAILED.append(name)


def read(path):
    with open(path, encoding="utf-8-sig") as f:
        lines = [json.loads(line) for line in f]
    return lines[0], lines[1:]


def main():
    out = tempfile.mkdtemp(prefix="mp_record_")
    lua = lj.LuaRuntime(unpack_returned_tuples=True)
    g = lua.globals()
    lua.execute(FAKE_GAME, out.replace("\\", "/"))
    for script in SCRIPTS:
        with open(os.path.join(EXPORT_LUA, script), encoding="utf-8") as f:
            lua.execute(f.read())
    recorder = g.MPX_Recorder

    print("Start and stop")
    g.callListeners("onControlCenterInitialized", g.g_controlCenter)
    g.sandbox = False
    g.key("R")
    check(not recorder.isRunning() and "Sandbox" in list(g.notes.values())[-1], "refused outside Sandbox mode")
    g.sandbox = True
    g.run(0.1)
    g.key("R")
    check(recorder.isRunning() and g.hooked(), "Ctrl+Shift+R starts it")
    g.run(330)
    check(g.routeResult == "result" and g.passedInGame == 1, "the game's own functions still run and answer")
    g.key("R")
    check(not recorder.isRunning() and not g.hooked(), "Ctrl+Shift+R ends it, every hook is gone")
    print("  note: " + list(g.notes.values())[-1])
    check("0 errors" in list(g.notes.values())[-1], "no errors")
    check(not [x for x in g.logs.values() if "Error" in x or "not found" in x], "nothing went wrong in the log")

    files = sorted(glob.glob(os.path.join(out, "MP_Record_*.lua")))
    check([os.path.basename(f) for f in files] == [f"MP_Record_Berlin_Test_20261224_200001_00{n}.lua" for n in (1, 2)],
          f"a new part after five minutes ({[os.path.basename(f) for f in files]})")
    head, records = read(files[0])
    head2, records2 = read(files[1])
    check(head == head2 and head["date"] == "2026-12-26" and head["mapName"] == "Berlin Test" and head["density"] == 3
          and head["sessionStart"] == 360 and 360 <= head["from"] < 360.01 and head["savegame"] is False, f"header {head}")
    records += records2

    def of(kind, train=None):
        return [r for r in records if r[0] == kind and (train is None or r[2] == train)]

    def second(r):
        return round((r[1] - 360) * 60, 1)

    print("Records")
    t1, t2, t3, t4 = "26-12-26_A:0360_B:0363", "26-12-26_B:0364_A:0367", "26-12-26_M:0361_M:0362", "26-12-26_B:0361_A:0364"
    check([r[2:] for r in of("on")] == [[1, t1, 1, "A/1", 100, 1, 100], [2, t3, 1, "M/2", 100, 5, 50]], f"trains appear {of('on')}")
    check([(second(r), r[2:]) for r in of("off")] == [(140, [2, t3])], f"and go {of('off')}")
    check([r[2:] for r in of("fail")] == [[t4, 1, "B/1", "a train stands there"]], f"no room: once, with the reason {of('fail')}")
    check([r[3:6] for r in of("arr", 1)] == [[t1, 1, "A/1"], [t1, 3, "B/2"], [t2, 1, "B/2"]],
          f"it stands at its stops, not where it runs through {of('arr', 1)}")
    check([(second(r), r[3:]) for r in of("dep", 1)] == [(40, [t1, 1]), (240, [t2, 1])], f"departures {of('dep', 1)}")
    check([r[4] for r in of("arr", 2)] == [1], "a stop off the map is none")
    check([(second(r), r[2:]) for r in of("route")] == [(30, [1, t1, "Sig_A", "Sig_B", "Hp2", 40])], f"routes, not restored ones {of('route')}")
    check([(second(r), r[2:]) for r in of("pass")] == [(41, [1, t1, "Sig_A", "Hp2", 40])], f"signals passed {of('pass')}")
    check([r[6:] for r in of("lim", 1)] == [[999, 999, 999, 999, 70, 0], [40, 999, 999, 999, 70, 0]], f"limits {of('lim', 1)}")
    check([r[-1] for r in of("lim", 2)] == [1] and all(r[-1] == 1 for r in of("at", 2)), "a train without bodies is marked")
    at = [r for r in of("at", 1) if r[3] == t1]
    check(all(r[6] == 36 for r in at) and second(at[0]) == 40 and all(4.9 < second(b) - second(a) < 5.2 for a, b in zip(at, at[1:]) if a[4] == b[4]) and [second(r) for r in at if r[4] == 2][0] == 100,
          f"places every 5 s and on a new segment ({[(second(r), r[4:7]) for r in at]})")
    check([(second(r), r[2:]) for r in of("player")] == [(320, [1, t2])], f"a player takes over, once {of('player')}")
    check(records[-1][0] == "end" and second(records[-1]) == 330, f"the end {records[-1]}")

    print("Trouble")
    g.key("R")
    g.run(331)
    g.jump(600)
    g.run(932)
    check(not recorder.isRunning() and not g.hooked() and "time of the game was changed" in list(g.notes.values())[-1],
          "ends when the time is changed")
    lua.execute("one.ai = true; one.getLength = function() error('boom') end")
    g.key("R")
    g.run(940)
    g.key("R")
    check("1 errors" in list(g.notes.values())[-1] and len([x for x in g.logs.values() if "boom" in x]) == 1 and not g.hooked(),
          "an error stays in the recorder and is logged once")
    lua.execute("one.getLength = nil")
    g.key("R")
    g.g_controlCenter, old = None, g.g_controlCenter
    g.key("X")
    check(not recorder.isRunning() and lua.eval("RouteSection.onRouteSet == realRouteSet") and lua.eval(
        "function(cc) return rawget(cc, '_spawnTrainForTimetableAsync') == nil end")(old), "leaving the game ends it")

    print("Server side (Rust: mp-server/tests/compare.rs on these files)")
    for f in files:
        shutil.copy(f, FIXTURES)
    cargo = shutil.which("cargo")
    if cargo is None:
        print("SKIP: no cargo (the fixture was updated: run cargo test -p mp-server --test compare)")
    else:
        run = subprocess.run([cargo, "test", "-q", "-p", "mp-server", "--test", "compare", "export_mod"], cwd=ROOT,
                             env=dict(os.environ, MP_RECORDING=files[0]), capture_output=True, text=True, encoding="utf-8", errors="replace")
        check(run.returncode == 0 and "1 passed" in run.stdout, "the Rust side reads the recording")
        if run.returncode != 0:
            print("\n".join("   " + x for x in (run.stdout + run.stderr).splitlines()[-25:]))
    shutil.rmtree(out, ignore_errors=True)
    print("\nALL PASS" if not FAILED else f"\n{len(FAILED)} FAILED")
    return 1 if FAILED else 0


if __name__ == "__main__":
    sys.exit(main())
