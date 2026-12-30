"""Departures of the server's trains on the client: Lua MP_World:hasDeparted
(ControlCenter:hasTrainDeparted for server trains, so the platform displays keep a train
that is still at the platform). The server side (routes out of a station set before
departure, routing time, dwell) is mp-server/tests/traffic.rs.

  pip install lupa

  python tests/test_departure.py
"""
import os
import sys
from codec import load_patches

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_DIR = os.path.join(os.path.dirname(HERE), "Lua")

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


LUA_STUBS = r'''
clock = 0
MP_Net = { now = function() return clock end, log = function() end }
EventManager = { addModListener = function() end }
MP_Gate = { addListener = function() end }
stations = {}
for i = 1, 4 do
  stations[i] = { name = "S" .. i, platforms = { ["1"] = { platformSide = 1, compositions = {} }, ["2"] = { platformSide = 1, compositions = {} } } }
end
local TT = {}
TT.__index = TT
function TT:getStop(i) local s = stations[self.rev and 5 - i or i]; return s and { station = s, platform = self.moved and self.moved[i] or "1" } end
function TT:getTimeUntilDeparture(i) return self.due or 0, 100 end
TT_C = setmetatable({ name = "C" }, TT)
TT_B = setmetatable({ name = "B", rev = true }, TT)
TT_A = setmetatable({ name = "A", followupTimetable = TT_B }, TT)
COMP = { mpTrainId = 1, timetable = TT_A }
function TT:modifyPlatform(i, p) self.moved = self.moved or {}; self.moved[i] = p end
function TT:getUniqueFollowupTimetable() return self.followupTimetable end
function TT:getLastPassengerStopIndex() return 4 end
function TT:continueToFollowupWithPassengers() return self.followupTimetable ~= nil end
g_controlCenter = { getActiveRouteSection = function(cc, segment) return sections and sections[segment] end }
function listAt(i, planned) return MP_World:nextDepartures(stations[i], function() return planned end) end
function names(list) local t = {} for _, d in ipairs(list) do t[#t + 1] = d.timetable.name .. d.stopIndex .. "/" .. d.platform end return table.concat(t, " ") end
MP_Puppets = { puppets = { [1] = { composition = COMP } }, findTimetable = function(self, key, day)
  if key == "a" then return TT_A end
  if key == "b" then return TT_B end
  if key == "run" then return RUN end
end }
-- the player's density of AI lines (MP_Puppets)
function MP_Puppets:isLeftOut(train) return leftOut == true end
function MP_Puppets.isLeftOutTimetable(tt) return leftOut == true end
-- a turn behind a terminus: platform 2, siding 3 (no platform side), platform 1
PB = { platforms = { ["1"] = { platformSide = 1, compositions = {}, centerSegment = 1 }, ["2"] = { platformSide = 1, compositions = {}, centerSegment = 2 }, ["3"] = { compositions = {}, centerSegment = 3 } } }
RUN = setmetatable({ name = "R", stops = {} }, { __index = function(_, k) return k ~= "moved" and TT[k] or nil end })
for i, p in ipairs({ "2", "3", "1" }) do RUN.stops[i] = { station = PB, platform = p } end
function RUN:getStop(i) return self.stops[i] end
function RUN:modifyPlatform(i, p) self.stops[i].platform = p end
function runPlatforms() return RUN.stops[1].platform .. RUN.stops[2].platform .. RUN.stops[3].platform end
function atPB() return names(MP_World:nextDepartures(PB, function() return {} end)) end
function send(msgType, data) MP_World:onReliableMessage(MP_Msg[msgType], data) end
'''


