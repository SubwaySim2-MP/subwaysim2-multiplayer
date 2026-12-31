"""Test of Lua/Patches: the workaround for the map mod, and the game code the patches rely on.

After a game update, decompile it anew and run this with MP_GAME_LUA set: it names every
patched function that changed or is gone. Check the patch that uses it, then accept the new
state with `python test_patches.py --update`.
"""
import hashlib
import os
import re
import sys

from lupa import luajit21 as lj

from codec import LUA_DIR, patch_scripts

GAME_LUA = os.environ.get("MP_GAME_LUA")		# <project>/Lua/SubwaySim2/Content/Lua
KNOWN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "patched_game_code.txt")

# patch file -> the game's functions it replaces (the engine's native ones aren't in the Lua)
PATCHED = {
    "MainMenu": "SSB_MainMenu.new",
    "TrackPlan": "SSB_TrackPlanWidget.onPaint",
    "ControlCenter": "ControlCenter._spawnTrainForTimetableAsync ControlCenter.onRouteSectionPendingClearance "
                     "ControlCenter.hasTrainDeparted ControlCenter.getNextDepartures "
                     "ControlCenter.findTrainCompositionByTimetable ControlCenter.getAutomaticCourseNumber "
                     "ControlCenter.fastForwardUntilTime ControlCenter.fastForwardUntilFunc",
    "Signals": "ControlCenter.isPathLocked InterlockingManager._isPartFree InterlockingManager.getAspectForSection "
               "InterlockingManager.onRouteShown MainSignal.getAutoBlockFreeBlocks",
    "FreePlayController": "SSB_FreePlayController.promptAITakeover SSB_FreePlayController.handOverService "
                          "SSB_FreePlayController.continueWithFollowupService SSB_FreePlayController._getFollowupCount "
                          "SSB_FreePlayController._registerCompositionAtCurrentLocation "
                          "SSB_FreePlayController.getMenuActions",
    "Coupling": "RailVehicle.requestUncouple RailVehicle.setElectricalCouplingTarget RailVehicle.onVehicleHit "
                "CouplingComponent.onCouplingClicked CouplingComponent.onConnectorClicked "
                "CouplingComponent.onConnectorOpened AL1_CouplingComponent.onCouplingClicked",
    "PauseMenu": "SSB_PauseMenu_Start.initialize SSB_PauseMenu_Start.onMainMenu SSB_PauseMenu_Start.onRestart",
    "TrainComposition": "TrainComposition.assignTimetable TrainComposition.destroy TrainComposition.isPlayerInside "
                        "TrainComposition.onPassedStopSignal TrainComposition.onIllegalTurnaroundDetected "
                        "TrainComposition.onCollided TrainComposition.onDerailed TrainAIController.update "
                        "TrainAIController.onTimetableCompleted Timetable.shouldRunForCurrentDensity "
                        "TrainComposition.despawnVehicles TrainComposition.spawnVehicles",
    "TaskStack": "SSB_TaskStack.addGenericTasks SSB_TaskStack.generateFromTimetable",
    "RandomDraws": "MultipleUnit.drawRandomNumber MultipleUnit.getFreeNumberCount VehicleNumber.drawRandomNumber "
                   "Utils.drawRandom SSB_KMCounter._drawStartKm Player.getRandomDriverCharacter",
    "Announcements": "PIS.enqueueAnnouncement PIS._playNextAudio PIS.stopAnnouncementAudio AnnouncementData.resolve "
                     "AnnouncementSpeakers.playOnTrain AnnouncementSpeakers._playNext AnnouncementSpeakers._stopChannel",
    "RailVehicle": "AnalogGauge.updateGauge AudioManager.setHornState",
    "Interaction": "InteractableManager.onInteraction",
    "InputHints": "InteractableManager.updateInteractableInfo InteractableManager.onInteraction",
    "PlayerCharacter": "PlayerCharacter.updateInput PlayerCharacter.setCurrentUser PlayerCharacter.teleportTo",
    "BaseCab": "BaseCab.updateCharacterVisibility BaseCab.setCurrentUser",
    "Boards": "Timetable.getTimeUntilDeparture PlatformAnnouncements._evaluate "
              "Berlin_PlatformInfoScreen.buildDepartureEntries Berlin_PlatformInfoScreen.isDelayedDeparture "
              "Berlin_PlatformInfoScreen.renderEntries HHA_PlatformInfoScreen.update "
              "HHA_PlatformInfoScreen.showPassengerService HHA_PlatformInfoScreen.setDisplayData",
}

fails = []


def check(ok, text):
    print(("PASS " if ok else "FAIL ") + text, flush=True)
    if not ok:
        fails.append(text)


# ----------------------------------------------------------------------------
# the workaround for the map mod's H97

MAP_MOD = r"""
logs, listeners = {}, {}
function printf(text, ...) logs[#logs + 1] = string.format(text, ...) end
MP_Gate = { addListener = function(listener) listeners[#listeners + 1] = listener end }
game = {}
setmetatable(_G, { __index = game })
function tick() for _, listener in ipairs(listeners) do listener:updateNoPause(0.02) end end

function loadMapMod(body)
    local mms = { calls = 0 }
    mms.updateAIDisplays = body
    game.UBahnSimBerlin_Gesamt = { MMS = mms }
    return setmetatable({}, { __index = mms }), mms		-- a cab's module, its class
end
"""


