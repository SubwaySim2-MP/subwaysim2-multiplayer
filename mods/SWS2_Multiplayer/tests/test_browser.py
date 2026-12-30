"""Test of the main menu's multiplayer tile and server list (Lua/Patches/MainMenu.lua,
Lua/MP_ServerBrowser.lua) with the real MP_Session, MP_Gate and MP_MenuDialog, and stand-ins for
the game's menu widgets and network.

  pip install lupa
  python tests/test_browser.py
"""
import os
import sys

from lupa import luajit21 as lj

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_DIR = os.path.join(os.path.dirname(HERE), "Lua")

STUBS = r"""
clock = 100
function getTimeNoPause() return clock end
logs = {}
function printf(fmt, ...) logs[#logs + 1] = string.format(fmt, ...) end
files = {}
File = { loadSettings = function(name) return files[name] end,
         saveSettings = function(name, text) files[name] = loadstring(text)() end }
listeners = {}
EventManager = { addModListener = function(t) for _, l in ipairs(listeners) do assert(l ~= t, "registered twice") end listeners[#listeners + 1] = t end }

-- the game's texts and maps
g_l10n = { texts = { de = {}, en = {} }, language = "de" }
function g_l10n:addText(language, key, text) self.texts[language][key] = text end
function g_l10n:get(text) return text:sub(1, 1) == "$" and (self.texts[self.language][text:sub(2)] or text) or text end
g_contentManager = {}
maps = { Berlin = { title = "$MapBerlin", newTripPreviewFilename = "berlin_trip", mapPreviewFilename = "berlin" } }
function g_contentManager:getDataTable(kind, prefix, name) return maps[name] end
g_l10n:addText("de", "MapBerlin", "Berlin U-Bahn")
g_careerProfile = { getCharacter = function() return {}, "Anna" end }

-- widgets: ids, children by name, what was set
Vector2 = { new = function(_, x, y) return { x = x, y = y } end }
EVerticalAlignment, ETextJustify, EHorizontalAlignment = { Top = 1, Bottom = 2 }, { Left = 1, Center = 2 }, { Center = 1 }
EActionKey, EActionText = { Select = "select", Back = "back" }, { Back = "back" }
GUI = { Z_ORDER_SCREEN = 1 }
nextId, slots = 0, {}
function newId() nextId = nextId + 1; return nextId end
Widget = {
  getChild = function(id, name) return children[id] and children[id][name] or nil end,
  setDesiredSize = function(id, v) slots[id] = slots[id] or {}; slots[id].size = v end,
  setDesiredPosition = function(id, v) slots[id] = slots[id] or {}; slots[id].position = v end,
}
children = {}
TextBlock = { setText = function(id, text) texts[id] = text end }
texts = {}
local function button()
  local b = { id = newId() }
  for _, name in ipairs({ "setSize", "setPadding", "setGradient", "setLockOffset", "registerFlow" }) do b[name] = function(self) return self end end
  function b:setImage(image) self.image = image; return self end
  function b:setText(title, sub) self.title, self.sub = title, sub; self.writes = (self.writes or 0) + 1; return self end
  function b:setLocked(l) self.locked = l; return self end
  function b:setSeparator(text, image) self.separator, self.separatorImage = text, image; return self end
  function b:registerActions(a) self.actions = a; return self end
  function b:setFocusCallback(f) self.focus = f; return self end
  function b:select() self.actions[1].callback(self) end
  return b
end
SSB_ImageButton, SSB_ScrollBox, SSB_DialogueBox = {}, {}, {}
FlowWidget = {
  create = function(class, owner) local b = button(); b.owner = owner; created[#created + 1] = b; return b end,
  getByName = function(class, id, name) return byName[id][name] end,
  toAction = function(key, text, callback) return { key = key, text = text, callback = callback } end,
  toSelectAction = function(callback) return { key = "select", callback = callback } end,
}
created, byName = {}, {}
local function scrollBox()
  local box = { id = newId(), _isFocused = true, populated = 0 }
  function box:populate(callback) created = {}; callback(self.id); self.children = created; self.populated = self.populated + 1; self:_setViewIndex(1); return self end
  function box:registerFlow() return self end
  function box:_setViewIndex(i) self.index = i; if self.children[i] then self.children[i].focus() end end
  return box
end
legend = {}
SSB_Legend = { registerAction = function(id, key, text, callback) legend[id .. key] = callback end }
g_UIFlowManager = { switchContext = function() end }
local function screen(class)
  local s = { id = newId(), class = class }
  function s:showPopup() return g_GUI:showPopup(SSB_DialogueBox) end
  return s
end
SSB_Scenarios = { createNew = function(self)
  local s = screen("Scenarios")
  children[s.id] = { TextBlock = newId() }
  byName[s.id] = { WBP_SSB_ScrollBox = scrollBox(), ImageButton_Scenario = button() }
  return s
end }
SSB_MainMenu = { createNew = function(self) return SSB_MainMenu.new(SSB_MainMenu, newId()) end }
withCanvas = true
function SSB_MainMenu:new(id)
  children[id] = { ImageButton_City = newId(), CanvasPanel_22 = withCanvas and newId() or nil }
  return { id = id, class = "MainMenu" }
end
g_GUI = { popups = {} }
function g_GUI:showScreen(s) self.activeScreen = s; return s end
function g_GUI:anyPopupActive() return #self.popups > 0 end
function g_GUI:getBackgroundInstance() return "background" end
function g_GUI:showPopup()
  local p = { _textBlockId = newId() }
  function p:init(text, buttons, callbacks) texts[self._textBlockId] = text; self.callbacks = callbacks end
  function p:click(i) g_GUI:closePopup(self); if self.callbacks[i] then self.callbacks[i]() end end
  table.insert(self.popups, p)
  return p
end
function g_GUI:closePopup(p) for i, q in ipairs(self.popups) do if q == p then table.remove(self.popups, i) end end end
function popupText() local p = g_GUI.popups[#g_GUI.popups]; return p and texts[p._textBlockId] or "" end

-- the network: what the client sends, and servers that answer
MP_Msg = setmetatable({}, { __index = function(_, k) return k end })
sent, networkWorks, opened = {}, true, {}
MP_Net = { log = function() end, now = function() return clock end, isAvailable = function() return true end, update = function() end,
  setHandler = function(self, h) self.handler = h end, resetChannel = function() end, setPing = function() end }
function MP_Net:open(port) if networkWorks then self.isOpen = true; opened[#opened + 1] = port end; return networkWorks end
function MP_Net:close() self.isOpen = false end
function MP_Net:send(connection, msg, data) sent[#sent + 1] = { connection = connection, msg = msg, data = data } end
servers = {}
function MP_Net:broadcast(msg, data)
  broadcasts = (broadcasts or 0) + 1
  for connection, info in pairs(servers) do
    local answer = { nonce = data.nonce }
    for k, v in pairs(info) do answer[k] = v end
    self.handler:onMessage(connection, "SERVER_INFO", answer)
  end
end
function server(name, map, players, version) return { serverName = name, mapName = map or "Berlin", players = players or 3, maxPlayers = 20, version = version or MP_Config.PROTOCOL_VERSION } end
MP_World = { reset = function() end, onMessage = function() end }
MP_MapCheck = { forJoin = function() return "" end }

function run(seconds)
  for _ = 1, math.floor(seconds * 10 + 0.5) do
    clock = clock + 0.1
    for _, l in ipairs(listeners) do if l.updateNoPause then l:updateNoPause(0.1) end end
  end
end
function openMenu() created = {}; g_GUI:showScreen(SSB_MainMenu:createNew()); tile = created[1]; return tile end
function list() return byName[g_GUI.activeScreen.id].WBP_SSB_ScrollBox end
function names() local n = {}; for _, b in ipairs(list().children) do n[#n + 1] = b.title end; return table.concat(n, ",") end
function panel() return byName[g_GUI.activeScreen.id].ImageButton_Scenario end
function count(msg) local n = 0; for _, s in ipairs(sent) do if s.msg == msg then n = n + 1 end end; return n end
"""