def lua_part():
    print("== hasTrainDeparted for server trains")
    try:
        import lupa.luajit21 as lj
    except ImportError:
        try:
            import lupa as lj
        except ImportError:
            print("SKIP: lupa not installed")
            return
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(LUA_STUBS)
    for script in ("MP_Config.lua", "MP_Protocol.lua", "MP_World.lua"):
        with open(os.path.join(LUA_DIR, script), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
    L.execute("MP_World:reset()")
    ev, ex = L.eval, L.execute
    ex('send("TRAIN_SPAWN", { trainId = 1, line = "U1", service = "", composition = "x", length = 80, hidden = 0, '
       'load = 0, tripKey = "a", tripDay = 1, stopIndex = 3 })')
    check(ev("MP_World:hasDeparted(TT_A, 2)") is True and ev("MP_World:hasDeparted(TT_A, 3)") is False
          and ev("MP_World:hasDeparted(TT_A, 4)") is False, "spawned at stop 3: stop 2 departed, 3 and 4 not")
    check(ev("MP_World:hasDeparted(TT_B, 1)") is False, "the train's next trip: not departed, however late")
    check(ev("MP_World:hasDeparted(TT_C, 3)") is None, "a timetable no server train runs: the game decides")
    ex("leftOut, clock = true, clock + 2")
    check(ev("MP_World:hasDeparted(TT_A, 3)") is None and ev("MP_World:hasDeparted(TT_B, 1)") is None,
          "a train left out here: the game decides, as in singleplayer")
    ex("leftOut, clock = false, 0; MP_World.timetableTrains = nil")
    ex('stations[3].platforms["2"].compositions[COMP] = true')
    ex('send("TRAIN_DEPART", { trainId = 1, load = 10 })')
    check(ev("MP_World:hasDeparted(TT_A, 3)") is False, "doors shut at stop 3, still at the platform: not departed")
    ex('planned = { { timetable = TT_C, stopIndex = 3, platform = "1", timeUntilDeparture = 1 }, { timetable = TT_A, stopIndex = 3, platform = "1", timeUntilDeparture = 0 } }')
    check(ev("names(listAt(3, planned))") == "A3/2 C3/1",
          "departures: the train at the platform first, at the platform it uses, once")
    check(ev("TT_A.moved[3]") == "2", "the platform it uses is written into its timetable")
    check(ev("names(listAt(3, {}))") == "A3/2", "listed even when the game's list lacks it")
    check(ev("names(listAt(2, planned))") == "A3/1 C3/1", "no train at the platforms: the planned ones by time")
    ex('sections = { [42] = { mpTrainId = 1 } }; stations[4].platforms["2"].centerSegment = 42')
    check(ev("names(listAt(4, {}))") == "A4/2" and ev("TT_A.moved[4]") == "2",
          "route set to platform 2 of the next station: listed there before it arrives")
    ex('sections = nil; TT_B.due = 9; ends = { { timetable = TT_A, stopIndex = 4, platform = "1", timeUntilDeparture = 2 }, '
       '{ timetable = TT_C, stopIndex = 1, platform = "1", timeUntilDeparture = 5 } }')
    check(ev("names(listAt(4, ends))") == "C1/1 A4/1", "a trip ending here is sorted by the departure of the next one")
    ex('send("TRAIN_STOP", { trainId = 1, doors = 0, load = 10, tripKey = "a", tripDay = 1, stopIndex = 4 })')
    check(ev("MP_World:hasDeparted(TT_A, 3)") is False
          and ev("names(listAt(3, {}))") == "A3/2",
          "a player's train sent to stop 4 but still at stop 3: not departed from it")
    ex('send("TRAIN_STOP", { trainId = 1, doors = 0, load = 10, tripKey = "a", tripDay = 1, stopIndex = 3 }); '
       'send("TRAIN_DEPART", { trainId = 1, load = 10 }); stations[3].platforms["2"].compositions[COMP] = nil')
    check(ev("MP_World:hasDeparted(TT_A, 3)") is True and ev("MP_World:hasDeparted(TT_A, 4)") is False,
          "out of the platform: departed")
    ex('send("TRAIN_STOP", { trainId = 1, doors = 1, load = 10, tripKey = "a", tripDay = 1, stopIndex = 4 })')
    check(ev("MP_World:hasDeparted(TT_A, 4)") is False and ev("MP_World:hasDeparted(TT_A, 3)") is True,
          "at stop 4 (even after its departure time): not departed")
    ex('send("TRAIN_STOP", { trainId = 1, doors = 1, load = 10, tripKey = "b", tripDay = 1, stopIndex = 1 })')
    ex("clock = 2")
    check(ev("MP_World:hasDeparted(TT_B, 1)") is False and ev("MP_World:hasDeparted(TT_A, 4)") is None,
          "next trip: its timetable now, the old one is the game's again")
    print("== another platform from the server")
    ex('TT_A.moved, TT_B.moved = nil, nil; function platform(key, i, p) send("TRAIN_PLATFORM", { trainId = 1, tripKey = key, tripDay = 1, stopIndex = i, platform = p }) end; '
       'MP_Takeover = { onPlatformChanged = function(_, id, tt, i) told = id .. tt.name .. i end }; platform("a", 4, "2")')
    check(ev("TT_A.moved[4]") == "2" and ev("told") == "1A4", "written into the timetable, the player's tasks are told")
    ex('told = nil; platform("a", 4, "2")')
    check(ev("told") is None, "the same once more: nothing happens")
    ex('platform("b", 2, "2")')
    check(ev("TT_B.moved[2]") == "2" and ev("told") == "1B2", "a stop of the train's next trip")
    ex('platform("a", 4, "1")')
    check(ev("TT_A.moved[4]") == "1", "and back to the planned one")
    ex('find = MP_Puppets.findTimetable; MP_Puppets.findTimetable = function() end; told = nil; platform("a", 3, "2")')
    check(ev("told") is None and ev("#MP_World.trains[1].platforms") == 1, "no timetable yet: it waits")
    ex("MP_Puppets.findTimetable = find; MP_World:writePlatforms(MP_World.trains[1])")
    check(ev("TT_A.moved[3]") == "2" and ev("MP_World.trains[1].platforms") is None, "until the train's trip is known")
    # the game takes the next timetable along if it left from the same platform before
    ex("""modify = TT_A.modifyPlatform
      TT_A.modifyPlatform = function(self, i, p) modify(self, i, p); TT_B.moved = TT_B.moved or {}; TT_B.moved[1] = p end
      platform("b", 1, "1"); platform("a", 4, "2")""")
    check(ev("TT_A.moved[4]") == "2" and ev("TT_B.moved[1]") == "1", "a track the server has given the next trip stays")
    ex('MP_World.toldPlatforms[TT_B] = nil; platform("a", 4, "1"); platform("a", 4, "2")')
    check(ev("TT_B.moved[1]") == "2", "else it goes along, as in the game")
    ex('TT_A.modifyPlatform = nil; platform("a", 4, "1"); TT_B.moved = nil')
    ex("MP_Takeover = nil")
    print("== a turn in the siding behind a terminus")
    ex('COMP.timetable = RUN; clock = 4; PB.platforms["2"].compositions[COMP] = true; '
       'send("TRAIN_STOP", { trainId = 1, doors = 0, load = 0, tripKey = "run", tripDay = 1, stopIndex = 2 })')
    check(ev("atPB()") == "R1/2" and ev("runPlatforms()") == "231",
          "on its way to the siding, its rear still at platform 2: the siding stays its next stop")
    ex('PB.platforms["2"].compositions[COMP] = nil; PB.platforms["3"].compositions[COMP] = true; sections = { [1] = { mpTrainId = 1 } }')
    check(ev("atPB()") == "R3/1" and ev("runPlatforms()") == "231",
          "in the siding, the route to platform 1 set: the siding stays its stop")
    ex('RUN.stops[1].platform = "4"; sections = { [2] = { mpTrainId = 1 } }')
    check(ev("atPB()") == "R3/2" and ev("runPlatforms()") == "432",
          "sent back to another platform than planned: only the stop after the siding changes")


if __name__ == "__main__":
    lua_part()
    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    sys.exit(1 if fails else 0)
