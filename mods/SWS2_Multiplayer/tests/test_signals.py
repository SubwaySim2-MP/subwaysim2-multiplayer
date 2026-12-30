"""Test of the client side of the server's signals (Lua/MP_Signals.lua).

The game's ControlCenter, signals and RouteSection are replaced by stand-ins that record
what MP_Signals does with them: which route section it builds (source and target
trigger, path, train), that it takes it away from the local clearance logic and gives
it clearance itself, and when it destroys it again. The ROUTE_SET / ROUTE_CANCEL /
TRAIN_REMOVE messages go through the real MP_World.

The aspect checks run the game's own functions, which are not part of this repository:
set MP_GAME_LUA to the folder with the game's Lua scripts (the one that contains
ControlCenter/); without it they are skipped.

  pip install lupa
  python tests/test_signals.py
"""
import os
import re
import sys

from lupa import luajit21 as lj
from codec import load_patches

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_DIR = os.path.join(os.path.dirname(HERE), "Lua")

STUBS = r'''
clock = 0
logs = {}
MP_Net = { now = function() return clock end, log = function(fmt, ...) table.insert(logs, string.format(fmt, ...)) end }
EventManager = { addModListener = function() end }
MP_Gate = { addListener = function() end }
active = true
MP_Puppets = { puppets = {}, isActive = function() return active end,
  isLeftOut = function(self, train) return train ~= nil and train.leftOut == true end }

-- one straight track (segment 1), distances in metres; `ring` (m): its end leads back to its
-- start, and the search goes all the way round, whatever `hops` says
RailwaySystem = {
  getDistanceBetweenSegments = function(s1, d1, s2, d2, hops)
    if s1 == 1 and s2 == 1 and d2 >= d1 then return true, d2 - d1, { 1 } end
    if s1 == 1 and s2 == 1 and ring then return true, ring - d1 + d2, { 1 } end
    return false
  end,
}

MainSignal = {}
local Trigger = {}
Trigger.__index = Trigger
function Trigger:get(class) if class == MainSignal and self.signal.isMain then return self.signal end end
local function signal(id, distance, isMain)
  local s = { persistentId = id, isMain = isMain, departingRoutes = {} }
  s.canSetApproachingRoute = function() return true end
  s.triggerVisual = setmetatable({ segmentId = 1, distance = distance, signal = s }, Trigger)
  return s
end
A = signal("SIG_A", 500, true)
B = signal("SIG_B", 900, true)
C = signal("SIG_C", 950, true)
D = signal("SIG_D", 300, false)        -- not a main signal (has a route anyway)
E = signal("SIG_E", 600, true)
local function route(from, to, path) return { sourceTrigger = from.triggerVisual, targetTrigger = to.triggerVisual, route = path } end
A.departingRoutes = { route(A, B, { 1, 11 }), route(A, C, { 1, 12 }) }
D.departingRoutes = { route(D, A, { 1 }) }
E.departingRoutes = { route(E, C, { 1, 21 }), route(E, B, { 1, 22 }) }
B.departingRoutes = { route(B, C, { 11, 31 }) }

g_controlCenter = {
  pendingRouteSections = {},
  created = {},
  getAreSignalsRegistered = function() return true end,
  getStaticSignals = function() return { SIG_A = A, SIG_B = B, SIG_C = C, SIG_D = D, SIG_E = E } end,
  isPathOccupied = function() return blocked, nil end,
  canLockRoute = function() return true end,
}

failInit = false
RouteSection = {}
RouteSection.__index = RouteSection
function RouteSection:new(sourceTrigger, targetTrigger, trainComposition, pathOverride)
  local rs = setmetatable({ sourceTrigger = sourceTrigger, targetTrigger = targetTrigger, trainComposition = trainComposition,
    pathOverride = pathOverride, isRouteSet = false, hasClearance = false, _hasTrainEntered = false,
    subsections = { { segments = { 1 }, sourceDistance = 0, targetDistance = 1, partialSegments = {} } } }, RouteSection)
  table.insert(g_controlCenter.created, rs)
  return rs
end
function RouteSection:initialize() return not failInit end
function RouteSection:register() g_controlCenter.pendingRouteSections[self] = { conflicts = {} } end
function RouteSection:onClearanceGranted() self.hasClearance = true end
function RouteSection:setPreviousSection(previous) self.previousSection = previous end
function RouteSection:canSetNextSection() return self.isRouteSet end
function RouteSection:destroy(intentional) self.isKilled = true; self.destroyed = true; self.destroyedIntentionally = intentional end

-- the game's ControlCenter sets a route with clearance once its path is free locally
blocked = false
function ccUpdate()
  for _, rs in ipairs(g_controlCenter.created) do
    if rs.hasClearance and not rs.isRouteSet and not rs.isKilled and not blocked then
      rs.isRouteSet = true
      rs.sourceTrigger.signal.aspect = "Hp1"
    end
  end
end

function puppet(id, front)
  local composition = { killPending = false, id = id }
  local controller = { direction = 1, front = front }
  function controller:getLeadingEnd(direction) return 1, self.front end
  MP_Puppets.puppets[id] = { composition = composition, controller = controller }
  return composition
end

function send(msgType, data) MP_World:onReliableMessage(MP_Msg[msgType], data) end
function step(seconds)
  local t = 0
  repeat
    clock = clock + 0.25; t = t + 0.25
    MP_Signals:updateNoPause(0.25)
    ccUpdate()
  until t >= (seconds or 0.25)
end
function last() return g_controlCenter.created[#g_controlCenter.created] end
function count() return #g_controlCenter.created end
'''