SCRIPTS = ("MP_Config", "MP_Gate", "MP_Texts", "MP_Session", "MP_MenuDialog", "MP_ServerBrowser", "MP_GameMode", "Patches/MainMenu")
fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def load(setup=""):
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(STUBS + setup)
    for name in SCRIPTS:
        with open(os.path.join(LUA_DIR, name + ".lua"), encoding="utf-8") as f:
            L.execute(f.read())
    # the game mode starts the map; not part of this test
    L.execute("MP_GameMode.updateNoPause = nil")
    return L


def main():
    print("== the tile")
    L = load()
    ev, ex = L.eval, L.execute
    ex("openMenu()")
    check(ev("#created") == 1 and ev("g_l10n:get(tile.title)") == "Mehrspieler" and ev("tile.actions[1].key") == "select",
          "one tile more, in the game's language")
    check(ev("slots[tile.id].position.x") == 960 + 80 and ev("slots[tile.id].position.y") == 540 - 230
          and ev("slots[tile.id].size.x") == 310 and ev("slots[tile.id].size.y") == 368, "in the grid above Tutorials")
    check(ev("slots[children[g_GUI.activeScreen.id].ImageButton_City].size.x") == 310, "the city selection makes room")
    check(ev("MP_Gate.active") is False and ev("MP_Net.isOpen") is None and ev("#listeners") == 1, "the mod stays inactive, no network")
    ex("withCanvas = false; openMenu()")
    check(ev("#created") == 0 and ev("#logs") == 1, "another menu layout: no tile, no error")
    ex("withCanvas = true")

    print("== the list")
    ex("openMenu(); tile:select(); run(1)")
    check(ev("g_GUI.activeScreen.class") == "Scenarios" and ev("MP_Net.isOpen") is True and ev("opened[1]") == 47820, "open: searches in the local network")
    check(ev("MP_Gate.active") is False, "the mod is still inactive")
    check(ev("#list().children") == 0 and ev("panel().title") == "$MP_Browser_Searching" and ev("panel().sub") == "$MP_Browser_Hint",
          "no server: says it searches, and where the other servers are")
    check(ev("#g_GUI.popups") == 0, "no connecting dialog")
    ex('servers = { [1] = server("Zoo"), [2] = server("Alex", "Berlin", 20), [3] = server("Mitte", "Mod.Map"), [4] = server("Old", "Berlin", 1, 5) }; run(1.2)')
    check(ev("names()") == "Alex,Mitte,Old,Zoo", "servers by name")
    check(ev("list().children[4].sub") == "Berlin U-Bahn | 3/20" and ev("list().children[4].image") == "berlin_trip", "with map and players")
    check([ev(f"list().children[{i}].locked") for i in (1, 2, 3, 4)] == [True, True, True, False], "full, unknown map, other version: locked")
    check(ev("panel().title") == "Alex" and "voll" in ev("panel().sub"), "the panel says why")
    ex("list():_setViewIndex(4); run(0.1)")
    check(ev("panel().title") == "Zoo" and ev("panel().separator") == "3/20" and ev("panel().image") == "berlin", "the panel follows the selection")
    ex("before = list().populated; writes = list().children[4].writes; run(3)")
    check(ev("list().populated == before") and ev("list().children[4].writes == writes"), "nothing changes: nothing is redrawn")
    ex("servers[1].players = 4; run(1.2)")
    check(ev("list().populated == before") and ev("list().children[4].sub") == "Berlin U-Bahn | 4/20" and ev("panel().separator") == "4/20",
          "players come and go: only the text changes")
    ex("servers[2] = nil; run(3)")
    check(ev("names()") == "Alex,Mitte,Old,Zoo", "one lost answer: still listed")
    ex("run(4)")
    check(ev("names()") == "Mitte,Old,Zoo" and ev("panel().title") == "Zoo" and ev("list().index") == 3, "gone after a while, the selection stays")
    ex("list().children[1]:select()")
    check("Mod.Map" in ev("popupText()") and ev("MP_Session.role") == "browser", "a locked one: says why, doesn't join")
    ex("g_GUI.popups[1]:click(1)")

    print("== the launcher's relay calls")
    ex('sent = {}; MP_Session:onMessage(9, "DISCOVER", {})')
    check(ev("sent[1].connection") == 9 and ev("sent[1].msg") == "DISCOVER", "answered")

    print("== back")
    ex("legend[g_GUI.activeScreen.id .. 'back'](); run(0.1)")
    check(ev("g_GUI.activeScreen.class") == "MainMenu" and ev("MP_Net.isOpen") is False and ev("MP_Session.role") is None
          and ev("MP_Gate.active") is False, "main menu, network closed, mod inactive")
    ex("n = broadcasts; run(5)")
    check(ev("broadcasts == n"), "nothing is sent any more")
    ex("tile:select(); run(1)")
    check(ev("names()") == "Mitte,Old,Zoo", "open again")

    print("== joining")
    ex("sent = {}; list().children[3]:select()")
    check(ev("MP_Gate.active") is True and ev("MP_Session.role") == "client" and ev("MP_Session.state") == "joining", "the mod is active and joins")
    ex("run(0.2)")
    check(ev("sent[1].msg") == "JOIN_REQUEST" and ev("sent[1].connection") == 1 and ev("sent[1].data.playerName") == "Anna",
          "the selected server, with the career profile's name")
    check("Trete 'Zoo' bei" in ev("popupText()"), "the dialog shows it, in German")
    ex("run(11)")
    check("nicht möglich" in ev("popupText()") and "did not answer" in ev("popupText()") and ev("#g_GUI.popups") == 1, "no answer: the dialog says so")
    ex("g_GUI.popups[1]:click(1); run(1.5)")
    check(ev("#g_GUI.popups") == 0 and ev("names()") == "Mitte,Old,Zoo", "OK: the list searches again")
    ex("n = broadcasts; run(5)")
    check(4 <= ev("broadcasts - n") <= 6, "one search only, now that the mod is active")
    ex("list().children[3]:select(); run(0.2); g_GUI.popups[1]:click(1); run(1.5)")
    check(ev("MP_Session.role") == "browser" and ev("#g_GUI.popups") == 0, "Cancel: back to the list, no error")
    ex("""list().children[3]:select(); run(0.2)
      MP_Session:onMessage(1, "JOIN_ACCEPT", { nonce = MP_Session.server.nonce, playerId = 7, serverName = "Zoo", mapName = "Berlin", worldTime = 0 })""")
    check(ev("MP_Session.state") == "connected" and ev("MP_Session.fromMenu") is True, "accepted")

    print("== leaving and reconnecting")
    check(ev("MP_GameMode.leaveQuestion()") == "$MP_Pause_ConfirmLeaveMenu", "the question names the main menu")
    ex("ended = 0; g_scenario = { onEndPlay = function() ended = ended + 1 end }; MP_GameMode.reconnect()")
    check(ev("ended") == 1 and ev("files.MP_State.reconnect.server") == "Zoo" and ev("files.MP_State.reconnect.menu") is True
          and ev("files.MP_State.reconnect.port") == 47820, "Reconnect remembers the server")
    ex("MP_GameMode.leaveServer()")
    check(ev("ended") == 2 and ev("MP_GameMode.quitAt") is None, "Leave server: main menu, the game stays open")

    marker = 'files.MP_State = { launchDone = "", reconnect = { time = os.time(), port = 47820, name = "Anna", server = "%s", menu = true } }'
    two = 'g_GUI.activeScreen = {}; servers = { [1] = server("Zoo"), [2] = server("Alex") }; run(3.5)'
    L = load(marker % "Zoo")
    L.execute(two)
    check(L.eval("MP_Session.server.serverName") == "Zoo" and L.eval("MP_Session.fromMenu") is True, "after that the same of two servers")
    L = load(marker % "Alex")
    L.execute(two)
    check(L.eval("MP_Session.server.serverName") == "Alex", "whichever it was")
    L = load(marker % "Gone")
    L.execute(two)
    check(L.eval("MP_Session.role") is None, "it is gone and there are others: no other one is joined")
    L = load(marker % "Renamed")
    L.execute('g_GUI.activeScreen = {}; servers = { [1] = server("Zoo") }; run(3.5)')
    check(L.eval("MP_Session.server.serverName") == "Zoo", "the only server is taken, also under a new name")

    print("== Play in the launcher while the list is open")
    L = load()
    ev, ex = L.eval, L.execute
    ex('openMenu(); tile:select(); run(1)')
    ex('files.MP_Launch = { mode = "join", id = "x", port = 47830, name = "Launcher", time = os.time() }; servers = { [5] = server("Internet") }; run(2.5)')
    check(ev("MP_Gate.active") is True and ev("MP_Session.role") == "client" and ev("opened[#opened]") == 47830, "searches through the relay")
    ex("run(3)")
    check(ev("MP_Session.server.serverName") == "Internet" and ev("MP_Session.state") == "joining", "and joins the launcher's server")
    check(ev("MP_Session.fromMenu") is False and ev("MP_GameMode.leaveQuestion()") == "$MP_Pause_ConfirmLeave", "Leave server closes the game, as before")

    print("== no network")
    L = load("networkWorks = false")
    ev, ex = L.eval, L.execute
    ex("openMenu(); tile:select(); run(1)")
    check(ev("panel().title") == "$MP_Browser_NoNetwork" and ev("MP_Session.role") is None, "says so")
    ex("networkWorks = true; run(3)")
    check(ev("panel().title") == "$MP_Browser_Searching", "and tries again")

    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
