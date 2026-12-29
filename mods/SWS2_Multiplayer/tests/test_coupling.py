"""Test of MP_GameMode.blockCoupling: a player can't couple or uncouple trains in the
multiplayer scenario, by none of the ways the game has; in singleplayer all of them still work.

Every way is tried in both, first in singleplayer: a way that does nothing there would prove
nothing. The game's functions are replaced by stand-ins. With MP_GAME_LUA (the folder with the
game's Lua scripts, see test_signals.py) everything runs once more with the game's own, and the
game's scripts are searched for ways this test doesn't know.

  pip install lupa
  python tests/test_coupling.py
"""
import os
import re
import sys

from lupa import luajit21 as lj

from test_gamemode import LUA_DIR, STUBS
from codec import load_patches

GAME_LUA = os.environ.get("MP_GAME_LUA", "")
PLUGINS = os.path.join(GAME_LUA, "..", "..", "Plugins", "SubwaySim_Content")

# two trains of two cars each: A1-A2 and B1-B2, A2 stands next to B1
WORLD = r'''
clock = 100
MP_Net.now = function() return clock end
messages, done = {}, {}
function SSB_FreePlayController:showMessage(text) table.insert(messages, text) end
function note(what) table.insert(done, what) end

function ifelse(c, a, b) if c then return a end return b end
function getNoNil(a, b) if a == nil then return b end return a end
function debugprint() end
SavegameUtil = { setDefaultPropertySerializer = function() end, registerPropertySerializer = function() end }
GameplayStatics.playSound2D = function() end
XPManager = {}
ECouplingMode = { None = 0, Mechanical = 1, Electrical = 2 }

TrainComposition = Class("TrainComposition")
function TrainComposition:getVehicleIndex(v) for i, d in ipairs(self.composition) do if d.vehicle == v then return i end end end
function TrainComposition:getVehicleByIndex(i) return self.composition[i] and self.composition[i].vehicle end
function TrainComposition:getFirstVehicle() return self.composition[1].vehicle end
function TrainComposition:getLastVehicle() return self.composition[#self.composition].vehicle end
function TrainComposition:getTrainFront() return 1, 0 end
function TrainComposition:getFrontToFirstBogie() return 0 end
function TrainComposition:getIsAIControlled() return false end
function TrainComposition:callEvent() end
function TrainComposition:onCollided() note("collided") end
function TrainComposition:splitComposition(a, b) note("split " .. a.name .. b.name) end
function TrainComposition:coupleCompositions(a, _, b) note("couple " .. a.name .. b.name) end

RailVehicle = Class("RailVehicle")
RailVehicle.MAX_COUPLE_SPEED, RailVehicle.MIN_COUPLE_SPEED = 13, 1.5
function RailVehicle:getTrainComposition() return self.trainComposition end
function RailVehicle:getOrientation() return 1 end
function RailVehicle:getNeighborVehicle(useFront)
  return self.trainComposition:getVehicleByIndex(self.trainComposition:getVehicleIndex(self) + (useFront and -1 or 1))
end
function RailVehicle:getNeighboringVehicles() return { [1] = self:getNeighborVehicle(true), [-1] = self:getNeighborVehicle(false) } end
function RailVehicle:getComponentOfType() return self.component end
function RailVehicle:getCoupling() return { automaticCoupling = not self.noAutomaticCoupling } end
function RailVehicle:getEventAND() return true end

BaseCab = Class("BaseCab")
function BaseCab:getVehicle() return self.vehicle end
function BaseCab:getCabOrientation() return 1 end
function BaseCab:isActiveCab() return false end
function BaseCab:getModule() end
function BaseCab:getInteractableOfClass() return { getPosition = function() return self.keyPosition end } end
g_controlCenter = { getCollidingComposition = function() return 0.2, A, 1 end }
'''

