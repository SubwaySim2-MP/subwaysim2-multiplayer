"""Test of the doors of a player's train while its driver is far away.

Beyond GameplaySettings.trainDespawnDistance the game takes a train's bodies, and the doors
with them (TrainComposition.despawnVehicles); coming back it builds the cars anew, at once or
one per frame (spread spawning, a train the local AI drives), with closed doors. Everybody
else must go on seeing the doors as the driver left them, and the driver must find them so.

test_puppets.py's track and take-over, test_debriefing.py's sandbox, and the game's own
DoorManager, VehicleDoor and TrainComposition (despawn, spawn, spread spawn, allDoorsClosed)
over stand-ins for the engine; so it needs the game's Lua:

  pip install lupa
  MP_GAME_LUA=<project>/Lua/SubwaySim2/Content/Lua python tests/test_faraway.py
"""
import os
import sys

from lupa import luajit21 as lj

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import test_debriefing as sandbox  # noqa: E402
import test_puppets as base  # noqa: E402
from codec import load_patches

GAME_LUA = os.environ.get("MP_GAME_LUA")

# the engine under the game's door and composition code
ENGINE = r'''
function Class(name, current, parent)
  local c = current or {}
  c.__index = c
  c.emptyNew = function() return setmetatable({}, c) end
  return c
end
function include() end
SavegameUtil = setmetatable({}, { __index = function() return function() end end })
function getNoNil(a, b) if a == nil then return b end return a end
function ifelse(c, a, b) if c then return a end return b end
function clamp(v, a, b) return math.max(a, math.min(b, v)) end
function clamp01(v) return clamp(v, 0, 1) end
function getTime() return clock end

local function nop() end
sounds = {}
Actor = { getSceneComponent = function() return 1 end, setHiddenInGame = nop, setActorTicksEnabled = nop }
SkeletalMeshComponent = { getAnimInstance = function() return 1 end }
AnimInstance = { setAnimationSequence = nop, setAnimationTime = nop, setBoneScale = nop }
AudioComponent = { setTriggerParameter = function(_, name) table.insert(sounds, name) end, setObjectParameter = nop,
  setFloatParameter = nop, setAttenuationSettings = nop, setSphereInnerRadius = nop, setSphereFalloffDistance = nop }
SceneComponent = { setActive = nop, setVisibility = nop }
Utils.setMaterialParameterBool = nop
Utils.sign = function(v) if v > 0 then return 1 elseif v < 0 then return -1 end return 0 end
Vector3 = Vector3 or {}
Vector3.zero = Vector3.zero or {}
g_controlCenter.getTime = function() return clock end
delayed = {}
EventManager.addDelayedCall = function(_, _, fn) table.insert(delayed, fn) end
MP_Msg.PLAYER_DOORS, MP_Msg.PLAYER_VEHICLE = 55, 56
'''

