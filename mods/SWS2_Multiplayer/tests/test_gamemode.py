"""Test of the scenario class in Lua/MP_GameMode.lua with stand-ins for the game: the menu
keys while a menu is open, and the station the player starts at.

  pip install lupa
  python tests/test_gamemode.py
"""
import os
import sys

from lupa import luajit21 as lj
from codec import load_patches

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_DIR = os.path.join(os.path.dirname(HERE), "Lua")

STUBS = r'''
function Class(name, base, parent)
  base = base or {}
  base._mt = { __index = base }
  base.class = function() return base end
  base.emptyNew = function(class) return setmetatable({}, class._mt) end
  if parent then setmetatable(base, { __index = parent }) end
  return base
end
EventManager = { addModListener = function(t) end, addDelayedCall = function(owner, delay, fn) fn() end }
Utils = { getMidnightTime = function(t) return t end }
GameplayStatics = { getIsPaused = function() return false end, setIsPaused = function() end }
clock = 0
MP_Net = { log = function(fmt, ...) end, now = function() return clock end, getPendingCount = function() return 0 end }
MP_Gate = { addListener = function() end }
MP_Texts = { install = function() end }
MP_Settings = { show = function() settingsShown = true end }
MP_World = { getOSTime = function() return 0 end, getWeather = function() end, getTimeText = function() return "" end }
MP_Session = { state = "connected", server = { mapName = "Berlin" }, notify = function() end, setLoading = function() end }
function MP_Session:stop(reason) self.lastStopReason = reason end

-- as the game's InputMapper: the first one to ask for a key takes the press away from the others
KEYS = { Escape = "Escape", UI_Back = "Escape", SandboxMenu = "F1", DriversViewSettings = "F2" }
PRESSED = {}
g_inputMapper = {}
function g_inputMapper:getKeyDown(name)
  local key = KEYS[name]
  if key and PRESSED[key] then PRESSED[key] = nil; return true end
  return false
end
g_GUI = { activeScreen = nil, popups = 0 }
function g_GUI:anyPopupActive() return self.popups > 0 end

-- as SSB_BaseScenario.update
SSB_BaseScenario = Class("SSB_BaseScenario")
function SSB_BaseScenario:onScenarioStarted() end
function SSB_BaseScenario:update(dt)
  if self.driversViewSettings ~= nil then
    if g_inputMapper:getKeyDown("DriversViewSettings") or g_inputMapper:getKeyDown("Escape") then
      self.driversViewSettings = nil; g_GUI.popups = g_GUI.popups - 1
    end
  elseif not self.cantPause and g_inputMapper:getKeyDown("Escape") then self:openMenu("pause")
  elseif not self.cantPause and g_inputMapper:getKeyDown("SandboxMenu") then self:openMenu("sandbox")
  elseif not self.cantPause and g_inputMapper:getKeyDown("DriversViewSettings") then
    self.driversViewSettings = {}; g_GUI.popups = g_GUI.popups + 1
  end
end
function SSB_BaseScenario:openMenu(name) g_GUI.activeScreen = g_GUI.activeScreen or name end
SSB_ScenarioSandboxMode = Class("SSB_ScenarioSandboxMode", nil, SSB_BaseScenario)
function SSB_ScenarioSandboxMode:startLoading() self.isLoading = true; self.controlCenter = { mpNoAISpawning = true } end
SSB_FreePlayController = Class("SSB_FreePlayController")
function SSB_FreePlayController:new(scenario) return setmetatable({ scenario = scenario }, SSB_FreePlayController._mt) end
function SSB_FreePlayController:getMenuActions() return {} end

TestMap = Class("TestMap")
function TestMap:new() return setmetatable({ stations = {} }, TestMap._mt) end
g_contentManager = {}
function g_contentManager:getDataTable(kind, prefix, name) return { contentName = name, title = name, class = TestMap } end

-- a frame with a key press: the scenario updates first, then the open menu (SSB_Legend)
function press(key)
  PRESSED = { [key] = true }
  g_scenario:update(0.02)
  if g_GUI.activeScreen ~= nil and g_inputMapper:getKeyDown("UI_Back") then g_GUI.activeScreen = nil end
  PRESSED = {}
end
'''

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def main():
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(STUBS)
    for name in ("MP_Config.lua", "MP_GameMode.lua"):
        with open(os.path.join(LUA_DIR, name), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
    ev, ex = L.eval, L.execute

    check(ev("MP_GameMode:start()") is True and ev("g_scenario.isMultiplayer") is True, "multiplayer scenario started")
    check(ev("settingsShown") is True, "with the mod's section in the game's settings")

    print("== Escape opens and closes the menu")
    ex('press("Escape")')
    check(ev("g_GUI.activeScreen") == "pause", "Escape opens the pause menu")
    ex('press("Escape")')
    check(ev("g_GUI.activeScreen") is None, "Escape again closes it")
    ex('press("Escape")')
    check(ev("g_GUI.activeScreen") == "pause", "and opens it once more")
    ex('press("F1")')
    check(ev("g_GUI.activeScreen") == "pause", "the sandbox menu's key does nothing in the menu, as in singleplayer")
    ex('press("Escape")')

    print("== questions and the driver's view settings")
    ex('g_GUI.popups = 1; press("Escape")')
    check(ev("g_GUI.activeScreen") is None, "Escape doesn't open the menu behind a question")
    ex('g_GUI.popups = 0; press("F2")')
    check(ev("g_scenario.driversViewSettings") is not None, "driver's view settings opened")
    ex('press("Escape")')
    check(ev("g_scenario.driversViewSettings") is None and ev("g_GUI.popups") == 0, "Escape closes them")
    ex('press("F1")')
    check(ev("g_GUI.activeScreen") == "sandbox", "after that the menu keys work again")

    print("== when the server is told that the map has loaded")
    ex('''g_GUI.activeScreen = nil
      function join()          -- from the main menu, until the map loads
        g_scenario, told = nil, {}
        MP_Session.state = "joining"; MP_GameMode:updateNoPause(0)
        MP_Session.state, MP_Session.server = "connected", { mapName = "Berlin" }
        MP_World.clock = {}
        MP_Session.setLoading = function(self, loading) self.loading = loading; table.insert(told, tostring(loading)) end
        frames(0.1)
      end
      function frames(seconds, length)
        for _ = 1, math.floor(seconds / (length or 0.05) + 0.5) do clock = clock + (length or 0.05); MP_GameMode:updateNoPause(length or 0.05) end
      end
      function said() return table.concat(told, " ") end
      function SSB_FreePlayController:onScenarioStarted() end
      function SSB_FreePlayController:spawnPlayerAtStation() end
      MP_GameMode.installTakeover = MP_GameMode.installTakeover or function() end''')

    def started():
        ex("g_scenario.isLoading = false; g_scenario.hasGameStarted = false; g_scenario:onScenarioStarted()")

    ex("join()")
    check(ev("said()") == "true" and ev("g_scenario.isLoading") is True, "loading: said before it starts")
    started()
    ex("frames(50)")
    check(ev("said()") == "true", "the scenario has started, the level is still streamed in: still loading")
    ex("g_scenario.hasGameStarted = true; frames(0.05)")
    check(ev("said()") == "true false", "the game runs: playing")
    ex("frames(20)")
    check(ev("said()") == "true false", "said once")
    ex("join()")
    started()
    ex("frames(4)")
    check(ev("said()") == "true", "another join: from the beginning")
    ex("g_scenario.hasGameStarted = true; frames(0.05)")
    check(ev("said()") == "true false", "and said again")

    print("== the station to start at")
    ex('''function start(mapName, stations)
      g_GUI.activeScreen, MP_Session.server.mapName = nil, mapName
      TestMap.new = function() return setmetatable({ stations = stations }, TestMap._mt) end
      assert(MP_GameMode:start())
      local station = MP_GameMode.pickSpawnStation(g_scenario.map, g_scenario.gameConfig.station)
      return station and station.nameShort
    end
    function station(name, platforms, hidden, duplicate)
      return { nameShort = name, platforms = platforms, isHidden = hidden, isDuplicate = duplicate }
    end
    ONE = { ["1"] = {} }
    HAMBURG = { AAW = station("AAW", ONE, true), BA = station("BA", ONE), AL = station("AL", ONE) }
    BERLIN = { A = station("A", {}, true), Ap = station("Ap", ONE, false, true), Au = station("Au", ONE, false), Zo = station("Zo", ONE) }''')
    check(ev('start("Hamburg", HAMBURG)') == "BA", "Hamburg: Barmbek")
    check(ev('start("Berlin", BERLIN)') == "Au", "Berlin: the first visible station with platforms")
    check(ev('start("Mod.Hamburg", HAMBURG)') == "AL", "another map: no hidden station, even if it is the first by name")
    check(ev('start("Mod", { X = station("X", ONE, true), Y = station("Y", {}) })') == "X", "only hidden stations with platforms: one of them")
    check(ev('start("Mod", {})') is None, "no stations: none")
    ex('MP_Config.SPAWN_STATION = "AAW"')
    check(ev('start("Hamburg", HAMBURG)') == "AAW", "SPAWN_STATION goes before all")

    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
