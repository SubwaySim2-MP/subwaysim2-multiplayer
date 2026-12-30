"""Test of a session that ends without the player's doing (kick, ban, timeout, server closed):
the dialog in the running map (Lua/MP_GameMode.lua, MP_Session:lose) and the game letting go
of the train the player drives or sits in, before the server's trains go (MP_Takeover), with
stand-ins for the game. The take-over against real puppets is in test_puppets.py, the
server's side in tests/test_server.py.

  pip install lupa
  python tests/test_sessionlost.py
"""
import os
import sys

from lupa import luajit21 as lj
from codec import load_patches

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_DIR = os.path.join(os.path.dirname(HERE), "Lua")

STUBS = r'''
EventManager = { addModListener = function() end, addDelayedCall = function(owner, delay, fn) fn() end }
MP_Gate = { addListener = function() end }
function MP_Gate.writeReconnect(port, name, server, menu) MARKER = { port = port, name = name, server = server, menu = menu } end
GameplayStatics = { getIsPaused = function() return false end, setIsPaused = function() end }
clock = 0
SENT = {}
MP_Net = { stats = {}, log = function(fmt, ...) end, now = function() return clock end }
function MP_Net:send(connection, msgType, data) SENT[#SENT + 1] = msgType end
function MP_Net:sendReliable(connection, msgType, data) SENT[#SENT + 1] = msgType end
for _, name in ipairs({ "setHandler", "close", "resetChannel", "setPing", "broadcast" }) do MP_Net[name] = function() end end
function MP_Net:open() return true end

ORDER = {}           -- what happened to the game, in order
local function did(what) ORDER[#ORDER + 1] = what end
MP_World = { reset = function() did("trains go") end, onMessage = function() return false end }

PRESSED = nil
g_inputMapper = { getKeyDown = function(_, name) if PRESSED == name then PRESSED = nil; return true end return false end }
g_GUI = { popups = {} }
function g_GUI:showPopup(class)
  local p = {}
  function p:init(text, buttons, callbacks) self.text, self.buttons, self.callbacks = text, buttons, callbacks end
  function p:click(label)
    for i, b in ipairs(self.buttons) do
      if b == label then g_GUI:closePopup(self); self.callbacks[i](); return end
    end
    error("no button " .. label)
  end
  self.popups[#self.popups + 1] = p
  return p
end
function g_GUI:closePopup(p) for i, q in ipairs(self.popups) do if q == p then table.remove(self.popups, i) end end end
SSB_DialogueBox = {}
QUIT = false
function quit() QUIT = true end

-- a server train, its local trip, and the player's cab
function train(id)
  local t = { mpTrainId = id, activeCab = "front" }
  function t:getActiveCab() return self.activeCab end
  function t:deactivateCab() self.activeCab = nil; did("cab off") end
  t.cab = { currentUser = "player" }
  function t.cab:getVehicle() return { getTrainComposition = function() return t end } end
  function t.cab:setCurrentUser(user) self.currentUser = user; PLAYER_CAB = nil; did("left the cab") end
  return t
end
g_controlCenter = { findTripByComposition = function(cc, c) return c.trip end }

-- the multiplayer scenario with its map loaded
function scenario()
  ORDER, SENT, MARKER, QUIT, PLAYER_CAB, MENU = {}, {}, nil, false, nil, false
  g_GUI.popups = {}
  g_scenario = { isMultiplayer = true, hasGameStarted = true, isLoading = false }
  function g_scenario:getLocalPlayerCab() return PLAYER_CAB end
  function g_scenario:onEndPlay() MENU = true; g_scenario = nil end
  MP_GameMode.quitAt = nil
end

-- as after the join handshake
function connect(fromMenu)
  MP_Session.role, MP_Session.state = "client", "joining"
  MP_Session.server = { connection = 1, nonce = 7, lastRecv = clock, joinStart = clock, rtt = 0 }
  MP_Session.lastUpdateAt, MP_Session.fromMenu = clock, fromMenu == true
  MP_Session:onMessage(1, MP_Msg.JOIN_ACCEPT, { nonce = 7, playerId = 3, serverName = "Rust test", mapName = "Berlin", worldTime = 0 })
  SENT = {}
end

-- the player drives (or the local AI does) and sits in the cab
function drive(mode)
  local t = train(5)
  t.trip = { destroy = function() did("trip destroyed") end }
  local freePlay = {}
  function freePlay:_clearPlayerTasks() did("tasks cleared") end
  function freePlay:_clearService() did("service cleared") end
  MP_Takeover.driving = { trainId = 5, composition = t, freePlay = freePlay, mode = mode }
  PLAYER_CAB = t.cab
  return t
end

function frames(seconds)
  for _ = 1, math.floor(seconds / 0.05 + 0.5) do
    clock = clock + 0.05
    if MP_Session.role == "client" then MP_Session:update(0.05) end
    MP_GameMode:updateNoPause(0.05)
  end
end
function reject(final, reason) MP_Session:onMessage(1, MP_Msg.JOIN_REJECT, { nonce = 7, reason = reason, final = final }) end
function dialog() return g_GUI.popups[#g_GUI.popups] end
function buttons() return dialog() and table.concat(dialog().buttons, " ") end
function order() return table.concat(ORDER, ", ") end
'''