# the game's files are loaded here; then the train the player drives gets cars with real doors
TRAIN = r'''
VehicleDoor._updateMoveSoundRestart = function() end
VehicleDoor._onMoveSoundStarted = function() end
for _, name in ipairs({ "despawnVehicles", "spawnVehicles", "_revealSpreadSpawnedVehicles", "_requestSpreadSpawn",
    "_spawnNextVehicleSpread", "allDoorsClosed" }) do
  Composition[name] = TrainComposition[name]
end
function Composition:getVehicles() return self.vehicles end
function Composition:onCompositionChanged() end
function Composition:allowUserInteractions() return false end

local DOOR = { doorMeshes = { { skeletalMesh = "m" } }, animNameABP = "a", animationPath = "p", animationLength = 1,
  durationOpen = 2, durationClose = 2, autoCloseTimer = 10, audioComponent = "a" }
local function doorData()
  local list = {}
  for i = 1, 6 do
    local d = { side = i <= 3 and -1 or 1 }
    for k, v in pairs(DOOR) do d[k] = v end
    list[i] = d
  end
  return { doors = { passengerDoors = list } }
end

Car = {}
Car.__index = Car
function Car:getOrientation() return self.orientation end
function Car:getComponent(class) if class == DoorManager then return self.dm end end
function Car:getTrainComposition() return self.composition end
function Car:getCurrentSpeed(abs) return self.composition:getCurrentSpeed(abs) end
function Car:getCurrentWheelSpeed(abs) return self.composition:getCurrentSpeed(abs) end
function Car:getIsAIControlled() return self.composition:getIsAIControlled() end
function Car:getCurrentStation() end
function Car:callEvent() end
function Car:loadBody()
  if not self.isVirtual then return end       -- as BaseVehicle.loadBody
  self.isVirtual, self.vehicleBody = false, {}
  self.dm:onBodyCreated()
end
function Car:destroyBody()
  if self.isVirtual then return end
  self.dm:onBodyDestroyed()
  self.isVirtual, self.vehicleBody = true, nil
end

function train() return MP_Takeover.driving.composition end
-- the cars of the train, the middle one turned round
function fit()
  local c = train()
  c.vehicles, c.composition, c.isVirtual = {}, {}, false
  for i, orientation in ipairs({ 1, -1, 1 }) do
    local car = setmetatable({ composition = c, orientation = orientation, dataTable = doorData(), isVirtual = true }, Car)
    car.dm = DoorManager:new(car, car.dataTable)
    car:loadBody()
    c.vehicles[i], c.composition[i] = car, { vehicle = car }
  end
end
function cars() return train().vehicles end
function unlock(side) for _, car in ipairs(cars()) do car.dm:unlockDoors(side) end end       -- the composition's side
function lockAll() for _, car in ipairs(cars()) do car.dm:closeDoors() end end
-- the first and last door of each unlocked side; the very first closes by itself again
function openSome()
  local first = true
  for _, car in ipairs(cars()) do
    local unlocked = {}
    for _, d in ipairs(car.dm.passengerDoors) do if d.isUnlocked then unlocked[#unlocked + 1] = d end end
    unlocked[1]:openDoor(not first)
    unlocked[#unlocked]:openDoor(true)
    first = false
  end
end
function openDoors()
  local n = 0
  for _, car in ipairs(cars()) do
    for _, d in ipairs(car.dm.passengerDoors) do if d.animTimeTarget > 0.5 then n = n + 1 end end
  end
  return n
end
function doorCount() local n = 0 for _, car in ipairs(cars()) do n = n + #car.dm.passengerDoors end return n end
function unlockedSides()
  local out = {}
  for i, car in ipairs(cars()) do
    out[i] = (car.dm.doorsUnlocked[-1] and "L" or "-") .. (car.dm.doorsUnlocked[1] and "R" or "-")
  end
  return table.concat(out, " ")
end
function run(seconds)
  for _ = 1, math.floor(seconds * 60) do
    frame()
    for _, car in ipairs(cars()) do if not car.isVirtual then car.dm:update(1 / 60) end end
  end
end
-- one frame of the game's delayed calls (spread spawning: one car)
function nextCall() local calls = delayed; delayed = {}; for _, fn in ipairs(calls) do fn() end end
function built() local n = 0 for _, car in ipairs(cars()) do if not car.isVirtual then n = n + 1 end end return n end

local function describe(data)
  local out = {}
  for i, c in ipairs(data.cars) do out[i] = c.unlocked .. ":" .. c.left .. ":" .. c.right end
  return table.concat(out, ",")
end
-- everything sent about the doors since `sent = {}`: the states (PLAYER_DOORS) and flags (PLAYER_TRAIN)
function states()
  local seen, out = {}, {}
  for _, m in ipairs(sentOf(MP_Msg.PLAYER_DOORS)) do
    local s = describe(m.data)
    if not seen[s] then seen[s] = true; out[#out + 1] = s end
  end
  return table.concat(out, " | "), #sentOf(MP_Msg.PLAYER_DOORS)
end
function flags()
  local seen, out = {}, {}
  for _, m in ipairs(sentOf(MP_Msg.PLAYER_TRAIN)) do
    local s = tostring(m.data.doors)
    if not seen[s] then seen[s] = true; out[#out + 1] = s end
  end
  return table.concat(out, " "), #sentOf(MP_Msg.PLAYER_TRAIN)
end
function soundCount(name) local n = 0 for _, s in ipairs(sounds) do if s == name then n = n + 1 end end return n end
'''

