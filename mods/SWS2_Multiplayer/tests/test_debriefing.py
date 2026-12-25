"""Test of the summary at the end of a service (Lua/MP_Debriefing.lua).

test_puppets.py's track, sandbox and take-over, plus a model of the game's screens
(g_GUI, SSB_Debriefing, SSB_Legend). The player finishes a service: the game's summary
shows the drive, "Continue" goes on with the train's next service, "Release Train" gives
the train back, and nobody leaves the server by it.

  pip install lupa
  python tests/test_debriefing.py
"""
import os
import sys

from lupa import luajit21 as lj

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import test_puppets as base  # noqa: E402

GAME = r'''
-- the game's screens
g_GUI = { closed = 0 }
function g_GUI:showScreen(s) self.activeScreen = s; return s end
function g_GUI:closeScreen() self.activeScreen = nil; self.closed = self.closed + 1 end
GUI = { Z_ORDER_SCREEN = 10 }
EActionKey = { Back = "UI_Back", Select = "UI_Select" }
actions = {}
SSB_Legend = {
  updateActionText = function(id, key, text) assert(actions[key], "no such action").text = text end,
}
Widget = { getChild = function(id, name) return name end }
texts = {}
TextBlock = { setText = function(id, text) texts[id] = text end }
leftServer = 0
SSB_Debriefing = {}
SSB_Debriefing.__index = SSB_Debriefing
function SSB_Debriefing:createNew(name, z) return setmetatable({ id = 77 }, SSB_Debriefing) end
function SSB_Debriefing:init(blackbox, hasFailed, onContinue, title)
  if brokenScreen then error("no such widget") end
  actions = {}
  self.blackbox, self.hasFailed, self.onContinueCallback = blackbox, hasFailed, onContinue
  actions.UI_Back = { text = "Back to main menu", run = function() self:onMainMenu() end }
  if onContinue ~= nil then actions.UI_Select = { text = title, run = function() self:onContinue() end } end
end
function SSB_Debriefing:onContinue() g_GUI:closeScreen(); self.onContinueCallback() end
function SSB_Debriefing:onMainMenu() leftServer = leftServer + 1 end
Blackbox = { count = 0 }
function Blackbox:new() Blackbox.count = Blackbox.count + 1; return { number = Blackbox.count, records = {}, events = {} } end
GameplaySettings = { skipDebrief = false }
function Composition:getVehicles() return {} end
function getmode() return MP_Takeover.getMode() end

scenario = freePlay.scenario
scenario.freePlay = freePlay
sandboxCompleted = 0
-- the sandbox's own onLastTaskCompleted
function sandbox()
  sandboxCompleted = sandboxCompleted + 1
  if not MP_Takeover:continueWithPlayer(freePlay) then freePlay:onServiceCompleted() end
end
function freePlay:onServiceCompleted() self:_clearPlayerTasks(); self:_clearService(); self:showMessage("$SSB_FreePlay_ServiceFinished") end
local start = freePlay.startService
function freePlay:startService(composition, timetable, ...)
  self.serviceComposition, self.serviceTimetable = composition, timetable
  scenario.lastPlayerTimetable, scenario.currentTask = timetable, { timetable = timetable, stopIndex = 1 }
  return start(self, composition, timetable, ...)
end
function freePlay:_clearService() self.service, self.serviceComposition, self.serviceTimetable = nil, nil, nil; scenario.lastPlayerTimetable = nil end

function service(id, hidden, minutes)
  local t = setmetatable({ id = id }, TT)
  t.isHidden = function() return hidden == true end
  t.getTravelTime = function() return minutes or 40 end
  return t
end
-- first -> second -> (short run) -> third -> parked
first, second, short, third, depot = service("first"), service("second"), service("short", true, 3), service("third"), service("depot")
depot.parks = true
first.followup, second.followup, short.followup, third.followup = second, short, third, depot

-- the player takes over the train and drives the service `timetable`
function takeOver(timetable)
  serverState(1, 300, 0)
  local t = MP_World.trains[5]
  t.doors, t.driverId = "open", nil
  puppet().timetable = timetable
  puppet().currentSpeed = 0
  cab.currentUser = "player"
  MP_Takeover:prompt(freePlay, cab); freePlay.yes()
  MP_Takeover:onReply({ trainId = 5, ok = 1, reason = "" })
  sent, freePlay.messages = {}, {}
end
-- the last task of the service is done
function complete() if not MP_Debriefing:onTasksCompleted(scenario) then sandbox() end end
function frame()
  clock = clock + 1 / 60
  serverState(1, 300, 0)
  MP_Puppets:updateNoPause(1 / 60); MP_Takeover:updateNoPause(1 / 60); MP_Debriefing:updateNoPause(1 / 60)
end
function handedBack() return #sentOf(MP_Msg.HANDBACK) end
'''

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def main():
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(base.STUBS)
    L.execute("MP_Msg.PLAYER_DOORS, MP_Msg.PLAYER_VEHICLE = 55, 56")
    for script in ("MP_Texts", "MP_Doors", "MP_Identity", "MP_Puppets", "MP_Vehicle", "MP_Takeover", "MP_Debriefing"):
        with open(os.path.join(base.LUA_DIR, script + ".lua"), encoding="utf-8") as f:
            L.execute(f.read())
    L.execute("MP_Texts.install()")
    L.execute(GAME)
    ev, ex = L.eval, L.execute
    ex("for i = 1, 40 do frame() end")
    assert ev("puppet() ~= nil")

    print("== the summary")
    ex("takeOver(first)")
    check(ev("getmode()") == "player", "the player drives")
    ex("record = scenario.blackbox; complete()")
    check(ev("g_GUI.activeScreen ~= nil and g_GUI.activeScreen.blackbox == record and record ~= nil"), "the game's summary shows the record of this drive")
    check(ev("scenario.blackbox ~= record"), "the next drive has its own")
    check(ev("texts.TextBlock_Evaluation") == "Service completed: U2 (first)", "which service it was")
    check(ev("actions.UI_Select.text") == "Continue: U2 (second)" and ev("actions.UI_Back.text") == "Release Train", "the choices")
    check(ev("scenario.currentTask") is None, "no task meanwhile")
    ex("for i = 1, 30 do frame() end")
    check(ev("getmode()") == "player" and ev("handedBack()") == 0, "the train stays the player's while the summary is open")

    print("== continue")
    ex("actions.UI_Select.run()")
    check(ev("scenario.currentTask.timetable == second") and ev("freePlay.serviceTimetable == second"), "the next service's tasks")
    check(ev("scenario.tasks.generated.count") == 0, "a summary after that one too")
    check(ev("g_GUI.activeScreen") is None and ev("lastMessage()") == "Next service: U2 (second)" and ev("sandboxCompleted") == 0, "closed, and told")
    ex("for i = 1, 30 do frame() end")
    check(ev("getmode()") == "player" and ev("g_GUI.activeScreen") is None, "the player drives on, once")
    ex("complete()")
    check(ev("actions.UI_Select.text") == "Continue: U2 (short)", "the next one is a short service run")
    ex("actions.UI_Select.run()")
    check(ev("scenario.tasks.generated.timetable == short") and ev("scenario.tasks.generated.count") == 1,
          "it belongs to the drive after it: no summary in between")

    print("== release")
    ex("complete(); actions.UI_Back.run()")
    check(ev("leftServer") == 0, "the game's way back to the main menu is not taken")
    ex("frame()")
    check(ev("MP_Takeover.driving") is None and ev("handedBack()") == 1 and ev("g_GUI.activeScreen") is None, "the server gets the train back")
    ex("for i = 1, 30 do frame() end")
    check(ev("g_GUI.activeScreen") is None and ev("MP_Debriefing.current") is None, "that was it")

    print("== the last service")
    ex("takeOver(third); complete()")
    check(ev("g_GUI.activeScreen ~= nil") and ev("actions.UI_Select") is None and ev("actions.UI_Back.text") == "Close", "a summary with nothing to choose")
    ex("frame()")
    check(ev("MP_Takeover.driving") is None and ev("handedBack()") == 1, "the server has the train back already")
    check(ev("g_GUI.activeScreen ~= nil"), "the summary stays until it is closed")
    ex("actions.UI_Back.run(); for i = 1, 10 do frame() end")
    check(ev("g_GUI.activeScreen") is None and ev("MP_Debriefing.current") is None and ev("leftServer") == 0 and ev("handedBack()") == 1, "closed")

    print("== nobody decides")
    ex("takeOver(first); complete(); MP_Takeover:onIdle({ trainId = 5, seconds = 60 })")
    check(ev("g_GUI.activeScreen ~= nil"), "a warning first")
    ex("MP_Takeover:onIdle({ trainId = 5, seconds = 0 }); frame()")
    check(ev("getmode()") == "ai" and ev("g_GUI.activeScreen") is None and ev("MP_Debriefing.current") is None, "the AI drives, the summary closes")
    ex("MP_Takeover:handBack('test'); sent = {}")

    print("== another menu is open")
    ex("takeOver(first); pause = {}; g_GUI.activeScreen = pause; complete(); frame()")
    check(ev("g_GUI.activeScreen == pause"), "it is not pushed aside")
    ex("g_GUI.activeScreen = nil; frame()")
    check(ev("g_GUI.activeScreen ~= nil and g_GUI.activeScreen.blackbox ~= nil"), "the summary comes after it")
    ex("g_GUI.activeScreen = pause; frame(); g_GUI.activeScreen = nil; frame()")
    check(ev("g_GUI.activeScreen ~= nil and g_GUI.activeScreen.blackbox ~= nil"), "replaced by another screen: it comes back, the question is still open")
    ex("MP_World.trains[5] = nil; MP_Takeover:updateNoPause(1 / 60); MP_Debriefing:updateNoPause(1 / 60)")
    check(ev("g_GUI.activeScreen") is None and ev("MP_Debriefing.current") is None, "the train is gone: closed")
    ex("for i = 1, 60 do frame() end")

    print("== the game's setting for uninterrupted transitions")
    ex("takeOver(first); GameplaySettings.skipDebrief = true; complete()")
    check(ev("g_GUI.activeScreen") is None and ev("sandboxCompleted") == 1 and ev("freePlay.serviceTimetable == second"), "no summary, on with the next service")
    ex("GameplaySettings.skipDebrief = false")

    print("== the screen does not work")
    ex("brokenScreen = true; complete(); for i = 1, 5 do frame() end")
    check(ev("g_GUI.activeScreen") is None and "Do you want to continue with U2 (short)?" in (ev("freePlay.question") or ""), "at least the question")
    ex("freePlay.yes()")
    check(ev("freePlay.serviceTimetable == short") and ev("getmode()") == "player", "and its answer")

    print("== not our business")
    ex("MP_Takeover:handBack('test')")
    check(ev("MP_Debriefing:onTasksCompleted(scenario)") is False, "tasks without a server train: the sandbox's own way")

    if fails:
        print(f"\nRESULT: {len(fails)} FAILED: " + "; ".join(fails))
        for line in L.eval("logs").values():
            print("LOG", line)
        return 1
    print("\nRESULT: ALL PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