# The game's own functions that decide a signal's aspect, on a made-up track: segment 11
# from signal A to B, 31 from B to C, 100 m each. Train 5 holds 11 (its route from A).
GAME_FUNCTIONS = {
    "ControlCenter/ControlCenter.lua": ("ControlCenter", ["isPathLocked"]),
    "ControlCenter/MainSignal.lua": ("MainSignal", ["isAutoBlockSectionFree", "getAutoBlockFreeBlocks", "getActiveDepartingRoute", "_isNextAutoBlockFree"]),
    "ControlCenter/Interlocking/InterlockingManager.lua": ("InterlockingManager", [
        "_findMatchingRoute", "_hasTrainComeFrom", "_isTargetFree", "_isPartFree", "_collectSignalsOnPath", "_findRouteTargetOnPath", "getAspectForSection"]),
}
GAME_SETUP = r'''
ControlCenter, InterlockingManager = {}, { MATCH_LOOKAHEAD_SECTIONS = 4, APPROACH_HOP_LIMIT = 30 }
'''
GAME_TRACK = r'''
sections = {}
cc = setmetatable({ _lockedSegmentsPartial = {}, getFlippedSegment = function() return nil, 100 end, occupiedSegment = nil }, { __index = ControlCenter })
function cc:isPathOccupied(segments) for _, s in ipairs(segments) do if s == self.occupiedSegment then return true end end return false end
function cc:getRouteSectionsBySourceSignal(signal) return signal == S and sections or {} end
g_controlCenter = cc
RailwaySystem.getDistanceBetweenSegments = function() return true, 100, { 11 } end
marker = { triggers = { { segmentId = 11, distance = 90 } } }
S = setmetatable({ _autoBlockEnabled = true, getAutoBlockMode = function() return "blocks" end }, { __index = MainSignal })
N = setmetatable({}, { __index = MainSignal })
S.getAutoBlockRoute = function() return { route = { 11 }, sourceTrigger = { distance = 0 }, targetTrigger = { distance = 100, segmentId = 11, get = function() return N end, cast = function() return N end, signal = N } } end
N.getAutoBlockRoute = function() return { route = { 31 }, sourceTrigger = { distance = 0 }, targetTrigger = { distance = 100, segmentId = 31 } } end
N.getIsAutoBlockEnabled = function() return true end
il = setmetatable({ _isResolved = true, _controlCenter = cc, _getDestination = function() end, _printFallbackWarning = function() end,
  _routesBySignal = { [S] = { { name = "far", aspect = "Hp1", target = marker, vias = {} }, { name = "any", aspect = "Hp4", vias = {} } } } },
  { __index = InterlockingManager })
cc.getInterlocking = function() return il end
function lock(segment, section)
  cc._lockedSegmentsPartial[segment] = cc._lockedSegmentsPartial[segment] or {}
  cc._lockedSegmentsPartial[segment][{ sourceDistance = 0, targetDistance = 100, lockedFor = section }] = true
end
function section(trainId, segment)
  return { mpTrainId = trainId, sourceTrigger = { signal = S }, sourceSegmentId = segment, sourceDistance = 0, isRouteSet = true,
    signalsAlongRoute = { { signal = marker } }, getNextSection = function() end }
end
own = section(5, 11); sections = { own }; lock(11, own)
'''


def game_functions():
    """The Lua source of GAME_FUNCTIONS, or None without MP_GAME_LUA."""
    root = os.environ.get("MP_GAME_LUA", "")
    if not os.path.isdir(root):
        return None
    out = []
    for path, (cls, names) in GAME_FUNCTIONS.items():
        with open(os.path.join(root, *path.split("/")), encoding="utf-8") as f:
            text = f.read()
        for name in names:
            start = text.index(f"\n{cls}.{name} = function")
            out.append(text[start:text.index("\nend\n", start) + 5])
    # some copies of the scripts have "return nil, <nothing>" for "return nil, nil"
    return re.sub(r"return nil, *\n", "return nil, nil\n", "\n".join(out))