# composition sides -> bit 0 left, bit 1 right, seen from the front; masks: first and last door
CLOSED = "0:0:0,0:0:0,0:0:0"
RIGHT_CLOSED = "2:0:0,2:0:0,2:0:0"
RIGHT_OPEN = "2:0:5,2:0:5,2:0:5"

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def main():
    if not GAME_LUA:
        print("SKIP: set MP_GAME_LUA to the decompiled game scripts")
        return 0
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(base.STUBS)
    L.execute(ENGINE)
    for script in ("MP_Texts", "MP_Dlc", "MP_Doors", "MP_Identity", "MP_Puppets", "MP_Vehicle", "MP_Takeover", "MP_Debriefing", "MP_Use"):
        with open(os.path.join(base.LUA_DIR, script + ".lua"), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
    L.execute("MP_Texts.install()")
    L.execute(sandbox.GAME)
    for name in ("RailVehicle/Components/DoorManager.lua", "RailVehicle/Components/Subcomponents/VehicleDoor.lua",
                 "RailVehicle/TrainComposition.lua"):
        with open(os.path.join(GAME_LUA, name), encoding="utf-8") as f:
            # the decompiler leaves dropped nil arguments as empty ones
            source = f.read().replace("nil, )", "nil)").replace("return nil, , ", "return nil")
        L.execute(source)
    L.execute(TRAIN)
    ev, ex = L.eval, L.execute

    def states():
        return ev("states()")[0]

    def flags():
        return ev("flags()")[0]

    def fresh():
        ex("sent = {}")

    def away(seconds=2.5):
        ex("train():despawnVehicles()")
        fresh()
        ex(f"run({seconds})")

    def back(seconds=2.5):
        ex("train():spawnVehicles()")
        ex(f"run({seconds})")

    def quiet():
        return not any("Error" in line or "doors while far away" in line for line in ev("logs").values())

    ex("for i = 1, 40 do frame() end")
    ex("takeOver(first); fit(); RailwaySystem.getLocation = function() end")
    assert ev("MP_Takeover.getMode()") == "player"

    print("== away with closed doors")
    fresh()
    ex("run(2)")
    check(states() == CLOSED and flags() == "0", f"near: all closed and locked ({states()}; {flags()})")
    away()
    check(ev("doorCount()") == 0 and states() == CLOSED and flags() == "0", "away: the same")
    back()
    check(states() == CLOSED and flags() == "0" and ev("openDoors()") == 0 and ev("unlockedSides()") == "-- -- --",
          "back: closed and locked")

    print("== away with unlocked, closed doors")
    ex("unlock(1)")
    ex("run(1)")
    fresh()
    ex("run(1.5)")
    check(states() == RIGHT_CLOSED and flags() == "1", f"near: the right side unlocked, the train counts as open ({states()}; {flags()})")
    away()
    check(states() == RIGHT_CLOSED and flags() == "1", f"away: the same ({states()}; {flags()})")
    back()
    check(states() == RIGHT_CLOSED and flags() == "1" and ev("openDoors()") == 0 and ev("unlockedSides()") == "-R L- -R",
          f"back: unlocked, closed ({ev('unlockedSides()')})")

    print("== away with open doors")
    ex("openSome(); run(4)")
    fresh()
    ex("run(1.5)")
    check(states() == RIGHT_OPEN and flags() == "1", f"near: open ({states()}; {flags()})")
    away(12)        # longer than the doors take to close by themselves
    check(states() == RIGHT_OPEN and flags() == "1" and ev("states()")[1] >= 10 and ev("flags()")[1] >= 2,
          f"away: everybody goes on hearing that they are open ({states()}; {flags()})")
    ex("sounds = {}; train():spawnVehicles()")
    check(ev("openDoors()") == 6 and ev("train():allDoorsClosed()") is False and ev("cars()[2].dm.passengerDoors[1].animTimeCurrent") == 1,
          "back: open at once, before anything is sent")
    check(ev("soundCount('MovePlayOpen')") == 0, "without the sound of opening doors")
    ex("run(2)")
    check(states() == RIGHT_OPEN and flags() == "1" and ev("unlockedSides()") == "-R L- -R", f"and nothing else was ever sent ({states()}; {flags()})")
    fresh()
    ex("run(12)")
    check(ev("openDoors()") == 5 and states().endswith("2:0:1,2:0:5,2:0:5"),
          f"the one that closed by itself before still does, the others stay ({states()})")

    print("== twice, and every frame in the cab")
    ex("cars()[1].dm.passengerDoors[4]:openDoor(true); run(3)")
    ex("train():spawnVehicles(); train():spawnVehicles()")      # the player in the cab, with bodies
    away()
    ex("train():despawnVehicles(); run(1)")
    check(states() == RIGHT_OPEN and flags() == "1", "away twice over: still open")
    back()
    away()
    back()
    check(states() == RIGHT_OPEN and ev("openDoors()") == 6, "and after the second trip")

    print("== spread spawning: a car a frame")
    away()
    fresh()
    ex("train():_requestSpreadSpawn()")
    ex("nextCall(); run(0.5)")
    check(ev("built()") == 1 and ev("openDoors and train().isVirtual") is True, "one car is built")
    check(states() == RIGHT_OPEN and flags() == "1", f"its closed doors are not reported ({states()}; {flags()})")
    ex("train():despawnVehicles(); run(0.5)")       # gone again before it was complete
    check(ev("built()") == 0 and states() == RIGHT_OPEN, "far again halfway: still as before")
    ex("delayed = {}; TrainComposition_spreadSpawnQueue = {}; train():_requestSpreadSpawn()")
    for _ in range(3):
        ex("nextCall(); run(0.3)")
    check(ev("built()") == 3 and ev("train().isVirtual") is True and states() == RIGHT_OPEN and flags() == "1",
          "all cars built, not shown yet: still as before")
    ex("nextCall(); run(2)")
    check(ev("train().isVirtual") is False and ev("openDoors()") == 6 and states() == RIGHT_OPEN and flags() == "1",
          f"shown: the doors are open, nothing else was sent ({states()}; {flags()})")

    print("== locked while away (the local AI leaves a stop)")
    away()
    fresh()
    ex("lockAll(); run(1)")
    check(states().endswith(CLOSED) and flags() == "0", f"locked: closed for everybody ({states()}; {flags()})")
    fresh()
    ex("unlock(1); run(1.5)")
    check(states() == RIGHT_CLOSED and flags() == "1", f"released at the next stop: the old doors don't come back ({states()}; {flags()})")
    back()
    check(ev("openDoors()") == 0 and states() == RIGHT_CLOSED, "and stay closed")

    print("== the train moves while away")
    ex("openSome(); run(4)")
    away()
    fresh()
    ex("train().currentSpeed = 8; run(1.5)")
    check(states() == "2:0:0,2:0:0,2:0:0" and flags() == "0", f"as before for a driving train ({states()}; {flags()})")
    ex("train().currentSpeed = 0; run(1)")
    back()
    check(ev("openDoors()") == 0, "nothing opens at the next place it stands")

    print("== taken while driving")
    ex("openSome(); run(4); train().currentSpeed = 8; train():despawnVehicles()")
    check(ev("MP_Takeover.driving.keptDoors") is None, "a moving train keeps nothing")
    ex("train().currentSpeed = 0; train():spawnVehicles(); run(1)")

    print("== a cab door that keeps the train from moving")
    ex("lockAll(); run(4)")
    ex("""cars()[1].dm.cabDoors = { { canPreventTraction = function() return true end, preventsTraction = function() return true end,
        isInStatus = function() return false end, update = function() end } }""")
    fresh()
    ex("run(1)")
    check(flags() == "1", "near: the train counts as open")
    away()
    check(flags() == "1", f"away: still ({flags()})")
    fresh()
    back()
    check(ev("flags()")[0].endswith("0") and ev("#cars()[1].dm.cabDoors") == 0,
          "back: the game builds the cab door closed, as in singleplayer")

    print("== the local AI takes over while away")
    ex("unlock(1); run(1); openSome(); run(4)")
    away()
    ex("MP_Takeover:letAIDrive(freePlay); run(1)")
    check(ev("MP_Takeover.getMode()") == "ai" and ev("train().aiController.takeover") is True,
          "it knows the train stands at the stop with open doors")
    fresh()
    ex("run(1.5)")
    check(states() == RIGHT_OPEN and flags() == "1", f"still open for everybody ({states()}; {flags()})")
    back()
    check(ev("openDoors()") == 6, "and back")

    print("== handed back while away")
    composition = ev("train()")
    ex("kept = train(); train():despawnVehicles(); MP_Takeover:handBack('test')")
    check(ev("rawget(kept, 'despawnVehicles')") is None and ev("rawget(kept, 'spawnVehicles')") is None and composition is not None,
          "the game's own functions again")
    check(quiet(), "no errors")
    if not quiet():
        for line in ev("logs").values():
            print("   " + line)

    print()
    print("RESULT: " + ("ALL PASS" if not fails else f"{len(fails)} FAILED: " + "; ".join(fails)))
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
