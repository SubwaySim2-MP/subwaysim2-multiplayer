"""Test of Lua/Patches: the game code the patches rely on.

After a game update, decompile it anew and run this with MP_GAME_LUA set: it names every
patched function that changed or is gone. Check the patch that uses it, then accept the new
state with `python test_patches.py --update`.
"""
import hashlib
import os
import re
import sys

from codec import LUA_DIR, patch_scripts

GAME_LUA = os.environ.get("MP_GAME_LUA")		# <project>/Lua/SubwaySim2/Content/Lua
KNOWN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "patched_game_code.txt")

# patch file -> the game's functions it replaces (the engine's native ones aren't in the Lua)
PATCHED = {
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
                        "TrainAIController.onTimetableCompleted Timetable.shouldRunForCurrentDensity",
    "TaskStack": "SSB_TaskStack.addGenericTasks SSB_TaskStack.generateFromTimetable",
    "RandomDraws": "MultipleUnit.drawRandomNumber MultipleUnit.getFreeNumberCount VehicleNumber.drawRandomNumber "
                   "Utils.drawRandom SSB_KMCounter._drawStartKm Player.getRandomDriverCharacter",
    "Announcements": "PIS.enqueueAnnouncement PIS._playNextAudio PIS.stopAnnouncementAudio AnnouncementData.resolve "
                     "AnnouncementSpeakers.playOnTrain AnnouncementSpeakers._playNext AnnouncementSpeakers._stopChannel",
    "RailVehicle": "AnalogGauge.updateGauge AudioManager.setHornState",
    "Interaction": "InteractableManager.onInteraction",
    "PlayerCharacter": "PlayerCharacter.updateInput PlayerCharacter.setCurrentUser PlayerCharacter.teleportTo",
    "BaseCab": "BaseCab.updateCharacterVisibility",
}

fails = []


def check(ok, text):
    print(("PASS " if ok else "FAIL ") + text, flush=True)
    if not ok:
        fails.append(text)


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


def main():
    listed = {name[len("Patches/"):-len(".lua")] for name in patch_scripts()}
    files = {name[:-len(".lua")] for name in os.listdir(os.path.join(LUA_DIR, "Patches"))}
    check(files == listed and listed == set(PATCHED),
          "every patch file is in mod.lua and in this test's list")
    if GAME_LUA:
        game("--update" in sys.argv)
    else:
        print("SKIP the game's code: MP_GAME_LUA is not set")
    print(f"{len(fails)} failed")
    sys.exit(1 if fails else 0)


if __name__ == "__main__":
    main()