BOTH = "$MP_Pause_LeaveServer $MP_Pause_Reconnect"
ONLY = "$MP_Pause_LeaveServer"

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def main():
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(STUBS)
    for name in ("MP_Config.lua", "MP_Texts.lua", "MP_Protocol.lua", "MP_Session.lua", "MP_GameMode.lua", "MP_Takeover.lua"):
        with open(os.path.join(LUA_DIR, name), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
    ev, ex = L.eval, L.execute
    ex("MP_GameMode.installNoPause = function() end; MP_Session.notify = function() end")

    def lost(how, from_menu=False):
        ex(f"scenario(); connect({'true' if from_menu else 'false'}); frames(0.1)")
        ex(how)
        ex("frames(0.1)")
        check(ev("#g_GUI.popups") == 1 and ev("MP_Session.role") is None, "session over, one dialog")

    print("== timeout")
    ex("scenario(); connect(); frames(MP_Config.TIMEOUT - 1)")
    check(ev("dialog()") is None and ev("MP_Session.state") == "connected", "not before the time is up")
    ex("frames(2)")
    check("The connection to the server timed out." in ev("dialog().text"), "says that the connection timed out")
    check(ev("buttons()") == BOTH, "Reconnect or Leave")
    check("the game closes" in ev("dialog().text"), "started by the launcher: leaving closes the game")
    ex("frames(30)")
    check(ev("#g_GUI.popups") == 1 and ev("MP_Session.role") is None and ev("MARKER") is None,
          "it waits for the player: no reconnect by itself")
    ex('dialog():click("$MP_Pause_Reconnect")')
    check(ev("MARKER.server") == "Rust test" and ev("MARKER.port == MP_Config.PORT") and ev("MENU") is True,
          "Reconnect: the marker with the server's name, the scenario ends")
    ex("frames(1)")
    check(ev("#g_GUI.popups") == 0 and ev("QUIT") is False, "and nothing more")

    print("== server closed")
    lost("MP_Session:onMessage(1, MP_Msg.LEAVE, {})", from_menu=True)
    check("The server was closed." in ev("dialog().text") and ev("buttons()") == BOTH, "says so, Reconnect or Leave")
    check("closes" not in ev("dialog().text"), "from the server list: no word of the game closing")
    ex('dialog():click("$MP_Pause_LeaveServer"); frames(1)')
    check(ev("MENU") is True and ev("QUIT") is False and ev("MARKER") is None, "Leave: back to the main menu")

    print("== kick and away")
    lost('reject(0, "You were removed from this server: blocks the line")')
    check("You were removed from this server: blocks the line." in ev("dialog().text") and ev("buttons()") == BOTH,
          "the server's reason, Reconnect or Leave")
    ex('dialog():click("$MP_Pause_LeaveServer"); frames(1)')
    check(ev("QUIT") is True and ev("MARKER") is None, "Leave: the game closes")

    print("== ban and another map")
    lost('reject(1, "You are banned from this server for another 2 h: spam")')
    check("banned" in ev("dialog().text") and ev("buttons()") == ONLY, "Leave only")

    print("== Escape is Leave")
    lost('reject(0, "bye")')
    ex('PRESSED = "Escape"; frames(1)')
    check(ev("#g_GUI.popups") == 0 and ev("QUIT") is True and ev("MARKER") is None, "dialog closed, left")

    print("== ended while the map loads")
    ex("scenario(); connect(); g_scenario.isLoading, g_scenario.hasGameStarted = true, false; reject(1, 'another map'); frames(5)")
    check(ev("dialog()") is None, "no dialog over the loading screen")
    ex("g_scenario.isLoading, g_scenario.hasGameStarted = false, true; frames(0.1)")
    check(ev("buttons()") == ONLY, "once the map runs")

    print("== ended in the main menu")
    ex("scenario(); connect(); g_scenario = nil; reject(0, 'bye'); frames(1)")
    check(ev("dialog()") is None and ev("MP_Session.lost") is None and ev("MP_Session.lastStopReason") == "bye",
          "left to the main menu's dialog")

    print("== the player's own leave and reconnect")
    for action in ("MP_GameMode.leaveServer()", "MP_GameMode.reconnect()"):
        ex(f"scenario(); connect(); frames(0.1); {action}; g_scenario = g_scenario or {{ isMultiplayer = true, hasGameStarted = true }}; frames(1)")
        check(ev("dialog()") is None, f"no dialog after {action}")
    ex("scenario(); connect(); MP_Session.state = 'joining'; MP_Session:onMessage(1, MP_Msg.LEAVE, {}); frames(1)")
    check(ev("dialog()") is None, "nor when the server closes before the join is through")

    print("== the game lets go of the train before it goes")
    for name, how in (("kick", "reject(0, 'bye')"), ("ban", "reject(1, 'banned')"), ("timeout", "frames(MP_Config.TIMEOUT + 1)"),
                      ("server closed", "MP_Session:onMessage(1, MP_Msg.LEAVE, {})")):
        ex(f"scenario(); connect(); T = drive('player'); {how}")
        check(ev("order()") == "tasks cleared, service cleared, trip destroyed, left the cab, cab off, trains go",
              f"{name}: {ev('order()')}")
        check(ev("MP_Takeover.driving") is None and ev("T.cab.currentUser") is None, "  not driving, not in the cab")
        check(ev("(function() for _, t in ipairs(SENT) do if t == MP_Msg.HANDBACK then return false end end return true end)()"),
              "  no HANDBACK: the server takes the train back by itself")

    ex("scenario(); connect(); drive('ai'); reject(0, 'bye')")
    check(ev("order()") == "trip destroyed, left the cab, cab off, trains go", f"the local AI drives: no tasks to clear ({ev('order()')})")
    ex("scenario(); connect(); PLAYER_CAB = train(9).cab; reject(0, 'bye')")
    check(ev("order()") == "left the cab, cab off, trains go", "in another server train's cab: out of it")
    ex("scenario(); connect(); PLAYER_CAB = train(nil).cab; reject(0, 'bye')")
    check(ev("order()") == "trains go", "in a train of the game's own: stays there")
    ex("scenario(); connect(); MP_Takeover.pending = { since = clock }; reject(0, 'bye')")
    check(ev("MP_Takeover.pending") is None, "a take-over still asked for is forgotten")
    ex("scenario(); connect(); drive('player'); MP_Session:onScenarioDestroyed()")
    check(ev("order()") == "trains go", "the map itself goes: the game is left alone")

    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