# as the game's, cut down to what matters here
STAND_INS = r'''
function RailVehicle.getCouplingMode() return ECouplingMode.Electrical end
function RailVehicle:requestUncouple(isFrontTC)
  local neighbor = self:getNeighborVehicle(isFrontTC)
  if neighbor == nil then return false end
  self:getTrainComposition():splitComposition(self, neighbor)
  return true
end
function RailVehicle:setElectricalCouplingTarget(isFrontTC, isConnected)
  local neighbor = self:getNeighborVehicle(isFrontTC)
  if neighbor == nil then return end
  self:getCouplingState(isFrontTC).electricalTarget = ifelse(isConnected, nil, false)
end
function RailVehicle:getCouplingState(isFrontTC)
  self._couplingStates = self._couplingStates or {}
  local key = isFrontTC and "F" or "R"
  self._couplingStates[key] = self._couplingStates[key] or { electrical = 1 }
  return self._couplingStates[key]
end
function RailVehicle:detach(atFront, orientation) self:requestUncouple((orientation or 1) * (atFront and -1 or 1) < 0) end
function RailVehicle:onVehicleHit(isFront, hit, hitFront, speed)
  if speed > self.MAX_COUPLE_SPEED / 3.6 then self:getTrainComposition():onCollided(hit, hitFront) end
  if not self:getCoupling(isFront).automaticCoupling then return end
  if speed < self.MIN_COUPLE_SPEED / 3.6 then
    local task = g_scenario.currentTask
    if not (task and task:shouldAttachVehicles(self, hit)) and not g_scenario:allowCouplingOnContact(self, hit) then return end
  end
  self:getTrainComposition():coupleCompositions(self, isFront, hit, hitFront)
  return true
end
function TrainComposition:updateCouplings() end
function TrainComposition:onVehiclesCoupled(a, b) a:getCouplingState(false).electrical = 1 end
function BaseCab:detachVehicle(atFront) self:getVehicle():detach(atFront, self:getCabOrientation()) end

CouplingComponent = Class("CouplingComponent")
function CouplingComponent:onCouplingClicked(isDown, direction)
  if not isDown then return end
  local neighbor, composition = self.vehicle:getNeighborVehicle(direction == 1), self.vehicle:getTrainComposition()
  if neighbor == nil then composition:coupleCompositions(self.vehicle, true, A:getLastVehicle(), false)
  else composition:splitComposition(self.vehicle, neighbor) end
end
function CouplingComponent:onConnectorClicked(isDown, connector)
  if not isDown then return end
  if connector.config.channel == "screw" then self:onCouplingClicked(isDown, connector.direction)
  else connector.isConnected = false end
end
function CouplingComponent:onConnectorOpened(id, isOpen) self.connectors[id].isOpen = isOpen end
function CouplingComponent:updateValves()
  for _, c in ipairs(self.connectors) do if c.valve then c.valve:setPosition(c.isOpen and 2 or 1, true, true) end end
end
AL1_CouplingComponent = Class("AL1_CouplingComponent", nil, CouplingComponent)
function AL1_CouplingComponent:onCouplingClicked(isDown, direction)
  if not isDown then return end
  for _, c in pairs(self.connectors) do if c.direction == direction then c.isConnected = not c.isConnected end end
end

DT4CabModule = Class("DT4CabModule")
function DT4CabModule:onECouplingButton(isDown) if isDown then self.vehicle:setElectricalCouplingTarget(true, false) end end
function DT4CabModule:updateUncoupleKey(dt)
  if self.uncoupleKeyTimer == nil then self.uncoupleKeyTimer = 0; self.vehicle:setElectricalCouplingTarget(true, false) end
  self.uncoupleKeyTimer = self.uncoupleKeyTimer + dt
  if not self.uncoupleRequested and self.uncoupleKeyTimer >= 3 then
    self.uncoupleRequested = true
    self.vehicle:requestUncouple(true)
  end
end
'''