def aspects():
    """A server train's own locks must not hold its signal at the lowest aspect."""
    print("== the aspect for a server train's route (the game's own functions)")
    code = game_functions()
    if code is None:
        print("SKIPPED: MP_GAME_LUA not set")
        return
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(STUBS)
    L.execute(GAME_SETUP)
    L.execute(code)
    L.execute(GAME_TRACK)
    for script in ("MP_Config.lua", "MP_Protocol.lua", "MP_World.lua", "MP_Signals.lua"):
        with open(os.path.join(LUA_DIR, script), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
    aspect, blocks = lambda: L.eval("(il:getAspectForSection(own))"), lambda: L.eval("S:getAutoBlockFreeBlocks(nil)")
    check(aspect() == "Hp4" and blocks() == 0, "the game alone: held by its own lock, Hp4 and no free block")
    L.execute("MP_Signals.installOwnLocks(cc); MP_Signals.installOwnBlocks(S); MP_Signals.installOwnLocks(cc); MP_Signals.installOwnBlocks(S)")
    check(aspect() == "Hp1" and blocks() == 2, "its own lock doesn't count: Hp1 and two free blocks")
    L.execute("ahead = section(5, 31); lock(31, ahead)")
    L.execute("table.insert(il._routesBySignal[S], { name = 'siding', aspect = 'Hp3', vias = {} }); own.mpWanted = { aspectRoute = 'siding' }")
    L.execute("logged = {}; MP_Net.log = function(text, ...) table.insert(logged, string.format(text, ...)) end; S.name = 'X#S'")
    check(aspect() == "Hp3" and aspect() == "Hp3", "the server's choice of the interlocking route counts")
    check(L.eval("#logged == 1 and logged[1]:find('route siding from the server, the game here would show far (in the way: nothing)', 1, true) ~= nil"),
          "the game's own choice is logged once if it differs")
    L.execute("logged = {}; MP_Signals.warned = {}; lock(11, section(6, 11))")
    check(aspect() == "Hp3" and L.eval("#logged == 1 and logged[1]:find('would show any (in the way: route of train 6 from X#S)', 1, true) ~= nil"),
          "with the train in the way")
    L.execute("cc._lockedSegmentsPartial[11] = nil; lock(11, own)")
    L.execute("function own:getRequiresOnSight() return true end")
    check(aspect() == "Hp1", "a train on sight, the server's route isn't Hp4: the game's own choice (else the signal stays at stop)")
    L.execute("own.getRequiresOnSight = nil; own.mpWanted.aspectRoute = 'gone'")
    check(aspect() == "Hp1", "a route this game doesn't have: its own choice")
    L.execute("own.mpWanted.aspectRoute = ''")
    check(blocks() == 2, "nor does the train's next route")
    check(L.eval("own.trip == nil and ahead.trip == nil and MP_Signals.askingFor == nil"), "nothing left behind")
    check(L.eval("cc:isPathLocked({ 11 }, 0, 100, nil)")[0] is True, "for anybody else the track is locked")
    L.execute("train5 = puppet(5, 0); trip = {}; lock(11, { trip = trip, trainComposition = train5 })")
    check(aspect() == "Hp1", "a taken-over train's local trip is its own too")
    L.execute("other = section(6, 31); lock(31, other)")
    check(blocks() == 1, "another train's lock in the next block counts: one free block")
    L.execute("lock(11, section(6, 11))")
    check(aspect() == "Hp4" and blocks() == 0, "another train's lock on the way: Hp4")
    L.execute("cc._lockedSegmentsPartial[11] = nil; lock(11, own); cc.occupiedSegment = 11")
    check(aspect() == "Hp4", "a train standing on the way: Hp4")


fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def main():
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(STUBS)
    for script in ("MP_Config.lua", "MP_Protocol.lua", "MP_World.lua", "MP_Signals.lua"):
        with open(os.path.join(LUA_DIR, script), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
    L.execute("MP_World:reset()")
    ev, ex = L.eval, L.execute
    stat = lambda name: ev(f"MP_Signals.stats.{name}")

    print("== a route set by the server becomes a route section in the game")
    ex('train5 = puppet(5, 200)')
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" })')
    check(ev("MP_World.routeCount") == 1, "MP_World keeps the wanted route")
    ex("step()")
    check(ev("count()") == 1, "one route section built")
    check(ev("last().sourceTrigger == A.triggerVisual and last().targetTrigger == B.triggerVisual and last().pathOverride[2] == 11"),
          "from signal A to B on the route's own path")
    check(ev("last().trainComposition == train5"), "it watches the server train's puppet")
    check(ev("g_controlCenter.pendingRouteSections[last()] == nil and last().hasClearance"),
          "no local clearance logic: clearance given directly")
    check(ev("last().isRouteSet and A.aspect == 'Hp1'"), "the game sets it: signal A shows proceed")
    check(stat("set") == 1, "counted")

    print("== the same route again: only the signal's aspect changes")
    ex('shown = {}; function A:onRouteSet(section) table.insert(shown, section.mpWanted.aspectRoute) end')
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B", aspectRoute = "a-1" }); step()')
    check(ev("count()") == 1 and ev("#shown") == 0 and stat("cancelled") == 0, "same route section; not shown yet, so nothing to show again")
    ex("last().onRouteSetCalled = true")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B", aspectRoute = "a-2" }); step(1)')
    check(ev("count()") == 1 and ev("#shown") == 1 and ev("shown[1]") == "a-2", "the signal shows the new choice, once")
    ex("last()._hasTrainEntered = true")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B", aspectRoute = "a-3" }); step(1)')
    check(ev("#shown") == 1, "not once the train has passed it")
    ex("A.onRouteSet = nil")

    print("== a route the game sets after its train entered it puts its signal back to stop")
    ex('function RouteSection:onRouteSet() self.onRouteSetCalled = true; self.sourceTrigger.signal.aspect = "Hp4" end')
    ex('detected = {}; function A:onTrainDetected(trigger) table.insert(detected, trigger); self.aspect = "Hp0" end')
    ex('TrainPart = TrainPart or { FirstBogie = 1 }; last().subsections[1].sourceTrigger = last().sourceTrigger')
    ex("last()._hasTrainEntered = false; last():onRouteSet()")
    check(ev('A.aspect == "Hp4" and #detected == 0') and not ev("MP_Signals.stats.setBehind"), "set before the train is there: shows the route")
    ex("last()._hasTrainEntered = true; last().lastOccupiedSection = 1; last():onRouteSet()")
    check(ev('A.aspect == "Hp0" and #detected == 1 and detected[1] == last().sourceTrigger') and stat("setBehind") == 1
          and any("set after the train had entered it" in l for l in ev("logs").values()),
          "set once the train is in it: back to stop, as its passing does; logged")
    ex("RouteSection.onRouteSet = nil; A.onTrainDetected = nil")

    print("== released by the game when the train has passed")
    ex("last().isKilled = true")       # the game released the route behind the puppet
    ex("step()")
    check(ev("MP_World.routeCount") == 0 and ev("next(MP_Signals.applied)") is None and stat("released") == 1,
          "route forgotten after the release")
    ex("step(1)")
    check(ev("count()") == 1, "and not set again")

    print("== route index checked against the target")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_E", route = 1, target = "SIG_B" })')
    ex("step()")
    check(ev("last().targetTrigger == B.triggerVisual and last().pathOverride[2] == 22"),
          "index 1 leads elsewhere: the route to the named target is taken")
    ex('send("ROUTE_CANCEL", { trainId = 5, signal = "SIG_E" })')
    ex("step()")
    check(ev("last().destroyed and last().destroyedIntentionally") and stat("cancelled") == 1,
          "cancelled by the server: route section destroyed")

    print("== the server changes the route of a signal")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" })')
    ex("step()")
    ex("first = last()")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 2, target = "SIG_C" })')
    ex("step()")
    check(ev("first.destroyed") and ev("last().targetTrigger == C.triggerVisual") and ev("last() ~= first"),
          "old route section destroyed, the new one built")
    ex("last().isKilled = true; step()")

    print("== what cannot be set")
    n = ev("count()")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_X", route = 1, target = "SIG_B" })')
    ex('send("ROUTE_SET", { trainId = 6, signal = "SIG_D", route = 1, target = "SIG_A" })')
    ex('send("ROUTE_SET", { trainId = 7, signal = "SIG_A", route = 1, target = "SIG_X" })')
    ex("step()")
    check(ev("count()") == n and stat("failed") == 3 and ev("MP_World.routeCount") == 0,
          "unknown signal, not a main signal, unknown target: nothing built, dropped")
    check(any("SIG_X" in l for l in ev("logs").values()), "warned")
    ex("failInit = true")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" })')
    ex("step()")
    check(ev("count()") == n + 1 and stat("failed") == 4 and ev("MP_World.routeCount") == 0,
          "route section that doesn't initialize: dropped")
    ex("failInit = false")

    print("== route that cannot be set locally")
    ex("blocked = true")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" })')
    ex("step()")
    ex("waiting = last()")
    check(ev("waiting.hasClearance and not waiting.isRouteSet"), "waits while its path is occupied locally")
    ex("MP_Puppets.puppets[5].controller.front = 549; step(); step(61); MP_Signals.stats.slow, logs = nil, {}")     # signal A is at 500 m
    check(not ev("waiting.destroyed") and stat("passedFirst") == 0 and ev("MP_World.routeCount") == 1,
          "less than 50 m past the signal: it still gets its route, as in the game")
    ex("MP_Puppets.puppets[5].controller.front = 551")
    ex("step()")
    check(ev("waiting.destroyed") and stat("passedFirst") == 1 and ev("MP_World.routeCount") == 0,
          "the train passed the signal first: given up")
    ex("MP_Puppets.puppets[5].controller.front = 200")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" })')
    ex("step(); waiting = last()")
    ex("step(59)")
    check(not ev("waiting.destroyed"), "still waiting after 59 s")
    check(stat("slow") == 1 and any("not set after" in l and "track occupied" in l for l in ev("logs").values()),
          "a route not set after 5 s is logged once, with the reason")
    check(any("Route of signal nil (SIG_A) to nil (SIG_B) for train 5 not set" in l for l in ev("logs").values()), "with where it leads")
    ex("step(121)")
    check(not ev("waiting.destroyed") and stat("gaveUp") == 0 and ev("MP_World.routeCount") == 1,
          "kept as long as its train is on the way to the signal: the server sends it only once")
    ex("MP_Puppets.puppets[5].controller.getLeadingEnd = function() return 2, 10 end; step(61)")
    check(ev("waiting.destroyed") and stat("gaveUp") == 1 and any("given up: not set for 60 s" in l for l in ev("logs").values()),
          "its train is somewhere else: given up after a minute, and logged")
    ex("puppet(5, 200)")
    ex("blocked = false")

    print("== every line has the world's time, once it is known")
    game = lj.LuaRuntime()
    game.execute("""lines = {}; function printf(fmt, ...) table.insert(lines, string.format(fmt, ...)) end
                    MP_Gate = { addListener = function() end }; MP_Config = {}; clock = 0; function getTimeNoPause() return clock end""")
    for name in ("MP_Net.lua", "MP_World.lua"):
        with open(os.path.join(LUA_DIR, name), encoding="utf-8") as f:
            game.execute(f.read())
    load_patches(game)
    game.execute("""MP_Net.log("%s", "before joining"); MP_World.clock = { day = 20000, minute = 1439.5, receivedAt = 0, timescale = 1 }
                    MP_Net.log("train %d", 5); clock = 35.5; MP_Net.log("next day")""")
    check(list(game.eval("lines").values()) == ["[MP] before joining", "[MP] 23:59:30 train 5", "[MP] 00:00:05 next day"], str(list(game.eval("lines").values())))

    print("== the log tells when a late route is set after all, for each signal a few times")
    ex("logs, MP_Signals.logged, blocked = {}, nil, true")
    ex("""near = function(name, at) return { nameShort = name, getLocation = function() return setmetatable({ at }, V) end } end
          V = { __sub = function(a, b) return { magnitude = function() return math.abs(a[1] - b[1]) end } end }
          g_controlCenter.stations = { near("HMS", 480), near("PB", 5000) }; A.location = setmetatable({ 500 }, V); A.name = "HMS#A2"
          MP_Signals.places = nil; MP_World.trains[5] = { id = 5, service = "U8 14:32 HMS->PB" }""")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" }); step(8); blocked = false; step(2)')
    check(ev("#logs") == 2 and "signal HMS#A2 (SIG_A, near HMS) to " in ev("logs[1]") and "train 5 (U8 14:32 HMS->PB) not set after 5 s" in ev("logs[1]"),
          str(ev("logs[1]")))
    check("near HMS) for train 5 (U8 14:32 HMS->PB) set now, " in str(ev("logs[2]")), str(ev("logs[2]")))
    ex('send("ROUTE_CANCEL", { trainId = 5, signal = "SIG_A" }); step(); blocked = true')
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" }); step(8)')
    ex('send("ROUTE_CANCEL", { trainId = 5, signal = "SIG_A" }); step()')
    check(ev("#logs") == 4 and "never set: cancelled by the server" in ev("logs[4]"), str(ev("logs[4]")))
    ex("""for _ = 1, 5 do
            send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" }); step(8)
            send("ROUTE_CANCEL", { trainId = 5, signal = "SIG_A" }); step()
          end""")
    lines = [l for l in ev("logs").values() if "not set after" in l]
    check(len(lines) == 3 and "no more such lines for this signal" in lines[2], "three lines for one signal")
    ex('puppet(6, 550); send("ROUTE_SET", { trainId = 6, signal = "SIG_E", route = 1, target = "SIG_C" }); step(8)')
    check(sum("not set after" in l for l in ev("logs").values()) == 4, "the next signal still has its own")
    ex('send("ROUTE_CANCEL", { trainId = 6, signal = "SIG_E" }); step(); blocked = false; MP_World.trains[5] = nil; g_controlCenter.stations = nil; A.name = nil')
    ex("MP_Signals.places = nil; puppet(5, 200)")
    ex("""saved_cc = g_controlCenter
lockedBy = { mpTrainId = 49, sourceTrigger = { signal = { name = "Signal" } } }
g_controlCenter = { _lockedSegmentsPartial = { [77] = { [{ sourceDistance = 40, targetDistance = 60, isProtection = true, lockedFor = lockedBy }] = true } } }
rs = { getPreviousSection = function() end, getNextSection = function() end }
lockText = MP_Signals.describeLock(rs, { { segmentId = 77, sourceDistance = 0, targetDistance = 100 } })
bothProtection = MP_Signals.describeLock(rs, { { segmentId = 77, sourceDistance = 0, targetDistance = 100, isProtection = true } })
g_controlCenter = saved_cc""")
    check(ev("lockText") == "route of train 49 from Signal (segment 77 40-60 m, protection, train gone, no puppet)",
          "a locked track names the route holding it: " + str(ev("lockText")))
    check(ev("bothProtection") == "not found", "two protection locks don't block each other")

    print("== a ring line: the track behind the signal leads round to the train before it (Hamburg U3)")
    ex("ring = 17000; MP_Takeover = { isDriving = function(id) return id == 5 end }; logs = {}")
    passed, up = stat("passedFirst"), stat("gaveUp")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" }); step(); ringRoute = last(); step(1)')
    check(ev("ringRoute.isRouteSet and not ringRoute.destroyed") and stat("passedFirst") == passed and ev("MP_World.routeCount") == 1,
          "it has not passed the signal: the route stays and is set")
    ex('send("ROUTE_CANCEL", { trainId = 5, signal = "SIG_A" }); step(); blocked = true')
    ex('MP_Puppets.puppets[5].controller.front = 560; send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" }); step()')
    check(stat("passedFirst") == passed + 1 and ev("MP_World.routeCount") == 0 and any("given up: the train passed" in l for l in ev("logs").values()),
          "60 m past it: given up, and logged for the player's train")
    ex("MP_Puppets.puppets[5].controller.front = 4000")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" }); step(61)')
    check(stat("gaveUp") == up + 1 and ev("MP_World.routeCount") == 0, "a whole round from it: not on its way there, given up after a minute")
    ex("ring, MP_Takeover, blocked = nil, nil, false; puppet(5, 200)")

    print("== a train that takes long to its signal keeps the route")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" }); step(); slowRoute = last()')
    ex("step(1000)")
    check(ev("slowRoute.isRouteSet and not slowRoute.destroyed") and stat("gaveUp") == up + 1, "the set route of a train on the way stays")
    ex('send("ROUTE_CANCEL", { trainId = 5, signal = "SIG_A" }); step()')

    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" })')
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_B", route = 1, target = "SIG_C" }); step(); onward = last()')
    ex("connected = RailwaySystem.getDistanceBetweenSegments; RailwaySystem.getDistanceBetweenSegments = function() return false end")
    ex("for _, a in pairs(MP_Signals.applied) do if a.route.signal == 'SIG_A' then a.routeSection._hasTrainEntered = true end end; step(1000)")
    check(ev("not onward.destroyed"), "also while a switch before it is set for another train: its route before leads there")
    ex("RailwaySystem.getDistanceBetweenSegments = connected")
    ex('send("ROUTE_CANCEL", { trainId = 5, signal = "SIG_B" }); send("ROUTE_CANCEL", { trainId = 5, signal = "SIG_A" }); step()')

    print("== the player's train is put back before a signal it passed at stop")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" })')
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_B", route = 1, target = "SIG_C" }); step(); outB = last()')
    ex("""for _, a in pairs(MP_Signals.applied) do if a.route.signal == "SIG_A" then intoB = a.routeSection end end
          intoB._hasTrainEntered = true; intoB.isKilled = true; step()""")
    check(ev("MP_World.routeCount") == 1 and "released, the train passed the signal" in ev("MP_Signals:describeRoute(5, A)"),
          "it used up its route: " + ev("MP_Signals:describeRoute(5, A)"))
    n = ev("count()")
    ex("MP_Signals:onPutBack(5, A); step()")
    ex("""intoB, outB2 = nil, nil
          for _, a in pairs(MP_Signals.applied) do if a.route.signal == "SIG_A" then intoB = a.routeSection else outB2 = a.routeSection end end""")
    check(ev("count()") == n + 2 and ev("MP_World.routeCount") == 2 and ev("intoB.isRouteSet and outB.destroyed and outB2.previousSection == intoB"),
          "it gets the route again, and the one after it linked to that")
    ex("MP_Signals:onPutBack(5, E); step()")
    check(ev("count()") == n + 2, "a signal it had no route from: nothing to give back, the server's is still to come")
    check(ev("MP_Signals:describeRoute(5, E)").endswith("no route from the server"), "and the log says so")
    ex('send("ROUTE_CANCEL", { trainId = 5, signal = "SIG_B" }); send("ROUTE_CANCEL", { trainId = 5, signal = "SIG_A" }); step()')
    n = ev("count()")
    ex("MP_Signals:onPutBack(5, A); step()")
    check(ev("count()") == n and ev("MP_World.routeCount") == 0, "nor one the server took away")

    print("== what became of a route is known for each signal")
    ex("""send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" })
          send("ROUTE_SET", { trainId = 5, signal = "SIG_E", route = 1, target = "SIG_C" }); step()
          for _, id in ipairs({ "SIG_A", "SIG_E" }) do
            for _, a in pairs(MP_Signals.applied) do if a.route.signal == id then a.routeSection.isKilled = true end end; step()
          end""")
    check("is gone" in ev("MP_Signals:describeRoute(5, A)") and "is gone" in ev("MP_Signals:describeRoute(5, E)"),
          "also after the train lost another one: " + ev("MP_Signals:describeRoute(5, A)"))

    print("== on sight")
    ex("function RouteSection:setForceOnSight(on) self.forceOnSight = on end")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B", onSight = 1 }); step()')
    check(ev("last().forceOnSight") is True, "the stop asks for it: so does the route section")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B", onSight = 0 }); step()')
    check(ev("last().forceOnSight") is None and ev("MP_World.routeCount") == 1, "no longer: a new route section without")
    ex("function RouteSection:setAllowOnSight(on) self.allowOnSight = on end")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B", onSight = 3 }); step()')
    check(ev("last().forceOnSight and last().allowOnSight") is True, "3: also set with a train on its track")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B", onSight = 0 }); step()')
    check(ev("last().allowOnSight") is None and ev("MP_World.routeCount") == 1, "and no longer")
    ex("Signal_AspectType = { Clear = 1, Stop = 2, OnSight = 4, Override = 5 }")
    check([ev(f"MP_Signals.isForOnSight({{ aspects = {{ X = {{ aspect = {t} }} }} }}, 'X')") for t in (1, 2, 4, 5)] == [False, False, True, True],
          "an aspect lets a train run on sight by its type, whatever the map calls it")

    print("== the signal shows what the server expects, or the log says so")
    ex('''compared = {}; beforeCompare = MP_Net.log
          MP_Net.log = function(text, ...) local s = string.format(text, ...); if s:find("the server expects", 1, true) then table.insert(compared, s) end end
          function expect(aspect, speed) send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B", aspectRoute = "a-1", onSight = 0,
            shownAspect = aspect, shownSpeed = speed }) end
          A.currentAspect, A.getSpeedLimit = "Hp2", function() return 40 end; expect("Hp1", 70); step(5)''')
    check(ev("#compared") == 0 and not ev("MP_Signals.stats.differs"), "not before the route is shown")
    ex("last().onRouteSetCalled = true; step(1)")
    check(ev("#compared") == 0, "a moment later nothing yet")
    ex("step(5)")
    check(ev("#compared") == 1 and "shows Hp2 40 for train 5" in ev("compared[1]") and "the server expects Hp1 70" in ev("compared[1]"),
          "then once: " + str(ev("compared[1]")))
    ex('expect("Hp2", 40); step(5)')
    check(ev("#compared") == 1 and ev("MP_Signals.stats.asExpected") == 1, "the server expects something else now: they agree")
    ex('expect("Hp2", 25); step(5)')
    check(ev("#compared") == 2 and "Hp2 25" in ev("compared[2]"), "the right aspect with another speed")
    ex('expect("Hp2", 0); step(5); expect("", 0); step(5)')
    check(ev("#compared") == 2 and ev("MP_Signals.stats.asExpected") == 2, "speed or aspect not known: not compared")
    ex('last()._hasTrainEntered = true; expect("Hp1", 70); step(5)')
    check(ev("#compared") == 2, "nor once the train has passed the signal")
    ex("MP_Net.log = beforeCompare; last()._hasTrainEntered = false; last().onRouteSetCalled = nil; A.currentAspect, A.getSpeedLimit = nil, nil")

    print("== a signal back at stop although its route is set and its train not there yet")
    ex("""route5 = last(); route5.onRouteSetCalled = true; A.currentAspect = "H1"; told = 0
          A.getShowsStopAspect = function() return A.currentAspect == "H1" end
          A.onRouteSet = function(s, section) told = told + 1; shownFor5 = section; A.currentAspect = "H2" end; step(1)""")
    check(ev("told") == 0, "not at once: the game may be about to change it")
    ex("step(2)")
    check(ev("told == 1 and shownFor5 == route5 and A.currentAspect == 'H2'") and any("shown again, now H2" in l for l in ev("logs").values()),
          "shown again, and logged")
    ex("A.onRouteSet = function() told = told + 1 end; A.currentAspect = 'H1'; step(30)")
    check(ev("told") == 3, "a signal that insists on stop is left alone after three times")
    ex("told = 0; route5._hasTrainEntered = true; step(10)")
    check(ev("told") == 0, "nor once the train has passed it")

    print("== the player waits at a signal at stop: why, for the log")
    ex("""route5._hasTrainEntered = false
          ownTrain = { getCurrentSpeed = function() return speed5 end }; speed5 = 0; A.name = "A BO"
          MP_Takeover = { driving = { trainId = 5, composition = ownTrain } }
          function g_controlCenter:getNextSignalTriggersForComposition() return {}, { A } end
          logs = {}; step(9)""")
    check(ev("#logs") == 0, "not within the first seconds")
    ex("step(3)")
    check(ev("#logs") == 1 and "waits at signal A BO (SIG_A): at H1; route from the server" in ev("logs[1]") and "set and shown" in ev("logs[1]"),
          str(ev("logs[1]")))
    ex("step(30)")
    check(ev("#logs") == 1, "once a minute at most")
    ex("speed5 = 5; step(60)")
    check(ev("#logs") == 1, "not while it runs")
    ex("MP_Takeover, g_controlCenter.getNextSignalTriggersForComposition, A.onRouteSet, A.getShowsStopAspect, Signal_AspectType = nil, nil, nil, nil, nil")
    ex('send("ROUTE_CANCEL", { trainId = 5, signal = "SIG_A" }); step()')

    print("== a train's routes are linked one after the other")
    ex('train9 = puppet(9, 100)')
    ex('send("ROUTE_SET", { trainId = 9, signal = "SIG_A", route = 1, target = "SIG_B" })')
    ex('send("ROUTE_SET", { trainId = 9, signal = "SIG_B", route = 1, target = "SIG_C" })')
    ex("step()")
    ex('''for _, a in pairs(MP_Signals.applied) do
            if a.route.trainId == 9 and a.route.signal == "SIG_A" then intoB = a.routeSection end
            if a.route.trainId == 9 and a.route.signal == "SIG_B" then outB = a.routeSection end
          end''')
    check(ev("intoB ~= nil and outB ~= nil and outB.previousSection == intoB"),
          "set in the same moment: the route from B follows the route into B (server order)")
    check(ev("intoB.previousSection == nil"), "the first route has none")
    ex('send("ROUTE_SET", { trainId = 10, signal = "SIG_B", route = 1, target = "SIG_C" })')
    ex("step()")
    check(ev("last().previousSection == nil"), "another train's route into B is no predecessor")
    ex('send("TRAIN_REMOVE", { trainId = 9, reason = 0 }); send("TRAIN_REMOVE", { trainId = 10, reason = 0 }); step()')

    print("== waiting for the train's previous route is normal")
    slow = stat("slow")
    ex("blocked = true; puppet(9, 100)")
    ex('send("ROUTE_SET", { trainId = 9, signal = "SIG_A", route = 1, target = "SIG_B" })')
    ex('send("ROUTE_SET", { trainId = 9, signal = "SIG_B", route = 1, target = "SIG_C" })')
    ex("step(20)")
    check(stat("slow") == slow + 1, "only the route that is stuck is logged, not the one waiting behind it")
    ex("blocked = false; step()")

    print("== the aspect a train passed, for the log")
    ex("""for _, a in pairs(MP_Signals.applied) do if a.route.trainId == 9 and a.route.signal == "SIG_A" then intoB = a.routeSection end end
          A.name, A.currentAspect = "Go#D1", "Hp3"
          A.getShowsStopAspect = function() return A.currentAspect == "Hp0" end
          A.getSpeedLimit = function() return 25 end
          step(); intoB._hasTrainEntered = true; A.currentAspect = "Hp0"; step()""")
    check(ev("MP_Signals.passed[9]") == "Go#D1 Hp3 25, route by speed", "the signal passed last, as it was before the train passed")
    ex('send("TRAIN_REMOVE", { trainId = 9, reason = 0 }); step()')

    print("== why a signal of an interlocking shows its aspect, for the log")
    ex("""shownFor = nil
          local il = { onRouteShown = function(m, rs, route) shownFor = route end }
          MP_Signals.installOwnLocks({ isPathLocked = function() return false end, getInterlocking = function() return il end })
          local a, b, c = { signal = { name = "Go#D1" } }, { signal = { name = "Go#A1" } }, nil
          local onward = { mpTrainId = 7, sourceTrigger = b, targetTrigger = c }
          choice = { mpTrainId = 6, sourceTrigger = a, targetTrigger = b, nextSection = onward }
          d16 = { name = "d1-6" }
          il:onRouteShown(choice, d16)
          own = { sourceTrigger = a, targetTrigger = b }
          il:onRouteShown(own, d16)""")
    check(ev("choice.mpChoice") == "d1-6 (train 6 Go#D1>Go#A1, train 7 Go#A1>-)", "the route and the sections ahead")
    check(ev("shownFor == d16") and ev("own.mpChoice") is None, "the game's own function still runs; its own trains are left alone")

    print("== a train that turns: the way out by the signal behind it")
    ex("""for key in pairs(MP_World.routes) do MP_World:removeRoute(key) end; step(); logs = {}; blocked = false
      puppet(5, 200)
      RouteSection.setTurnaround = function(rs, turns) rs.doTurnaround = turns end
      send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" }); step(); arrival = last()
      arrival._hasTrainEntered, arrival.reverseTrigger = true, E.triggerVisual      -- it leaves again by E
      MP_Puppets.puppets[5].controller.getLeadingEnd = function(c, direction) if direction == 1 then return 2, 10 end; return 1, 590 end
      send("ROUTE_SET", { trainId = 5, signal = "SIG_E", route = 2, target = "SIG_B" }); step(); out = last()""")
    check(ev("out ~= arrival and out.previousSection == arrival and arrival.doTurnaround == true"),
          "linked to the route it came in on, which is told that the train turns")
    gone = stat("gaveUp")
    ex("step(1000)")
    check(ev("out.isRouteSet and not out.destroyed") and stat("gaveUp") == gone, "the driver stays at the old end for long: the route stays")
    ex("arrival.isKilled = true; step(1000)")
    check(ev("not out.destroyed") and stat("gaveUp") == gone, "also without the route it came in on: its other end stands before the signal")
    ex("""MP_Puppets.puppets[5].controller.getLeadingEnd = function() return 2, 10 end; step(1000)""")
    check(ev("out.destroyed") and stat("gaveUp") == gone + 1, "neither end does: given up")
    ex("RouteSection.setTurnaround = nil; puppet(5, 200)")

    print("== background traffic (timetable hidden from the menus)")
    n, wanted = ev("count()"), ev("MP_World.routeCount")
    ex('MP_World.trains[11] = { id = 11, hidden = true }')
    ex('send("ROUTE_SET", { trainId = 11, signal = "SIG_A", route = 1, target = "SIG_B" }); step()')
    check(ev("count()") == n + 1 and ev("MP_World.routeCount") == wanted + 1, "gets its routes as any other train")
    ex('send("TRAIN_REMOVE", { trainId = 11, reason = 0 }); step()')
    check(ev("last().destroyed") and ev("MP_World.routeCount") == wanted, "and loses them when it is gone")

    print("== a train left out here (the player's density of AI lines)")
    ex('MP_World.trains[12] = { id = 12, hidden = true, leftOut = true }; n = count()')
    ex('send("ROUTE_SET", { trainId = 12, signal = "SIG_A", route = 1, target = "SIG_B" }); step()')
    check(ev("count() == n") and ev("MP_World.routeCount") == wanted, "no route here, nothing to leave its signal at proceed")
    ex('MP_World.trains[12].leftOut = false; send("ROUTE_SET", { trainId = 12, signal = "SIG_A", route = 1, target = "SIG_B" }); step(); rs = last()')
    check(ev("count() == n + 1"), "setting raised: its routes as any other train's")
    ex('MP_World.trains[12].leftOut = true; step()')
    check(ev("rs.destroyed") and ev("MP_World.routeCount") == wanted, "setting turned down: taken away")
    ex('MP_World.trains[12] = nil')

    print("== puppet respawned or gone")
    ex('send("ROUTE_SET", { trainId = 5, signal = "SIG_A", route = 1, target = "SIG_B" })')
    ex("step(); rs = last()")
    ex("MP_Signals:onPuppetGone(5); MP_Puppets.puppets[5] = nil")
    check(ev("rs.trainComposition") is None, "puppet gone: the route watches the track")
    ex("newTrain = puppet(5, 210); step()")
    check(ev("rs.trainComposition == newTrain"), "respawned: watches the new puppet")

    print("== train removed on the server")
    ex('send("TRAIN_REMOVE", { trainId = 5, reason = 0 })')
    ex("step()")
    check(ev("rs.destroyed") and ev("MP_World.routeCount") == 0, "its routes are destroyed")

    print("== session ends")
    ex('send("ROUTE_SET", { trainId = 8, signal = "SIG_A", route = 1, target = "SIG_B" })')
    ex("step(); rs = last()")
    ex("active = false; step()")
    check(ev("rs.destroyed") and ev("next(MP_Signals.applied)") is None, "all routes taken away")
    print("   status:", ev("MP_Signals:getStatusText()"))

    aspects()

    print()
    print("RESULT: " + ("ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}"))
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
