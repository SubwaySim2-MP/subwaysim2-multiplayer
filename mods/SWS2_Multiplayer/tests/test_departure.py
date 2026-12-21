"""Departures of the server's trains on the client: Lua MP_World:hasDeparted
(ControlCenter:hasTrainDeparted for server trains, so the platform displays keep a train
that is still at the platform). The server side (routes out of a station set before
departure, routing time, dwell) is mp-server/tests/traffic.rs.

  pip install lupa

  python tests/test_departure.py
"""
import os
import sys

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
function TT:getStop(i) local s = stations[self.rev and 5 - i or i]; return s and { station = s, platform = "1" } end
function TT:getTimeUntilDeparture(i) return self.due or 0, 100 end
TT_C = setmetatable({ name = "C" }, TT)
TT_B = setmetatable({ name = "B", rev = true }, TT)
TT_A = setmetatable({ name = "A", followupTimetable = TT_B }, TT)
COMP = { mpTrainId = 1, timetable = TT_A }
function names(list) local t = {} for _, d in ipairs(list) do t[#t + 1] = d.timetable.name .. d.stopIndex .. "/" .. d.platform end return table.concat(t, " ") end
MP_Puppets = { puppets = { [1] = { composition = COMP } }, findTimetable = function(self, key, day)
  if key == "a" then return TT_A end
  if key == "b" then return TT_B end
end }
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
    L.execute("MP_World:reset()")
    ev, ex = L.eval, L.execute
    ex('send("TRAIN_SPAWN", { trainId = 1, line = "U1", service = "", composition = "x", length = 80, hidden = 0, '
       'load = 0, tripKey = "a", tripDay = 1, stopIndex = 3 })')
    check(ev("MP_World:hasDeparted(TT_A, 2)") is True and ev("MP_World:hasDeparted(TT_A, 3)") is False
          and ev("MP_World:hasDeparted(TT_A, 4)") is False, "spawned at stop 3: stop 2 departed, 3 and 4 not")
    check(ev("MP_World:hasDeparted(TT_B, 1)") is False, "the train's next trip: not departed, however late")
    check(ev("MP_World:hasDeparted(TT_C, 3)") is None, "a timetable no server train runs: the game decides")
    ex('stations[3].platforms["2"].compositions[COMP] = true')
    ex('send("TRAIN_DEPART", { trainId = 1, load = 10 })')
    check(ev("MP_World:hasDeparted(TT_A, 3)") is False, "doors shut at stop 3, still at the platform: not departed")
    ex('planned = { { timetable = TT_C, stopIndex = 3, platform = "1" }, { timetable = TT_A, stopIndex = 3, platform = "1" } }')
    check(ev("names(MP_World:addTrainsAtPlatforms(stations[3], planned))") == "A3/2 C3/1",
          "departures: the train at the platform first, at the platform it uses, once")
    check(ev("names(MP_World:addTrainsAtPlatforms(stations[3], {}))") == "A3/2", "listed even when the game's list lacks it")
    check(ev("MP_World:addTrainsAtPlatforms(stations[2], planned) == planned"), "no train at the platforms: the game's list")
    ex('send("TRAIN_STOP", { trainId = 1, doors = 0, load = 10, tripKey = "a", tripDay = 1, stopIndex = 4 })')
    check(ev("MP_World:hasDeparted(TT_A, 3)") is False
          and ev("names(MP_World:addTrainsAtPlatforms(stations[3], {}))") == "A3/2",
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


if __name__ == "__main__":
    lua_part()
    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    sys.exit(1 if fails else 0)