HELPERS = r'''
function train(...)
  local composition = setmetatable({ composition = {} }, TrainComposition._mt)
  for _, name in ipairs({ ... }) do
    local vehicle = setmetatable({ name = name, contentName = "X", dataTable = {}, isForward = true, isVirtual = true,
      trainComposition = composition }, RailVehicle._mt)
    table.insert(composition.composition, { vehicle = vehicle, forward = true })
    _G[name] = vehicle
  end
  return composition
end

function setUp()
  messages, done, clock = {}, {}, clock + 100
  A, B = train("A1", "A2"), train("B1", "B2")
  cab = setmetatable({ vehicle = A2 }, BaseCab._mt)             -- its front looks at A1
  freeCab = setmetatable({ vehicle = A1 }, BaseCab._mt)         -- the end of the train
  dt4 = setmetatable({ cab = cab, vehicle = A2 }, DT4CabModule._mt)
end

-- the coupling gear between the cars: a screw coupling, a hose with its valve
function gear(vehicle, class)
  local component = setmetatable({ vehicle = vehicle, connectors = {} }, class._mt)
  local valve = { position = 1 }
  function valve:getPosition() return self.position end
  function valve:setPosition(position, _, noCallback)
    self.position = position
    if not noCallback then component:onConnectorOpened(2, position == 2) end
  end
  component.connectors = {
    { direction = 1, isConnected = true, isOpen = false, config = { channel = "screw" } },
    { direction = 1, isConnected = true, isOpen = false, config = { channel = "HLL" }, valve = valve },
  }
  vehicle.component = component
  return component
end

function electrical() return A2:getCouplingState(true, 1).electricalTarget ~= false end
function result() return table.concat(done, ", ") end

singleplayer = {
  currentTask = nil, xpManager = { recordXP = function() end },
  allowCouplingOnContact = function(self) return self.placedTrains end,
  onBeforeCompositionsCoupled = function() end, onCompositionsCoupled = function() end,
}
function scenario(multi) g_scenario = multi and multiplayer or singleplayer end
'''

# name, what the player does, what it does in singleplayer (Lua, true if it worked)
WAYS = [
    ("cab button or key (HK, A3L92, A3E, G1E, DT5, AL1)", "cab:detachVehicle(true)", 'result() == "split A2A1"'),
    ("LB6's button outside", "A2:detach(true, 1)", 'result() == "split A2A1"'),
    ("LB6's button outside, other end", "A1:detach(true, -1)", 'result() == "split A1A2"'),
    ("DT4's key held for 3 s", "cab.keyPosition = 1; for _ = 1, 40 do dt4:updateUncoupleKey(0.1); clock = clock + 0.1 end",
     'result() == "split A2A1" and not electrical()'),
    ("DT4's key turned for a moment", "cab.keyPosition = 1; dt4:updateUncoupleKey(0.1)", "not electrical()"),
    ("DT4's button for the electrical coupling", "dt4:onECouplingButton(true)", "not electrical()"),
    ("DT4's replacement controls on the MMI", "A2:setElectricalCouplingTarget(true, false)", "not electrical()"),
    ("screw coupling, uncouple", "gear(A2, CouplingComponent):onCouplingClicked(true, 1)", 'result() == "split A2A1"'),
    ("screw coupling, couple", "gear(B1, CouplingComponent):onCouplingClicked(true, 1)", 'result() == "couple B1A2"'),
    ("screw coupling as a connector", "local g = gear(A2, CouplingComponent); g:onConnectorClicked(true, g.connectors[1])",
     'result() == "split A2A1"'),
    ("hose", "gear(A1, CouplingComponent); G = gear(A2, CouplingComponent); G:onConnectorClicked(true, G.connectors[2])",
     "G.connectors[2].isConnected == false"),
    ("valve", "G = gear(A2, CouplingComponent); G.connectors[2].valve:setPosition(2)",
     "G.connectors[2].isOpen == true and G.connectors[2].valve.position == 2"),
    ("voltage cable of AL1 and LB6",
     "gear(A1, AL1_CouplingComponent); G = gear(A2, AL1_CouplingComponent); for _, c in ipairs(G.connectors) do c.config.channel = 'voltage' end; "
     "G:onCouplingClicked(true, 1)", "G.connectors[1].isConnected == false"),
    ("contact at 1 km/h, trains the player has placed", "g_scenario.placedTrains = true; HIT = A2:onVehicleHit(false, B1, true, 1 / 3.6)",
     'result() == "couple A2B1" and HIT == true'),
    ("contact at 1 km/h, wanted by a task",
     "g_scenario.placedTrains = nil; g_scenario.currentTask = { shouldAttachVehicles = function() return true end }; "
     "HIT = A2:onVehicleHit(false, B1, true, 1 / 3.6); g_scenario.currentTask = nil", 'result() == "couple A2B1" and HIT == true'),
    ("contact at 5 km/h", "HIT = A2:onVehicleHit(false, B1, true, 5 / 3.6)", 'result() == "couple A2B1" and HIT == true'),
    ("contact at 20 km/h", "HIT = A2:onVehicleHit(false, B1, true, 20 / 3.6)", 'result() == "collided, couple A2B1" and HIT == true'),
]
# blocked too, but the player isn't trying to couple: no message
SILENT = ("contact at 1 km/h", "contact at 20 km/h")

