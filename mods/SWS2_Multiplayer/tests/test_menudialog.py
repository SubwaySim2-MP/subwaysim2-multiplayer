"""Test of Lua/MP_MenuDialog.lua with stand-ins for the game's GUI, SSB_DialogueBox and TextBlock.

  pip install lupa
  python tests/test_menudialog.py
"""
import os
import sys

from lupa import luajit21 as lj

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_DIR = os.path.join(os.path.dirname(HERE), "Lua")

STUBS = r'''
EventManager = { addModListener = function(t) end }
MP_Gate = { addListener = function() end }
MP_Net = { log = function(fmt, ...) end }
TextBlock = { setText = function(id, text) id.value = text; TEXT_SETS = TEXT_SETS + 1 end }
TEXT_SETS = 0
Popup = { legacy = true }
-- as SSB_DialogueBox: adds a background if none, two button slots filled from the end,
-- closing (button or closePopup) runs the close callback
SSB_DialogueBox = {}
BACKGROUND = nil
g_GUI = { activeScreen = nil, popups = {} }
function g_GUI:getBackgroundInstance() return BACKGROUND end
function g_GUI:setBackgroundClass(c) BACKGROUND = c and { class = c } or nil end
function g_GUI:showPopup(class)
  SHOWN_CLASS = class
  if BACKGROUND == nil then BACKGROUND = { class = "SSB_PauseMenuBackground" } end
  local p = { _textBlockId = { value = nil } }
  function p:setCloseCallback(cb) self._closeCallback = cb; return self end
  function p:init(text, buttons, callbacks)
    self._textBlockId.value = text; self.callbacks = callbacks
    local offset = #buttons - 2
    self.slots = { buttons[1 + offset], buttons[2 + offset] }
    self.buttons = buttons
  end
  function p:click(i) g_GUI:closePopup(self); if self.callbacks[i] then self.callbacks[i]() end end
  table.insert(self.popups, p)
  return p
end
function g_GUI:closePopup(p)
  for i, q in ipairs(self.popups) do if q == p then table.remove(self.popups, i) end end
  local cb = p._closeCallback; p._closeCallback = nil
  if cb then cb() end
end
g_contentManager = { getDataTable = function(self, kind, prefix, name)
  if name == "Berlin" then return { title = "Berlin U-Bahn" } end end }
MP_Session = { role = nil, state = nil, server = nil }
function MP_Session:stop(reason) self.role, self.state, self.server, self.lastStopReason = nil, nil, nil, reason end
function top() return g_GUI.popups[#g_GUI.popups] end
function text() return top() and top()._textBlockId.value or nil end
'''

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def main():
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(STUBS)
    for name in ("MP_Texts.lua", "MP_MenuDialog.lua"):
        with open(os.path.join(LUA_DIR, name), encoding="utf-8") as f:
            L.execute(f.read())
    ev, ex = L.eval, L.execute

    def tick(n=1, dt=0.1):
        for _ in range(n):
            ex(f"MP_MenuDialog:updateNoPause({dt})")

    print("== not over the intro")
    ex('MP_Session.role, MP_Session.state = "client", "scanning"')
    tick()
    check(ev("#g_GUI.popups") == 0, "no menu screen yet: no dialog")

    print("== connecting from the main menu")
    ex("g_GUI.activeScreen = {}")
    tick()
    check(ev("#g_GUI.popups") == 1 and "Connecting to the server" in ev("text()"), "dialog: connecting")
    check(ev("SHOWN_CLASS == SSB_DialogueBox"), "the SubwaySim 2 dialog, not the legacy Popup")
    check(ev("top().buttons[1]") == "$ui_Generic_Cancel" and ev("top().slots[2]") == "$ui_Generic_Cancel",
          "with Cancel")
    check(ev("BACKGROUND ~= nil"), "dialog background shown")
    ex("FIRST = top()")
    ex('MP_Session.state = "joining"; MP_Session.server = { serverName = "Rust test", mapName = "Berlin" }')
    tick()
    check(ev("#g_GUI.popups") == 1 and ev("top() == FIRST") and "Joining 'Rust test'" in ev("text()"),
          "same dialog, text: joining")
    ex('MP_Session.state = "connected"')
    tick()
    check("Starting Berlin U-Bahn" in ev("text()"), "text: starting the map (its title)")
    tick(10)
    check(ev("#g_GUI.popups") == 1, "no new dialogs while it stays open")
    ex("MP_MenuDialog:onSessionStarting(); g_scenario = {}")
    tick()
    check(ev("#g_GUI.popups") == 0, "closed when the map starts loading")
    check(ev("BACKGROUND == nil"), "its background removed again")

    print("== failure")
    ex('g_scenario = nil; MP_Session.role, MP_Session.state = "client", "scanning"')
    tick()
    ex('MP_Session:stop("no server found (is the server or the MP launcher running?)")')
    tick()
    check(ev("#g_GUI.popups") == 1 and "Could not join the server" in ev("text()")
          and "no server found" in ev("text()") and ev("top().buttons[1]") == "$ui_Generic_OK",
          "failure: the reason, with OK")
    ex("top():click(1)")
    tick(3)
    check(ev("#g_GUI.popups") == 0 and ev("BACKGROUND == nil"), "OK closes it, nothing comes back")

    print("== a background that was there before stays")
    ex('MENU_BG = { class = "menu" }; BACKGROUND = MENU_BG')
    ex('MP_Session.role, MP_Session.state = "client", "scanning"')
    tick()
    ex('MP_MenuDialog:onSessionStarting()')
    check(ev("#g_GUI.popups") == 0 and ev("BACKGROUND == MENU_BG"), "menu background kept")
    ex('BACKGROUND = nil; MP_Session.role, MP_Session.state = nil, nil')

    print("== cancel")
    ex('MP_Session.role, MP_Session.state = "client", "joining"')
    tick()
    ex("top():click(1)")
    check(ev("MP_Session.role") is None and ev("MP_Session.lastStopReason") == "cancelled", "Cancel stops the session")
    tick(3)
    check(ev("#g_GUI.popups") == 0, "no error dialog after Cancel")

    print("== session ended in another way while not watching")
    ex('MP_Session.role, MP_Session.state = "client", "joining"')
    tick()
    ex("g_scenario = {}")       # e.g. joined inside a running scenario: no menu dialog there
    tick()
    check(ev("#g_GUI.popups") == 0, "no dialog in a scenario")

    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
