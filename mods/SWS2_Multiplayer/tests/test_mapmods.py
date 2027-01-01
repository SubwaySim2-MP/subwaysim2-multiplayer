"""Test of MP_MapCheck.explain: which mod a player who is turned away for the map is told about.
Mods run in environments of their own, as the game's main.lua makes them.

  pip install lupa
  python tests/test_mapmods.py
"""
import os
import sys

from lupa import luajit21 as lj

LUA_DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "Lua")

STUBS = r'''
EventManager = { addModListener = function() end }
MP_Gate = { addListener = function() end }
MP_Net = { log = function() end }

BaseMap = { loadLevelInstances = function() end, announceStop = function() end }
MapBerlin = setmetatable({ new = function() end, loadTimetables = function() end, announceStop = function() end },
  { __index = BaseMap })
ModMap = setmetatable({}, { __index = BaseMap })
local maps = { Berlin = { class = MapBerlin }, ["mods.Gesamt.Grossprofil"] = { class = ModMap } }
g_contentManager = { getDataTable = function(self, kind, prefix, name) return maps[name] end }

-- as createSandboxEnvironment() in main.lua
function mod(name, code)
  local env = {}
  env._G = env
  setmetatable(env, { __index = _G })
  _G[name] = env
  if code then
    local f = assert(loadstring(code))
    setfenv(f, env)
    f()
  end
end
'''

REASON = "Your map Berlin is not the server's (the timetables differ)"
fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def game(*mods):
    lua = lj.LuaRuntime(unpack_returned_tuples=True)
    lua.execute(STUBS)
    for name in ("MP_Texts.lua", "MP_MapCheck.lua"):
        with open(os.path.join(LUA_DIR, name), encoding="utf-8") as f:
            lua.execute(f.read())
    for name, code in mods:
        lua.globals().mod(name, code)
    return lambda reason=REASON, map_name="Berlin": lua.globals().MP_MapCheck.explain(reason, map_name)


def main():
    announcements = ("Announcements", "function MapBerlin.announceStop() end")
    text = game(announcements, ("Extra_Trips", "local old = MapBerlin.loadTimetables\n"
                                "function MapBerlin.loadTimetables(self) old(self) end"))()
    check("changes the map: Extra_Trips." in text, f"the mod that replaced the timetables is named: {text}")
    check("Announcements" not in text, "  not one that only replaced an announcement")

    text = game(("Level", "function BaseMap.loadLevelInstances() end"))()
    check("changes the map: Level." in text, f"a patch of what the map inherits: {text}")

    text = game(announcements, ("Overlay", None))()
    check(text.startswith(REASON) and "may change the map: Announcements, Overlay" in text,
          f"nobody found: the server's reason and the mods: {text}")

    check(game()() == REASON, "no other mods: the server's reason as it is")
    kicked = "You were kicked"
    check(game(("Extra_Trips", "function MapBerlin.new() end"))(kicked) == kicked, "another reason stays as it is")

    gesamt = ("Gesamt", "function ModMap.new() end")
    reason = "Your version of the map mod Gesamt is not the server's (the timetables differ)"
    map_name = "mods.Gesamt.Grossprofil"
    check(game(gesamt, ("Overlay", None))(reason, map_name) == reason, "a mod's map: its own mod is not to blame, no list")
    text = game(gesamt, ("Extra_Trips", "function ModMap.registerTimetables() end"))(reason, map_name)
    check("changes the map: Extra_Trips." in text, f"  another mod that changes it is named: {text}")

    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