# where the game's scripts may split or couple trains, or call what does. A new place here is a
# way in that blockCoupling has to know about: look at it, then add it.
KNOWN = {
    "splitComposition": {"CouplingComponent.lua", "RailVehicle_Coupling.lua", "TrainComposition.lua"},
    "coupleCompositions": {"CouplingComponent.lua", "RailVehicle.lua", "TrainComposition.lua"},
    "requestUncouple": {"RailVehicle_Coupling.lua", "RailVehicle.lua", "DT4CabModule.lua"},
    "pendingSplit": {"RailVehicle_Coupling.lua"},
    "electricalTarget": {"RailVehicle_Coupling.lua"},
    "onVehicleHit": {"RailVehicle.lua", "TrainComposition.lua"},
    "onCouplingClicked": {"CouplingComponent.lua", "AL1_CouplingComponent.lua", "AL1.lua", "LB6.lua"},
    "onConnectorClicked": {"CouplingComponent.lua"},
    "onConnectorOpened": {"CouplingComponent.lua"},
    "attachTrain": {"CouplingComponent.lua"},
    "detachTrain": {"CouplingComponent.lua"},
    # the air cocks between coupled cars: nothing in the game lets a player turn them
    "setAirCockOpen": {"RailVehicle_Pneumatics.lua"},
    "toggleAirCock": {"RailVehicle_Pneumatics.lua"},
}

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def read(*path):
    with open(os.path.join(*path), encoding="utf-8") as f:
        return f.read()


def functions(text, *names):
    """The source of these functions (`Class.name`) of a game script."""
    out = []
    for name in names:
        start = text.index(f"\n{name} = function")
        out.append(text[start:text.index("\nend\n", start) + 5])
    return "\n".join(out)


def game_functions():
    """The game's own functions, as a list of chunks."""
    vehicle = os.path.join(GAME_LUA, "RailVehicle")
    return [
        functions(read(vehicle, "RailVehicle.lua"), "RailVehicle.detach", "RailVehicle.onVehicleHit"),
        read(vehicle, "RailVehicle_Coupling.lua"),
        functions(read(vehicle, "Cab", "BaseCab.lua"), "BaseCab.detachVehicle"),
        read(vehicle, "Components", "CouplingComponent.lua"),
        read(PLUGINS, "SubwaySim_Hamburg_AL1", "Content", "Lua", "RailVehicle", "Components", "AL1_CouplingComponent.lua"),
        read(PLUGINS, "SubwaySim_Hamburg_DT4", "Content", "Lua", "DataTables", "Vehicles", "DT4CabModule.lua"),
    ]