def workaround():
    print("== the H97's far destination update")
    with open(os.path.join(LUA_DIR, "Patches", "UBahnSimBerlin_Gesamt.lua"), encoding="utf-8") as f:
        source = f.read()

    def run(body):
        L = lj.LuaRuntime(unpack_returned_tuples=True)
        L.execute(MAP_MOD)
        L.execute(source)
        L.execute("tick()")			# the map mod isn't there yet
        L.execute(f"cab, class = loadMapMod({body}); tick(); tick()")
        return L

    L = run("function(self, dt) class.calls = class.calls + 1; self:_updateZZAInit(dt) end")
    L.execute("for i = 1, 100 do cab:updateAIDisplays(0.02) end")
    check(L.eval("class.calls") == 1 and L.eval("#logs") == 1, "the broken one runs once, says so once and raises nothing")

    L = run("function(self, dt) class.calls = class.calls + 1 end")
    L.execute("for i = 1, 100 do cab:updateAIDisplays(0.02) end")
    check(L.eval("class.calls") == 100 and L.eval("#logs") == 0, "a map mod with a working one stays as it is")

    L = run("function(self, dt) error('something else') end")
    check(L.eval("(pcall(cab.updateAIDisplays, cab, 0.02))") is False, "other errors are still raised")

    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(MAP_MOD)
    L.execute(source)
    L.execute("for i = 1, 3 do tick() end")
    check(L.eval("#logs") == 0, "without the map mod nothing happens")


def faults():
    print("== the H97's random faults")
    with open(os.path.join(LUA_DIR, "Patches", "UBahnSimBerlin_Gesamt.lua"), encoding="utf-8") as f:
        source = f.read()
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(MAP_MOD)
    L.execute(source)
    L.execute("""
        MP_GameMode = { isMultiplayerScenario = function(s) return s ~= nil and s.isMultiplayer end }
        class = { spawned = 0, checked = 0 }
        function class._ensureSpawnFaults(self) class.spawned = class.spawned + 1 end
        function class._checkRuntimeFaults(self, dt) class.checked = class.checked + dt end
        game.UBahnSimBerlin_Gesamt = { HUnterbau = class }
        tick(); tick()
        car = setmetatable({}, { __index = class })
        function drive() car:_ensureSpawnFaults(); car:_checkRuntimeFaults(1) end
        g_scenario = { isMultiplayer = true }; drive()
    """)
    check(L.eval("class.spawned") == 0 and L.eval("class.checked") == 0, "multiplayer draws none")
    L.execute("g_scenario = {}; drive()")
    check(L.eval("class.spawned") == 1 and L.eval("class.checked") == 1, "singleplayer draws them as the map mod does")


# ----------------------------------------------------------------------------
# hints of levers and switches

HINTS = r"""
logs, shown = {}, {}
MP_Net = { log = function(text, ...) logs[#logs + 1] = string.format(text, ...) end }
MP_GameMode = { internal = {}, isMultiplayerScenario = function(s) return s ~= nil and s.isMultiplayer end }
local function thing(name) return { getName = function() return name end } end
lever, other, door = thing("lever"), thing("other"), thing("door")
playerCab = nil
g_scenario = { isMultiplayer = true, getLocalPlayerCab = function() return playerCab end }
g_interactableManager = {
	getInteractable = function(self, mesh) return mesh == 1 and door or nil end,
	onInteraction = function() end,
	updateInteractableInfo = function(self, interactable) shown[#shown + 1] = interactable end,
}
function hint(interactable)
	local before = #shown
	g_interactableManager:updateInteractableInfo(interactable, true, "")
	return #shown > before
end
"""


def hints():
    print("== hints of levers and switches")
    with open(os.path.join(LUA_DIR, "Patches", "InputHints.lua"), encoding="utf-8") as f:
        source = f.read()
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(HINTS)
    L.execute(source)
    L.execute("MP_GameMode.installHintFilter(); MP_GameMode.installHintFilter()")
    check(L.eval("hint(lever)") is False and L.eval("#logs") == 1, "riding: a lever elsewhere shows nothing, and is logged")
    L.execute("hint(lever); hint(other)")
    check(L.eval("#logs") == 2, "each thing is logged once")
    L.execute("g_interactableManager:onInteraction(1, 'b', true, false)")
    check(L.eval("hint(door)") is True, "what the player looks at shows")
    L.execute("g_interactableManager:onInteraction(nil, nil, false, true)")
    check(L.eval("hint(door)") is True, "also between two looks")
    L.execute("g_interactableManager:onInteraction(nil, nil, true, false)")
    check(L.eval("hint(door)") is False, "not after looking away")
    L.execute("playerCab = { interactables = { lever = lever } }")
    check(L.eval("hint(lever)") is True and L.eval("hint(other)") is False, "in a cab: its own things, not others")
    L.execute("g_interactableManager.interactable = other")
    check(L.eval("hint(other)") is True, "what the player holds shows")
    L.execute("g_scenario.isMultiplayer = false; g_interactableManager.interactable = nil")
    check(L.eval("hint(other)") is True, "singleplayer as the game")


