"""Test of the players in the track plan (Lua/MP_TrackPlan.lua, Lua/Patches/TrackPlan.lua) with
stand-ins for the game's track plan widget and painter.

  pip install lupa
  python tests/test_trackplan.py
"""
import os
import sys

from lupa import luajit21 as lj

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_DIR = os.path.join(os.path.dirname(HERE), "Lua")

STUBS = r"""
MP_GameMode = { internal = {}, isMultiplayerScenario = function(s) return s ~= nil and s.isMultiplayer == true end }
clock = 100
MP_Net = { now = function() return clock end }
MP_World = { trains = {} }
MP_Session = { state = "connected", server = { playerId = 1 }, players = { { id = 1, name = "Me" }, { id = 2, name = "Anna" }, { id = 3, name = "Ben" }, { id = 4, name = "Cem" } } }
function MP_Session:getPlayerNameById(id) for _, p in ipairs(self.players) do if p.id == id then return p.name end end end
RailwaySystem = { getLocation = function(segment, distance) return { x = segment * 100 + distance, y = 50 } end }
Vector2 = { new = function(_, x, y) return { x = x, y = y } end }
FlowWidget = { FG_COLOR_YELLOW = "yellow" }
drawn = {}
TrackPlanWidgetPainter = {
  setCurrentImage = function(image) current = image end,
  drawImage = function(pos, size) drawn[#drawn + 1] = { icon = current:match("%.(%w+)$"), x = pos.x, size = size.x } end,
  getScreenPosition = function(pos) return { x = (pos.x - plan.worldMin.x) * scale(), y = pos.y } end,
  getLayerId = function() return 5 end,
}
Widget = { drawText = function(text, pos, size, color, align, angle, layer) drawn[#drawn].text, drawn[#drawn].textX = text, pos.x; assert(layer == 5) end }
SSB_TrackPlanWidget = { onPaint = function() original = (original or 0) + 1 end }
plan = { isInitialized = true, widgetSize = { x = 1000, y = 1000 }, worldMin = { x = 0, y = 0 }, worldMax = { x = 1000, y = 1000 } }
function scale() return plan.widgetSize.y / (plan.worldMax.y - plan.worldMin.y) end
g_scenario = { isMultiplayer = true }
function paint() drawn = {}; SSB_TrackPlanWidget.onPaint(plan); table.sort(drawn, function(a, b) return a.x < b.x end)
  local t = {}; for _, d in ipairs(drawn) do t[#t + 1] = d.icon .. "@" .. d.x .. ":" .. d.text end; return table.concat(t, " | ") end
MP_Avatars = { TIMEOUT = 3, remotes = {} }
function avatar(id, state, trainId, x) MP_Avatars.remotes[id] = { lastRecv = clock, samples = { { state = state, trainId = trainId, world = { x = x or 0, y = 60, z = 0 } } } } end
at = {}
function place(id, state, trainId, x)
  at[id] = state > 0 and { id = id, state = state, trainId = trainId, x = x or 0, y = 60 } or nil
  MP_World.places, MP_World.placesAt = {}, clock
  for _, p in pairs(at) do MP_World.places[#MP_World.places + 1] = p end
end
"""

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def main():
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(STUBS)
    for name in ("MP_TrackPlan.lua", "Patches/TrackPlan.lua"):
        with open(os.path.join(LUA_DIR, name), encoding="utf-8") as f:
            L.execute(f.read())
    ev, ex = L.eval, L.execute
    ex("MP_GameMode.installTrackPlan(); MP_GameMode.installTrackPlan()")

    check(ev("paint()") == "" and ev("original") == 1, "nobody else: the game's own drawing, once")
    ex("""MP_World.trains = { [10] = { id = 10, segment = 2, distance = 5, driverId = 2 }, [11] = { id = 11, segment = 3, distance = 0 },
      [12] = { id = 12, segment = 4, distance = 0, driverId = 1 }, [13] = { id = 13, driverId = 3 } }""")
    check(ev("paint()") == "IconTrain@205:Anna", "a driven train with its driver's name; not AI trains, not the own one, none without a place")
    ex("place(2, 3, 10); place(3, 2, 10); MP_World.trains[13] = nil; place(4, 1, 0, 700)")
    check(ev("paint()") == "IconTrain@205:Anna, Ben | Player@700:Cem", "passengers behind the driver, once each; a person on foot")
    ex("place(3, 4, 12); place(4, 2, 11)")
    check(ev("paint()") == "IconTrain@205:Anna | IconTrain@300:Cem | IconTrain@400:Ben", "passengers of an AI train and of the own one")
    ex("place(3, 2, 99, 800); place(4, 0, 0)")
    check(ev("paint()") == "IconTrain@205:Anna | Player@800:Ben", "an unknown train: a person where they are; no place at all: not shown")
    ex("place(3, 0, 0); place(4, 1, 0, 700); clock = clock + 7")
    check(ev("paint()") == "IconTrain@205:Anna", "no places for a while: walkers vanish, drivers stay")

    print("== near players")
    ex("place(4, 1, 0, 700); avatar(4, 1, 0, 710)")
    check(ev("paint()") == "IconTrain@205:Anna | Player@710:Cem", "their avatar is newer than the list")
    ex("avatar(4, 0, 0)")
    check(ev("paint()") == "IconTrain@205:Anna", "no place any more: gone at once, not where the list had them")
    ex("avatar(4, 1, 0, 710); clock = clock + 4; place(4, 1, 0, 720)")
    check(ev("paint()") == "IconTrain@205:Anna | Player@720:Cem", "out of range: the list again")
    ex("MP_Avatars.remotes = {}; place(4, 0, 0)")

    print("== zoom")
    check(ev("drawn[1].size") == 24 and ev("drawn[1].textX") == 205 + 12 + 4, "zoomed out: 24 px, the name beside it")
    ex("plan.worldMax = { x = 250, y = 250 }; paint()")
    check(ev("drawn[1].size") == 8 and ev("drawn[1].textX") == 205 * 4 + 16 + 4, "closer: 8 m, as the own symbol")
    ex("plan.worldMin, plan.worldMax = { x = 200, y = 40 }, { x = 220, y = 60 }; paint()")
    check(ev("drawn[1].size * scale()") == 128, "no larger than the game's")
    ex("plan.worldMin, plan.worldMax = { x = 500, y = 0 }, { x = 1000, y = 500 }")
    check(ev("paint()") == "", "outside the view: not drawn")

    print("== elsewhere")
    ex("plan.worldMin, plan.worldMax = { x = 0, y = 0 }, { x = 1000, y = 1000 }; g_scenario.isMultiplayer = false")
    check(ev("paint()") == "", "singleplayer: the game's own")
    ex("g_scenario.isMultiplayer = true; MP_Session.state, MP_Session.server = nil, nil")
    check(ev("paint()") == "", "connection lost: nobody")
    ex("plan.isInitialized = nil; paint()")
    check(True, "a plan without a size yet: no error")

    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