def ways(label, chunks):
    print(f"== {label}")
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    ev, ex = L.eval, L.execute
    for chunk in [STUBS, WORLD, *chunks, HELPERS, read(LUA_DIR, "MP_Config.lua"), read(LUA_DIR, "MP_GameMode.lua")]:
        ex(chunk)
    load_patches(L)

    ex("untouched = { split = TrainComposition.splitComposition, couple = TrainComposition.coupleCompositions, "
       "coupled = TrainComposition.onVehiclesCoupled, update = TrainComposition.updateCouplings }")
    check(ev("MP_GameMode:start()") is True and ev("RailVehicle.mpCouplingBlocked") is True, "multiplayer scenario started")
    ex("multiplayer = g_scenario; local hit = RailVehicle.onVehicleHit; MP_GameMode.blockCoupling(); once = hit == RailVehicle.onVehicleHit")
    check(ev("once") is True, "a second scenario doesn't block twice")
    check(ev("multiplayer:allowCouplingOnContact(A1, B1)") is False, "the scenario allows no coupling on contact")

    for name, action, worked in WAYS:
        ex(f"scenario(false); setUp(); {action}")
        check(ev(worked) is True and ev("#messages") == 0, f"{name}: works in singleplayer, no message")
        ex(f"scenario(true); setUp(); {action}")
        happened = ev("result()")
        silent = name.startswith(SILENT)
        check(ev(f"not ({worked})") is True and happened == ("collided" if "20 km/h" in name else "") and ev("electrical()") is True,
              f"{name}: blocked in multiplayer")
        check(ev("#messages") == (0 if silent else 1) and (silent or ev("messages[1]") == "$MP_NoCoupling"),
              f"{name}: {'no message' if silent else 'one message'}")

    print("-- what is left of it in multiplayer")
    ex("setUp(); G = gear(A2, CouplingComponent); G.connectors[2].valve:setPosition(2)")
    check(ev("G.connectors[2].valve.position") == 1 and ev("G.connectors[2].isOpen") is False, "the valve turns back")
    ex("setUp(); HIT = A2:onVehicleHit(false, B1, true, 5 / 3.6)")
    check(ev("HIT") is None, "a contact stays a push (TrainComposition:performImpact)")
    ex("for _ = 1, 100 do A2:onVehicleHit(false, B1, true, 5 / 3.6); clock = clock + 0.02 end")
    check(ev("#messages") == 1, "pushing on: still one message")
    ex("clock = clock + 5; A2:onVehicleHit(false, B1, true, 5 / 3.6)")
    check(ev("#messages") == 2, "later there is another one")
    ex("setUp(); A2.noAutomaticCoupling = true; A2:onVehicleHit(false, B1, true, 5 / 3.6)")
    check(ev("#messages") == 0, "cars that wouldn't couple: no message")
    ex("setUp(); freeCab:detachVehicle(true); A1:setElectricalCouplingTarget(true, false)")
    check(ev("#messages") == 0, "nothing coupled at this end of the train: no message, as in the game")
    ex("setUp(); gear(A2, CouplingComponent):onCouplingClicked(false, 1)")
    check(ev("#messages") == 0, "letting go of the button: no message")
    ex("setUp(); A2:getCouplingState(true, 1).electricalTarget = false; A2:setElectricalCouplingTarget(true, true)")
    check(ev("electrical()") is True, "connecting electrically stays possible")

    print("-- building trains in multiplayer")
    check(ev("TrainComposition.splitComposition == untouched.split and TrainComposition.coupleCompositions == untouched.couple "
             "and TrainComposition.onVehiclesCoupled == untouched.coupled and TrainComposition.updateCouplings == untouched.update") is True,
          "the game's functions that put trains together are the game's")
    ex("setUp(); A:coupleCompositions(A2, false, B1, true); A:onVehiclesCoupled(A1, A2); for _ = 1, 5 do A:updateCouplings(1) end")
    check(ev("result()") == "couple A2B1" and ev("A1:getCouplingState(false, 0).electrical") == 1 and ev("electrical()") is True
          and ev("#messages") == 0, "cars the game couples are connected, also electrically, without a message")


def texts():
    print("== texts")
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(read(LUA_DIR, "MP_Texts.lua"))
    for language in ("en", "de"):
        check(bool(L.eval(f"MP_Texts.{language}.MP_NoCoupling")), f"MP_NoCoupling: {language}")


def unknown_ways():
    print("== ways in the game's scripts")
    found = {name: set() for name in KNOWN}
    for root in (GAME_LUA, os.path.join(GAME_LUA, "..", "..", "Plugins")):
        for folder, _, files in os.walk(root):
            for file in files:
                if file.endswith(".lua"):
                    text = read(folder, file)
                    for name in KNOWN:
                        if re.search(rf"[.:]{name}\b", text):
                            found[name].add(file)
    for name, files in KNOWN.items():
        check(found[name] == files, f"{name}: only in {', '.join(sorted(files))}"
              + (f" (found: {', '.join(sorted(found[name]))})" if found[name] != files else ""))


def main():
    ways("with stand-ins", [STAND_INS])
    texts()
    if os.path.isdir(GAME_LUA):
        ways("with the game's own functions", game_functions())
        unknown_ways()
    else:
        print("SKIPPED the game's own functions: MP_GAME_LUA not set")
    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
