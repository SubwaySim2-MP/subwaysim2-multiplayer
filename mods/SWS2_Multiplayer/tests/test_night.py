"""Test of the night trips before weekdays (Lua/MP_Night.lua) with stand-ins for the game's
timetables and ControlCenter.

  pip install lupa
  python tests/test_night.py
"""
import os
import sys

from lupa import luajit21 as lj

LUA_DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "Lua")

STUBS = r"""
Timetable = {}; Timetable.__index = Timetable
function Timetable.new(key) return setmetatable({ key = key, departureTime = 60 }, Timetable) end
function Timetable:clone() local c = Timetable.new(self.key); c.followupTimetable = self.followupTimetable; return c end
function Timetable:setDate(t) self.midnight, self.datePrefix = t, os.date("%y-%m-%d_", t) end
function Timetable:getDate() return self.midnight end
function Timetable:getLatestUniqueId() return self.datePrefix .. self.key end
function Timetable:setSourceTimetable(t) self.sourceTimetable = t end
function Timetable:setFollowupTimetable(t) self.followupTimetable = t end

ControlCenter = {}; ControlCenter.__index = ControlCenter
function ControlCenter:new() return setmetatable({ list = {} }, ControlCenter) end
function ControlCenter:getTimetables() return self.list end
function ControlCenter:addTimetableScheduled(tt) table.insert(self.list, tt) end
function ControlCenter:getTimetableById(id) for _, tt in ipairs(self.list) do if tt:getLatestUniqueId() == id then return tt end end end
-- as the game: the trips of the day, here three linked ones
function ControlCenter:_generateTimetables(noon)
  planned = (planned or 0) + 1
  plannedFor = os.date("%Y-%m-%d %A", noon)
  local midnight = noon - 43200
  local a, b, c = Timetable.new("A:0100_B:0105"), Timetable.new("B:0110_A:0115_SR"), Timetable.new("A:0400_B:0405")
  a.followupTimetable, b.sourceTimetable, b.followupTimetable, c.sourceTimetable = b, a, c, b
  for _, tt in ipairs({ a, b, c }) do tt:setDate(midnight); self:addTimetableScheduled(tt) end
end

logged = {}
MP_Net = { log = function(f, ...) table.insert(logged, string.format(f, ...)) end }
MP_World = { night = {} }
MP_Puppets = { timetableIndex = {} }
g_controlCenter = ControlCenter:new()
g_scenario = { hasGameStarted = false, map = { registerTimetables = function() end } }
"""

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def main():
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(STUBS)
    with open(os.path.join(LUA_DIR, "MP_Night.lua"), encoding="utf-8") as f:
        L.execute(f.read())
    ev, ex = L.eval, L.execute
    monday = 20801  # 2026-12-14, days since 1970-01-01

    def names():
        return ev("(function() local t = {} for _, tt in ipairs(g_controlCenter.list) do t[#t + 1] = tt:getLatestUniqueId() end return table.concat(t, ' ') end)()")

    ex(f'MP_World.night[{monday}] = {{ "A:0100_B:0105" }}; MP_Night:update()')
    check(names() == "" and ev("planned") is None, "nothing before the scenario runs")

    ex("g_scenario.hasGameStarted = true; MP_Night:update()")
    check(names() == "26-12-14_A:0100_B:0105", "the named trip of Saturday, on the Monday")
    check(ev("plannedFor") == "2026-12-19 Saturday", "planned as the coming Saturday")
    check(ev("MP_Puppets.timetableIndex") is None, "the trains look the timetables up anew")

    ex(f'table.insert(MP_World.night[{monday}], "B:0110_A:0115_SR"); MP_Night:update(); MP_Night:update()')
    check(names() == "26-12-14_A:0100_B:0105 26-12-14_B:0110_A:0115_SR", "a second message adds its trips, none twice")
    check(ev("g_controlCenter.list[1].followupTimetable == g_controlCenter.list[2]") and ev("g_controlCenter.list[2].sourceTimetable == g_controlCenter.list[1]"),
          "linked, also across the two messages")
    check(ev("g_controlCenter.list[2].followupTimetable") is None, "but not on into Saturday's morning")

    ex(f'MP_World.night[{monday + 1}] = {{ "A:0100_B:0105", "no:such" }}; MP_Night:update()')
    check("26-12-15_A:0100_B:0105" in names() and ev("planned") == 1, "the next day from the same Saturday, planned once")
    check("1 not found" in ev("logged[#logged]"), "a trip this game doesn't have is said in the log")

    ex("g_controlCenter.list = {}; MP_Night:update()")
    check(len(names().split()) == 3, "added again when the game plans its timetables anew")

    print("\n%d failure(s)" % len(fails) if fails else "\nall passed")
    sys.exit(1 if fails else 0)


if __name__ == "__main__":
    main()