# ----------------------------------------------------------------------------
# the game's code behind the patches

def game_code():
    """Class.function -> its source in every game script that defines it."""
    found = {}
    root = os.path.dirname(os.path.dirname(GAME_LUA))		# with the game's plugins
    head = re.compile(r"(?m)^(?:function\s+(\w+)[.:](\w+)\b|(\w+)[.:](\w+)\s*=\s*function\b)")
    for folder, dirs, files in os.walk(root):
        dirs.sort()
        for name in sorted(files):
            if not name.endswith(".lua"):
                continue
            with open(os.path.join(folder, name), encoding="utf-8", errors="replace") as f:
                text = f.read().replace("\r\n", "\n")
            for m in head.finditer(text):
                key = f"{m[1] or m[3]}.{m[2] or m[4]}"
                end = re.compile(r"(?m)^end\b").search(text, m.end())
                found.setdefault(key, []).append(text[m.start():end.end() if end else len(text)])
    return found


def game(update):
    print("== the game's code behind the patches")
    code = game_code()
    now = {name: hashlib.sha256("\n".join(code[name]).encode()).hexdigest()[:16]
           for names in PATCHED.values() for name in names.split() if name in code}
    if update:
        with open(KNOWN, "w", encoding="utf-8", newline="\n") as f:
            f.write("".join(f"{name} {now[name]}\n" for name in sorted(now)))
        print(f"written: {len(now)} functions")
    known = {}
    if os.path.exists(KNOWN):
        with open(KNOWN, encoding="utf-8") as f:
            known = dict(line.split() for line in f if line.strip())
    for patch, names in PATCHED.items():
        gone = [n for n in names.split() if n not in now]
        changed = [n for n in names.split() if n in now and known.get(n) != now[n]]
        check(not gone and not changed, f"Patches/{patch}.lua"
              + (f"; gone: {', '.join(gone)}" if gone else "") + (f"; changed: {', '.join(changed)}" if changed else ""))


# ----------------------------------------------------------------------------
# a cab of a train with stand-ins of a missing DLC

def cab_entry():
    print("== sitting down in a train with stand-ins of a missing DLC")
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(r"""
messages, multiplayer = {}, true
MP_GameMode = { isMultiplayerScenario = function() return multiplayer end }
MP_Takeover = { internal = {} }
g_scenario = { freePlay = { showMessage = function(_, text) messages[#messages + 1] = text end } }
Platform = { isPluginLoaded = function(name) return name ~= "SubwaySim_Berlin_A3E" end }
BaseCab = { setCurrentUser = function(self, user, noEvent) self.currentUser, self.noEvent = user, noEvent end }
function cabOf(dlcName)
    local cars = { { dataTable = {} }, { dataTable = { dlcName = dlcName } } }
    local train = { foreachVehicle = function(_, func) for _, car in ipairs(cars) do func(car) end end }
    return setmetatable({ getVehicle = function() return { getTrainComposition = function() return train end } end }, { __index = BaseCab })
end
""")
    for script in ("MP_Texts.lua", "MP_Dlc.lua", os.path.join("Patches", "BaseCab.lua")):
        with open(os.path.join(LUA_DIR, script), encoding="utf-8") as f:
            L.execute(f.read())
    L.execute("cab = cabOf('SubwaySim_Berlin_A3E'); cab:setCurrentUser('me')")
    check(L.eval("cab.currentUser") is None and L.eval("messages[1]") == 'To drive this train you need the DLC "Berlin A3E".',
          "the player stays outside and is told which DLC it needs")
    L.execute("cab.currentUser = 'me'; cab:setCurrentUser(nil, true)")
    check(L.eval("cab.currentUser") is None and L.eval("cab.noEvent") is True, "getting up always works")
    L.execute("cab = cabOf('SubwaySim_Berlin_G1E'); cab:setCurrentUser('me')")
    check(L.eval("cab.currentUser") == "me" and L.eval("#messages") == 1, "a train of a DLC they have: as always")
    L.execute("multiplayer = false; cab = cabOf('SubwaySim_Berlin_A3E'); cab:setCurrentUser('me')")
    check(L.eval("cab.currentUser") == "me", "in singleplayer the game's own code runs")


def main():
    listed = {name[len("Patches/"):-len(".lua")] for name in patch_scripts()}
    files = {name[:-len(".lua")] for name in os.listdir(os.path.join(LUA_DIR, "Patches"))}
    check(files == listed | {"UBahnSimBerlin_Gesamt"} and listed == set(PATCHED),
          "every patch file is in mod.lua and in this test's list")
    workaround()
    faults()
    hints()
    cab_entry()
    if GAME_LUA:
        game("--update" in sys.argv)
    else:
        print("SKIP the game's code: MP_GAME_LUA is not set")
    print(f"{len(fails)} failed")
    sys.exit(1 if fails else 0)


if __name__ == "__main__":
    main()
