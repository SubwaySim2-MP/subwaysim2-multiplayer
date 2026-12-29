"""Test of the summary at the end of a service (Lua/MP_Debriefing.lua).

test_puppets.py's track, sandbox and take-over, plus a model of the game's screens
(g_GUI, SSB_Debriefing, SSB_Legend). The player finishes a service: the game's summary
shows the drive, "Continue" goes on with the train's next service, "Release Train" gives
the train back, and nobody leaves the server by it. At a terminus with a siding the summary
comes in the siding, as a step of the task list the service and the service run to the other
platform have in common; with the game's Lua (MP_GAME_LUA) that list comes from the game's own SSB_TaskStack.

  pip install lupa
  python tests/test_debriefing.py
"""
import os
import sys

from lupa import luajit21 as lj

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import test_puppets as base  # noqa: E402
from codec import load_patches

GAME = r'''
Task = {}
Task.__index = Task
function Task:new() return setmetatable({}, Task) end
function Task:setNextTask(t) self.nextTask = t end
function Task:getNextTask() return self.nextTask end
function Task:onTaskStarted() end
function Task:update() end
function Task:cast(class) if self.class == class then return self end end
TaskStopAtPlatform = {}
function Task:isCompleted() return self.waits ~= true end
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

function service(id, hidden)
  local t = setmetatable({ id = id }, TT)
  t.isHidden = function() return hidden == true end
  return t
end
-- first -> second -> third -> parked
first, second, third, depot = service("first"), service("second"), service("third"), service("depot")
depot.parks = true
first.followup, second.followup, third.followup = second, third, depot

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

# the game's classes around SSB_TaskStack; a task is its name
TASK_STACK = r'''
function InitializeClassReference() end
function include() end
function Class(name, current, parent)
  local c = current or {}
  c.__index = c
  c.class = function() return c end
  c.emptyNew = function() return setmetatable({}, c) end
  return setmetatable(c, { __index = parent })
end
TaskStack = {}
function getNoNil(a, b) if a == nil then return b end return a end
function ifelse(c, a, b) if c then return a end return b end
EGenericTaskType = setmetatable({}, { __index = function(_, k) return k end })
'''
PARACELSUS_BAD = r'''
local function kind(class, word)
  _G[class] = { new = function(_, vehicle, tt, i)
    local t = Task:new()
    t.class = _G[class]
    t.timetable = type(tt) == "table" and tt or nil
    if class == "TaskAssignTimetable" then t.firstStopIndex, t.text = i, word .. " " .. tt.id
    elseif type(i) == "number" then t.stopIndex, t.text = i, word .. " " .. tt:getStop(i).platform
    else t.text = word end
    return t
  end }
end
kind("TaskAssignTimetable", "assign"); kind("TaskStopAtPlatform", "stop"); kind("TaskWaitForDeparture", "wait")
kind("TaskTimetableTransition", "transition"); kind("TaskEnterCab", "leave the cab")
local words = { OpenDoors = "open", CloseDoors = "close" }
function SSB_TaskStack:shouldAddTask(t) return t ~= false end
TaskSetManualSwitch = { new = function() return false end }
function SSB_TaskStack:addGenericTasks(what, vehicle, a, i)
  local t = Task:new()
  t.text = (words[what] or what) .. (type(a) == "number" and " " .. a or words[what] and " " .. a:getStop(i).platform or "")
  self:addTask(t)
end
PB = { nameShort = "PB", getPlatform = function(_, n) return { segments = { n }, platformSide = 1, sourceDistance = 0, targetDistance = 1 } end }
local function stops(tt, ...)
  tt.isAssignable = true
  tt.stops = { ... }
  for _, s in ipairs(tt.stops) do s.station = PB; s.openDoors = not tt.isServiceRun end
  function tt:getInitialDirection() end
  function tt:getNumStops() return #self.stops end
  function tt:getStop(i) return self.stops[i] end
  function tt:getLastStop() return self.stops[#self.stops] end
  function tt:dontCloseDoorsAtStop() return false end
  function tt:getPassengerServiceForSetup() if self.isServiceRun then return self.followup end return self end
  function tt:getFinalDepartureFromStop(i) return 0, self, i end
end
stops(arrival, { platform = "0", direction = 1 }, { platform = "2", direction = 1 })
stops(run, { platform = "2", direction = 1 }, { platform = "3", direction = 1, turnAround = true }, { platform = "1", direction = 2 })
stops(leaving, { platform = "1", direction = 2 }, { platform = "0", direction = 2 })
run.sourceTimetable, leaving.sourceTimetable = arrival, run
-- the tasks from the arrival on; direction: which way round the train is
function listAt(direction)
  local composition = {
    getActiveDirection = function() return direction end, isAvailableForPassengers = function() return true end,
    getActiveCab = function() return { getCabOrientation = function() return direction end } end,
    getCabForDirection = function() return { getVehicle = function() return { contentName = "H" } end } end,
    occupiesSection = function() return true, direction end,
  }
  local stack = SSB_TaskStack:new()
  stack:setMainVehicle({ getTrainComposition = function() return composition end }, false)
  if MP_Debriefing.keepLogin then MP_Debriefing.keepLogin(stack); MP_Debriefing.keepLogin(stack) end
  local s = { tasks = stack }
  s.lastPlayerTimetable = stack:generateFromTimetable(arrival, MP_Debriefing.followupCount(arrival), true, 1, true)
  MP_Debriefing.addSummary(s, arrival)
  local out, t = {}, stack.tasks[1]
  while t ~= nil do out[#out + 1] = t.text or "summary"; t = t.nextTask end
  -- the next service from platform 1, as continueWithPlayer does
  stack:clear()
  stack:setMainVehicle({ getTrainComposition = function() return composition end }, false)
  stack:setPreviousTimetable(run)
  stack:generateFromTimetable(leaving, 0, true, 1, false)
  nextService, t = {}, stack.tasks[1]
  while t ~= nil do nextService[#nextService + 1] = t.text; t = t.nextTask end
  nextService = table.concat(nextService, ", ")
  return table.concat(out, ", ")
end
'''

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


# the game's stop task, its HUD and the timetable of a player who runs to platform 1 of HP
PLATFORM_CHANGE = r'''
SavegameUtil = { initializePersistentClass = function() end }
local parent = { load = function() end, cast = function(self, class) if getmetatable(self).__index == class then return self end end }
TaskStopAtPlatform = nil
function Class(name, current, _)
  local c = current or {}
  c.__index = c
  c.class = function() return c end
  c.emptyNew = function() return setmetatable({}, c) end
  return setmetatable(c, { __index = parent })
end
g_l10n = { format = function(_, key, a, b) return tostring(a) .. " Gleis " .. tostring(b) end }
function SSB_Task_EnsureSavegameCompatibility() end
function ifelse(c, a, b) if c then return a end return b end
Utils = Utils or {}; Utils.getRailwayTimeString = function() return "" end
EDifficulty = EDifficulty or { Medium = 2 }
CCUtils = CCUtils or {}; CCUtils.getPlatformAimSegment = function(stop) return 50 + tonumber(stop.platform), 10 end
'''
PLAYER_STOP = r'''
hud = { initializeTask = function(self, text) self.headline = text end, updateHeadline = function(self, text) self.headline = text end,
  addObjective = function() return {} end, setDeparture = function() end }
marker = nil
local scenarioHUD = { getInstructionHUD = function() return { setTargetSegment = function(_, seg) marker = seg end } end,
  getSignalInfoHUD = function() return { updateStation = function() end } end }
scene = g_scenario
g_scenario = setmetatable({ getHUD = function() return scenarioHUD end, getLocalPlayerCab = function() return {} end }, { __index = scene })
RailwaySystem.getDistanceBetweenSegments = function() return true, 500 end
RailwaySystem.getLocation = RailwaySystem.getLocation or function() return {}, {} end
HP = { nameShort = "HP", getNameLocalized = function() return "Hermannplatz" end, detectorStation = { isAtPlatform = function() end, isTouchingPlatform = function() end } }
ride = service("ride")
ride.stops = { { station = HP, platform = "0", direction = 1 }, { station = HP, platform = "1", direction = 1, stopAtStation = true } }
function ride:getStop(i) return self.stops[i] end
function ride:getNumStops() return 2 end
function ride:getArrivalTime() return 0 end
function ride:getDeparture() return 0 end
function ride:getFinalDepartureFromStop(i) return 0, self, i end
-- as Timetable.modifyPlatform: in place, or in a list of its own when shared
function ride:modifyPlatform(i, platform)
  if shared then local s = {}; for k, v in pairs(self.stops[i]) do s[k] = v end; self.stops[i] = s end
  self.stops[i].platform = platform
end
local composition = { isAvailableForPassengers = function() return true end, getLength = function() return 100 end, getTrainFront = function() return 1, 0 end,
  getFrontToFirstBogie = function() return 0 end, getCurrentSpeed = function() return 5 end }
function drive()
  ride.stops[2].platform = "1"
  local task = TaskStopAtPlatform:new({ getTrainComposition = function() return composition end }, ride, 2, false)
  scenario.tasks.tasks, scenario.currentTask = { task }, task
  task:onTaskStarted(hud); task:update(0.02)
end
function change(platform)
  ride:modifyPlatform(2, platform); MP_Takeover:onPlatformChanged(5, ride, 2)
  scenario.currentTask:update(0.02)
end
'''


def platform_change(L):
    print("== the server sends the player to another platform")
    core = os.path.join(os.environ.get("MP_GAME_LUA", ""), "..", "..", "Plugins", "SubwaySim_Content", "SubwaySim2_Core", "Content", "Lua", "Scenarios")
    task = os.path.join(core, "Tasks", "TaskStopAtPlatform.lua")
    if not os.path.isfile(task):
        print("SKIP: no game Lua (MP_GAME_LUA)")
        return
    ev, ex = L.eval, L.execute
    ex("takeOver(first)")
    ex(PLATFORM_CHANGE)
    with open(task, encoding="utf-8") as f:
        ex(f.read())
    with open(os.path.join(core, "FreePlay", "SSB_FreePlayController.lua"), encoding="utf-8") as f:
        text = f.read()
    start = text.index("SSB_FreePlayController.onPlayerTimetablePlatformModified = ")
    ex("SSB_FreePlayController = SSB_FreePlayController or {}\n" + text[start:text.index("\nend\n", start) + 5])
    ex("freePlay.onPlayerTimetablePlatformModified = SSB_FreePlayController.onPlayerTimetablePlatformModified")
    ex(PLAYER_STOP)
    for shared in ("false", "true"):
        ex(f"shared = {shared}; drive()")
        check(ev("hud.headline") == "Hermannplatz Gleis 1" and ev("marker") == 51, "first the timetable's platform")
        ex("change('2')")
        check(ev("hud.headline") == "Hermannplatz Gleis 2" and ev("marker") == 52 and ev("scenario.currentTask.timetableStop == ride.stops[2]"),
              "the task and the marker lead to the other one")
        ex("change('1')")
        check(ev("hud.headline") == "Hermannplatz Gleis 1" and ev("marker") == 51, "and back")
    ex("drive(); ride:modifyPlatform(2, '2'); MP_Takeover:onPlatformChanged(6, ride, 2)")
    check(ev("hud.headline") == "Hermannplatz Gleis 1", "another train's platform is not the player's business")


def main():
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(base.STUBS)
    L.execute("MP_Msg.PLAYER_DOORS, MP_Msg.PLAYER_VEHICLE = 55, 56")
    for script in ("MP_Texts", "MP_Dlc", "MP_Doors", "MP_Identity", "MP_Puppets", "MP_Vehicle", "MP_Takeover", "MP_Debriefing"):
        with open(os.path.join(base.LUA_DIR, script + ".lua"), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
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
    check(ev("actions.UI_Select.text") == "Continue: U2 (third)", "and the one after it")

    print("== a service run to the other platform")
    ex("actions.UI_Back.run(); for i = 1, 5 do frame() end")
    ex("""function service_(id, run) local t = service(id, run); t.isServiceRun = run; return t end
      arrival, run, leaving = service_("arrival", false), service_("run", true), service_("leaving", false)
      siding = { turnAround = true }
      function run:getStop(i) return i == 2 and siding or {} end
      arrival.followup, run.followup, leaving.followup = run, leaving, depot
      -- the list as the game builds it: the service, then the run's timetable and its stops
      generate = scenario.tasks.generateFromTimetable
      function scenario.tasks:generateFromTimetable(tt, count, ...)
        local last = generate(self, tt, count, ...)
        self.tasks = {}
        local function add(name, tt, i, assign) local t = Task:new(); t.name, t.timetable, t.waits = name, tt, true
          if assign then t.firstStopIndex = 1 else t.stopIndex, t.class = i, TaskStopAtPlatform end
          if #self.tasks > 0 then self.tasks[#self.tasks]:setNextTask(t) end; table.insert(self.tasks, t) end
        for _, x in ipairs(last ~= tt and { tt, last } or { tt }) do add("assign " .. x.id, x, 1, true); add("stop " .. x.id, x, 2); if x == run then if turnTask then add("turn"); end; add("back " .. x.id, x, 3) end end
        return last
      end
      function names() local n = {}; for _, t in ipairs(scenario.tasks.tasks) do n[#n + 1] = t.name or "summary" end; return table.concat(n, ", ") end
      -- the current task is done: BaseScenario.updateTasks
      function nextTask() local t = scenario.currentTask.nextTask; scenario.currentTask = t; if t ~= nil then t:onTaskStarted(); t:update(0.001) end end""")
    check([ev(f"MP_Debriefing.followupCount({t})") for t in ("arrival", "run", "leaving", "first")] == [1, 1, 0, 0], "service and run are one list")
    ex("takeOver(arrival); scenario.lastPlayerTimetable = scenario.tasks:generateFromTimetable(arrival, 1, true, 1, true)")
    check(ev("MP_Debriefing.addSummary(scenario, arrival)") and ev("names()") == "assign arrival, stop arrival, assign run, stop run, summary, back run",
          "the summary comes after the stop in the siding")
    ex("record = scenario.blackbox; scenario.currentTask = scenario.tasks.tasks[4]; puppet().currentSpeed = 3; nextTask()")
    check(ev("g_GUI.activeScreen") is None and not ev("scenario.currentTask:isCompleted()"), "not while the train moves (it drove past the stop)")
    ex("puppet().currentSpeed = 0; scenario.currentTask:update(0.02); opened = MP_Debriefing.current; scenario.currentTask:update(0.02)")
    check(ev("opened ~= nil and MP_Debriefing.current == opened"), "opened once")
    check(ev("g_GUI.activeScreen.blackbox == record") and ev("texts.TextBlock_Evaluation") == "Service completed: U2 (arrival)"
          and ev("actions.UI_Select.text") == "Continue: U2 (run)" and not ev("scenario.currentTask:isCompleted()"), "shown in the siding, the tasks wait")
    ex("generated = scenario.tasks.generated; frame(); actions.UI_Select.run()")
    check(ev("scenario.currentTask:isCompleted()") and ev("scenario.tasks.generated == generated") and ev("lastMessage()") == "Next service: U2 (run)",
          "continue: the same tasks go on, none are made anew")
    ex("scene = g_scenario; g_scenario = scenario; nextTask(); MP_Takeover:updatePlayerStop(); g_scenario = scene; for i = 1, 10 do frame() end")
    check(ev("scenario.currentTask.name") == "back run" and ev("freePlay.serviceTimetable == run") and ev("getmode()") == "player", "on to the other platform")
    ex("n = sandboxCompleted; complete(); for i = 1, 5 do frame() end")
    check(ev("g_GUI.activeScreen") is None and ev("sandboxCompleted") == ev("n") + 1 and ev("freePlay.serviceTimetable == leaving") and ev("names()") == "assign leaving, stop leaving",
          "no summary after the run: on with the next service")
    ex("scenario.lastPlayerTimetable = scenario.tasks:generateFromTimetable(arrival, 1, true, 1, true); MP_Debriefing.addSummary(scenario, arrival); sent = {}")
    ex("scenario.currentTask = scenario.tasks.tasks[4]; nextTask(); actions.UI_Back.run(); for i = 1, 3 do frame() end")
    check(ev("handedBack()") == 1 and ev("g_GUI.activeScreen") is None, "or released in the siding")
    ex("""siding.platform = "3"; siding.station = { nameShort = "PB", detectorStation = {
        isAtPlatform = function(_, c, platform, share) return there and platform == "3" and share == 1 end } }
      takeOver(arrival)""")
    ex("turnTask = true; scenario.lastPlayerTimetable = scenario.tasks:generateFromTimetable(arrival, 1, true, 1, true); MP_Debriefing.addSummary(scenario, arrival)")
    ex("there = true; scenario.currentTask = scenario.tasks.tasks[4]; nextTask()")
    ex("actions.UI_Select.run(); nextTask()")
    check(ev("scenario.currentTask.name") == "turn", "in the siding: the change of ends next")
    ex("""CCUtils = { getPlatformAimSegment = function() return 53, 10 end }
      search = RailwaySystem.getDistanceBetweenSegments      -- 1 m past the stop point, on a ring line of 17 km
      RailwaySystem.getDistanceBetweenSegments = function(from) return true, from == 1 and 16999 or 1 end
      scenario.lastPlayerTimetable = scenario.tasks:generateFromTimetable(arrival, 1, true, 1, true); MP_Debriefing.addSummary(scenario, arrival)
      there = false; scenario.currentTask = scenario.tasks.tasks[4]; nextTask(); actions.UI_Select.run(); nextTask()
      RailwaySystem.getDistanceBetweenSegments, CCUtils = search, nil""")
    check(ev("scenario.currentTask.name") == "turn", "1 m past the stop point on a ring line: still in the siding")
    ex("""scenario.lastPlayerTimetable = scenario.tasks:generateFromTimetable(arrival, 1, true, 1, true); MP_Debriefing.addSummary(scenario, arrival)
      there = false; scenario.currentTask = scenario.tasks.tasks[4]; nextTask(); actions.UI_Select.run(); nextTask()""")
    check(ev("scenario.currentTask.name") == "back run", "shown only at the next platform: no change of ends any more")
    ex("actions.UI_Select = { run = function() end }; MP_Debriefing.current = nil; g_GUI.activeScreen = nil")
    ex("MP_Debriefing:open(scenario, arrival, Task:new()); actions.UI_Back.run(); for i = 1, 5 do frame() end; there = false")
    ex("turnTask = nil; siding.turnAround = false; takeOver(arrival); scenario.lastPlayerTimetable = scenario.tasks:generateFromTimetable(arrival, 1, true, 1, true); MP_Debriefing.addSummary(scenario, arrival)")
    check(ev("names()") == "assign arrival, stop arrival, summary, assign run, stop run, back run", "a run without a change of ends: at the terminus")
    ex("siding.turnAround = true; MP_Takeover:handBack('test'); for i = 1, 5 do frame() end")
    ex("takeOver(arrival); GameplaySettings.skipDebrief = true")
    check(ev("MP_Debriefing.followupCount(first)") == 1, "without summaries the sandbox's own number")
    ex("scenario.lastPlayerTimetable = scenario.tasks:generateFromTimetable(arrival, 1, true, 1, true); MP_Debriefing.addSummary(scenario, arrival)")
    ex("scenario.currentTask = scenario.tasks.tasks[4]; nextTask()")
    check(ev("scenario.currentTask:isCompleted()") and ev("g_GUI.activeScreen") is None, "and the step is skipped")
    ex("GameplaySettings.skipDebrief = false; scenario.tasks.generateFromTimetable = generate; MP_Takeover:handBack('test'); for i = 1, 5 do frame() end")

    print("== the ControlCenter")
    ex("""orders = {}
      function Composition:assignTimetable(tt, isClone, first, dontInform) orders[#orders + 1] = tostring(dontInform); self.timetable = tt end
      takeOver(first); puppet():assignTimetable(second, true, 1); assigned = puppet().timetable == second; MP_Takeover:handBack('test')""")
    check(ev("assigned") and ev("orders[1]") == "true" and ev("rawget(puppet(), 'assignTimetable')") is None,
          "gets no orders for the train the player drives, as long as they do")
    ex("Composition.assignTimetable = nil; for i = 1, 5 do frame() end")

    print("== the game's task list at a terminus with a siding")
    game = os.path.join(os.environ.get("MP_GAME_LUA", ""), "..", "..", "Plugins", "SubwaySim_Content", "SubwaySim2_Core", "Content", "Lua", "Scenarios", "SSB_TaskStack.lua")
    if not os.path.isfile(game):
        print("SKIP: no game Lua (MP_GAME_LUA)")
    else:
        ex(TASK_STACK)
        with open(game, encoding="utf-8") as f:
            ex(f.read())
        ex(PARACELSUS_BAD)
        expected = {1: "stop 2, open 2, wait 2, close 2, assign run, transition, stop 2, wait 2, stop 3, summary, Logout, DeactivateCab, ActivateCab -1, Login, wait 3, stop 1, wait 1"}
        expected[-1] = expected[1].replace("ActivateCab -1", "ActivateCab 1")
        for direction, text in expected.items():
            got = ev(f"listAt({direction})")
            check(text in got, f"train the {'other' if direction < 0 else 'one'} way round: the summary in the siding, then the cab change there")
            check(got.endswith("stop 1, wait 1"), "back at the platform: still logged in for the next service, no logout")
            check("Login" not in ev("nextService") and ev("nextService").endswith("Logout"), "which needs no login, and logs out at its own end")
            if text not in got or not got.endswith("wait 1"):
                print("     ", got)

    print("== release")
    ex("takeOver(second); complete(); actions.UI_Back.run()")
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
    check(ev("MP_Takeover.driving") is None and ev("handedBack()") == 1 and ev("g_GUI.activeScreen") is None and ev("MP_Debriefing.current") is None,
          "the server gets the train back, the summary closes")
    ex("for i = 1, 5 do frame() end; takeOver(first); complete(); actions.UI_Select.run(); MP_Takeover:onIdle({ trainId = 5, seconds = 0 })")
    check(ev("getmode()") == "ai" and ev("handedBack()") == 0, "went on with the next service and then left: the AI drives that one")
    ex("MP_Takeover:handBack('test'); for i = 1, 5 do frame() end; sent = {}")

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
    ex("sandboxCompleted = 0; takeOver(first); GameplaySettings.skipDebrief = true; complete()")
    check(ev("g_GUI.activeScreen") is None and ev("sandboxCompleted") == 1 and ev("freePlay.serviceTimetable == second"), "no summary, on with the next service")
    ex("GameplaySettings.skipDebrief = false; MP_Takeover:handBack('test'); for i = 1, 5 do frame() end")

    print("== the screen does not work")
    ex("takeOver(second); brokenScreen = true; complete(); for i = 1, 5 do frame() end")
    check(ev("g_GUI.activeScreen") is None and "Do you want to continue with U2 (third)?" in (ev("freePlay.question") or ""), "at least the question")
    ex("freePlay.yes()")
    check(ev("freePlay.serviceTimetable == third") and ev("getmode()") == "player", "and its answer")

    print("== not our business")
    ex("MP_Takeover:handBack('test')")
    check(ev("MP_Debriefing:onTasksCompleted(scenario)") is False, "tasks without a server train: the sandbox's own way")

    platform_change(L)      # last: it brings the game's own classes

    if fails:
        print(f"\nRESULT: {len(fails)} FAILED: " + "; ".join(fails))
        for line in L.eval("logs").values():
            print("LOG", line)
        return 1
    print("\nRESULT: ALL PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
