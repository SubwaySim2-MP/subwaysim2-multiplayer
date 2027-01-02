"""Test of MP_Coupling: the player's train couples a unit or leaves one where the server has it
planned, and nowhere else.

With the game's own functions for coupling and splitting trains (MP_GAME_LUA, see test_signals.py)
and the map mod's (USB_TrainCoupling, USB_CouplingTasks, USB_U8Units: from the same project, or
MP_MAP_MOD_LUA), on a straight track with a siding. Everything else of the game is a stand-in. The
siding is entered in platform direction 1 (as at Paracelsus-Bad) and 2 (Hermannstrasse): there the
cars of the train are in the other order.

  pip install lupa
  python tests/test_couplingplan.py
"""
import os
import sys

from lupa import luajit21 as lj

from codec import LUA_DIR

GAME_LUA = os.environ.get("MP_GAME_LUA", "")
MAP_MOD = os.environ.get("MP_MAP_MOD_LUA") or os.path.join(
    GAME_LUA, "..", "..", "..", "..", "Plugins", "SubwaySim_Extern", "UBahnSimBerlin_Gesamt", "Lua")

WORLD = r'''
function ifelse(c, a, b) if c then return a end return b end
function getNoNil(a, b) if a == nil then return b end return a end
function include() end
function debugprint() end
logs = {}
function printf(text, ...) logs[#logs + 1] = string.format(text, ...) end
function printStacktrace(text) error(text) end
function Class(name, base, parent)
  base = base or {}
  base._mt = { __index = base }
  base.emptyNew = function() return setmetatable({}, base._mt) end
  base.class = function() return base end
  base.parentClass = function() return parent end
  if parent then setmetatable(base, { __index = parent }) end
  return base
end
SavegameUtil = setmetatable({}, { __index = function() return function() end end })
GameplayStatics = { playSound2D = function() end }
TableUtil = {
  shallowCopy = function(t) local r = {} for k, v in pairs(t) do r[k] = v end return r end,
  reverse = function(t) local r = {} for i = #t, 1, -1 do r[#r + 1] = t[i] end return r end,
  any = function(t, f) for _, v in pairs(t) do if f(v) then return true end end return false end,
}
Utils = { sign = function(x) return x < 0 and -1 or 1 end }
SpeedLimitType = { Vehicle = 1, Signal = 2 }
EDifficulty = { Medium = 2 }
TAIC_StopPhase = { approaching = 1 }
XPManager = {}
InteractableButton, DoorManager = {}, {}
EInteriorLightState = { Auto = 0, Off = 1 }

local V = {}
V.__index = V
V.__sub = function(a, b) return setmetatable({ x = a.x - b.x }, V) end
function V:magnitude() return math.abs(self.x) end
function V:normalized() return setmetatable({ x = self.x < 0 and -1 or 1 }, V) end
Vector3 = { dotProduct = function(a, b) return a.x * b.x end, distanceTo = function(a, b) return math.abs(a.x - b.x) end }
local function vector(x) return setmetatable({ x = x }, V) end

-- segment 1 runs along x, 2 is the same track the other way
TRACK = 2000
RailwaySystem = {
  isRailwaySystemPresent = function() return true end,
  getSegmentLength = function() return TRACK end,
  flipSegment = function(s, d) return 3 - s, TRACK - d end,
  walkOnSegment = function(s, d, by) if d + by < 0 or d + by > TRACK then return nil end return s, d + by end,
  getPathByLength = function(s, d, by) if by < 0 then return { s }, d + by, d, 0 end return { s }, d, d + by, 0 end,
  getLocation = function(s, d) return vector(s == 1 and d or TRACK - d), vector(s == 1 and 1 or -1) end,
  getDistanceBetweenSegments = function(a, da, b, db) if a == b and db > da then return true, db - da, { a } end return false end,
}
'''

CARS = r'''
RailVehicle = Class("RailVehicle")
RailVehicle.MIN_COUPLE_SPEED, RailVehicle.MAX_COUPLE_SPEED = 1.5, 13
Train = {}
function RailVehicle:getTrainComposition() return self.trainComposition end
function RailVehicle:joinTrainComposition(c, isForward) self.trainComposition, self.isForward = c, isForward end
function RailVehicle:getLength() return self.length end
function RailVehicle:getFrontToFirstBogie() return self.frontToFirstBogie end
function RailVehicle:getRearToLastBogie() return self.rearToLastBogie end
function RailVehicle:getVmax() return 80 end
function RailVehicle:getMass() return 20 end
function RailVehicle:getRotationalInertiaCoeff() return 1 end
function RailVehicle:getMultipleUnit() return self.unit end
function RailVehicle:getCoupling() return { automaticCoupling = true } end
function RailVehicle:getEventAND() return true end
function RailVehicle:getNeighborVehicle(useFront)
  return self.trainComposition:getVehicleByIndex(self.trainComposition:getVehicleIndex(self) + (useFront and -1 or 1))
end
function RailVehicle:getFrontBogieSegment() return self.trainComposition:getSegmentForVehicle(self.trainComposition:getVehicleIndex(self)) end
function RailVehicle:getCabForDirection(direction)
  return self.cab ~= nil and self.cab:getCabOrientation() == direction and self.cab or nil
end
for _, name in ipairs({ "onActiveCabChanged", "onActiveDirectionChanged", "onCompositionChanged", "detachStaleFollowingVehicle",
    "applyBrakesOnSeparation", "setEngineForceCoeff", "callBrakeFunction", "callEvent", "destroy", "setCurrentUser" }) do
  RailVehicle[name] = function() end
end
g_scenarioCanBeNil = true
'''

GAME = r'''
function TrainComposition:callEvent() end
function TrainComposition:onTimetableStarted(tt, index)
  self.timetable = tt
  if self.aiController then self.aiController:onTimetableChanged(tt, index) end
end
function TrainComposition:updateLocation() end
-- a cab at the outer end of each car pair; its train is the one it is in now
Cab = {}
Cab.__index = Cab
function Cab:getVehicle() return self.vehicle end
function Cab:getCabOrientation() return ((self.atFront == self.vehicle.isForward) and 1 or -1) end
function Cab:onCabActivated() self.vehicle.trainComposition.activeDirection = self:getCabOrientation() end
function Cab:onCabDeactivated() end
function Cab:getInteractableOfClass() end
function Cab:setCurrentUser(user)
  local c = self.vehicle.trainComposition
  player.cab = self
  if c.activeCab ~= nil and c.activeCab ~= self then c:deactivateCab(c.activeCab) end
  if c.activeCab == nil then c:activateCab(self) end
end

TrainAIController = Class("TrainAIController")
function TrainAIController:new(c) return setmetatable({ trainComposition = c, currentStopIndex = 1, plain = 0 }, TrainAIController._mt) end
function TrainAIController:onDestroy() end
function TrainAIController:allowUserInteractions() return true end
function TrainAIController:onTimetableChanged(tt, index)
  self.timetable, self.currentStopIndex = tt, index or 1
  self.currentStop = tt ~= nil and tt.stops[self.currentStopIndex] or nil
end
function TrainAIController:updateApproach() self.plain = self.plain + 1; return arrives == true end
function TrainAIController:_driveToLocation(segment, distance) self.aim = distance end

compositions = {}
tripsBy = {}
g_controlCenter = { trainCompositions = compositions, tripsByComposition = tripsBy, _components = {} }
local cc = g_controlCenter
function cc:registerTrainComposition(c) compositions[c] = true end
function cc:unregisterTrainComposition(c) compositions[c] = nil end
function cc:getCompositionLengthAndDataTables() return 0, {} end
function cc:onCompositionSplitted(a, b) end
function cc:onCompositionsCoupled(a, b) end
function cc:onFragmentRecognized(trip, c) for old, t in pairs(tripsBy) do if t == trip then tripsBy[old] = nil end end tripsBy[c] = trip end
function cc:findTripByComposition(c) return tripsBy[c] end
function cc:getTimetables() return timetables end
-- from and to of a train along x
function extent(c)
  local s, d = c:getTrainFront(true, true)
  local a = s == 1 and d or TRACK - d
  local b = s == 1 and a - c:getLength() or a + c:getLength()
  return math.min(a, b), math.max(a, b)
end
function cc:getCompositionsOnPath(path, from, to)
  local s, out = path[1], {}
  for c in pairs(compositions) do
    if #c.composition > 0 then
      local a, b = extent(c)
      if s == 2 then a, b = TRACK - b, TRACK - a end
      if a < to and b > from then out[c] = c.virtualSegment == s and 1 or -1 end
    end
  end
  return out
end
function cc:getCollidingComposition(segment, distance, ignore, range)
  for c, direction in pairs(self:getCompositionsOnPath({ segment }, distance, distance + (range or 500))) do
    if c ~= ignore then
      local a, b = extent(c)
      if segment == 2 then a, b = TRACK - b, TRACK - a end
      return a - distance, c, direction
    end
  end
  return -1, nil, 0
end
numbers = 900
function makeUnit(number)
  local unit = { number = number }
  function unit:getNumber() return number end
  local cars = {}
  for i = 1, 2 do
    local v = setmetatable({ contentName = "F74E", dataTable = {}, isVirtual = true, length = 16, frontToFirstBogie = 2.5, rearToLastBogie = 2.5,
      unit = unit, cabs = {} }, RailVehicle._mt)
    v.cab = setmetatable({ vehicle = v, atFront = i == 1 }, Cab)
    v.cabs[1] = v.cab
    cars[i] = v
  end
  return cars
end
-- as the game: in direction 2 the train is built the other way round, its rear leads
function build(numbersList, segment, distance, direction)
  local cars = {}
  for _, number in ipairs(numbersList) do for _, v in ipairs(makeUnit(number)) do cars[#cars + 1] = { vehicle = v, forward = true } end end
  if direction == 2 then
    segment, distance = RailwaySystem.flipSegment(segment, distance - 16 * #cars)
    cars = TableUtil.reverse(cars)
    for _, car in ipairs(cars) do car.forward = false end
  end
  local c = TrainComposition:new({}, segment, distance)
  for _, car in ipairs(cars) do c:addVehicle(car.vehicle, car, false, true) end
  c:initVirtualTrain(segment, distance)
  c:onCompositionChanged(true)
  if direction == 2 then c:setActiveDirection(-1) end
  for other in pairs(compositions) do
    if other ~= c then
      local a1, b1 = extent(c)
      local a2, b2 = extent(other)
      if a1 < b2 - 0.01 and a2 < b1 - 0.01 then c:destroy(true); return nil end
    end
  end
  return c
end
local function numbersOf()
  local list = {}
  for i, number in ipairs(MP_Identity.queues and MP_Identity.queues.unit or { "1" }) do list[i] = tonumber(number) end
  return list
end
function cc:spawnTrainComposition(name, segment, distance) spawned = name; return build(numbersOf(), segment, distance, 1) end
function cc:_spawn_spawnTrainCompositionInternal(name, segment, distance, _, direction) spawned = name; return build(numbersOf(), segment, distance, direction) end

-- the unit numbers of a train along x; its first car is at its front
function order(c)
  local out, last = {}, nil
  for i = 1, c:getVehicleCount() do
    local n = c:getVehicleByIndex(i).unit.number
    if n ~= last then out[#out + 1] = n; last = n end
  end
  if c.virtualSegment == 1 then out = TableUtil.reverse(out) end
  return table.concat(out, " ")
end
function unpaired(c) for i = 2, #c.composition do local a, b = c.composition[i - 1].vehicle, c.composition[i].vehicle
  if i % 2 == 0 and a.unit ~= b.unit then return true end end return false end

Station = {}
Station.__index = Station
SIDING = { 1000, 1116 }
function Station:getPlatformAimSegment(platform, direction, length)
  asked = platform
  local way = 16 + math.min(length or 96, 96)
  if direction == 1 then return 1, SIDING[1] + way end
  return 2, TRACK - (SIDING[2] - way)
end
function Station:isTouchingPlatform(c, platform)
  if platform ~= self.platform then return false end
  local a, b = extent(c)
  return a < SIDING[2] and b > SIDING[1]
end
function Station:getNameLocalized() return self.nameShort end

local TT = {}
TT.__index = TT
function TT:getLatestUniqueId() return self.id end
function TT:getStop(i) return self.stops[i] end
function TT:getNumStops() return #self.stops end
function TT:getUniqueFollowupTimetable() end
function makeTimetable(id, direction, fields)
  local station = setmetatable({ nameShort = "HMS", platform = "6" }, Station)
  local other = setmetatable({ nameShort = "HMS", platform = "1" }, Station)
  local siding = { station = station, platform = "6", direction = direction, turnAround = true }
  for k, v in pairs(fields) do siding[k] = v end
  return setmetatable({ id = id, stops = { { station = other, platform = "1", direction = direction }, siding,
    { station = other, platform = "1", direction = 3 - direction } } }, TT)
end

BaseScenario, SSB_ScenarioSandboxMode = nil, nil
SSB_Task_EnsureSavegameCompatibility = function() end
EventManager = { addModListener = function() end }
SSB_TaskStack, TaskStopAtPlatform = nil, nil
Task = Class("Task")
function Task:load() end
function Task:overrideParameter(name, value) self:propagateOverrideParameter(name, value) end
function Task:propagateOverrideParameter(name, value) if self.nextTask then self.nextTask:overrideParameter(name, value) end end
hud = { initializeTask = function(_, text) headline = text end, addObjective = function() return { recordResult = function() end } end,
  setTargetSegment = function() end, setTargetInteractable = function() end }
'''

MULTIPLAYER = r'''
clock = 100
sent, messages = {}, {}
MP_Net = { now = function() return clock end, log = function(text, ...) logs[#logs + 1] = string.format(text, ...) end }
function MP_Net:sendReliable(_, msgType, data) sent[#sent + 1] = { type = msgType, data = data } end
function MP_Net:send(_, msgType, data) sent[#sent + 1] = { type = msgType, data = data }; if msgType == MP_Msg.PLAYER_TRAIN then report = data end end
MP_Gate = { addListener = function() end }
MP_Session = { state = "connected", server = { playerId = 7, connection = 1 }, ageOf = function() return 0 end, timeDiff = function(a, b) return a - b end }
isMulti = true
NO_COUPLING_ASKED = 0
MP_GameMode = { isMultiplayerScenario = function() return isMulti end, internal = {} , NO_COUPLING = "$MP_NoCoupling",
  refuseCoupling = function(text) messages[#messages + 1] = text or "$MP_NoCoupling" end }
MP_Vehicle = { watchHorn = function() end, report = function() end, told = function() end }
MP_Doors = { report = function() end, openWithoutBodies = function() return false end }
MP_Avatars = { ownTrainId = 5 }
MP_Identity = { apply = function(train, c) applied = c end }
function MP_Identity.create(train, f, ...)
  MP_Identity.queues = { unit = {} }
  for number in string.gmatch(train.cars or "", "unit=(%d+)") do table.insert(MP_Identity.queues.unit, number) end
  local r = { pcall(f, ...) }
  MP_Identity.queues = nil
  return unpack(r, 1, 3)
end
'''

SETUP = r'''
player = {}
freePlay = { getActiveService = function(self) return self.serviceComposition end }
function freePlay:showMessage(text, ...) messages[#messages + 1] = text end
function freePlay:_clearPlayerTasks() end
function freePlay:_clearService() self.serviceComposition = nil end
g_scenario = { player = player, hasGameStarted = true, freePlay = freePlay, xpManager = { recordXP = function() end },
  gameHUD = { getInstructionHUD = function() return hud end }, map = { stations = {} } }
freePlay.scenario = g_scenario
function g_scenario:getLocalPlayerCab() return player.cab end
function g_scenario:onBeforeCompositionsCoupled() end
function g_scenario:onCompositionsCoupled() end
function g_scenario:allowCouplingOnContact(a, b) return isMulti and MP_Coupling:allowsContact(a, b) end

-- the player drives the units `list` (along x) to the siding in platform direction `direction`
function drive(direction, list, fields, mode)
  for c in pairs(compositions) do compositions[c] = nil end
  for k in pairs(tripsBy) do tripsBy[k] = nil end
  sent, messages, logs, spawned, headline, report, arrives = {}, {}, {}, nil, nil, nil, nil
  MP_Coupling.planned, MP_Coupling.finishing, MP_Coupling.unit, MP_Coupling.part, MP_Coupling.partId, MP_Coupling.awaitsPart = nil
  MP_World:reset()
  MP_Takeover.driving, MP_Takeover.putBack = nil, nil
  MP_Puppets.puppets, MP_Puppets.retryAt, MP_Puppets.timetableIndex = {}, {}, nil
  sign = direction == 1 and 1 or -1
  tt = makeTimetable("26-12-21_trip", direction, fields)
  timetables = { tt }
  local x = direction == 1 and 800 or 1316
  if direction == 1 then train = build(TableUtil.reverse(list), 1, x, 1)
  else train = build(list, 2, TRACK - x, 2) end
  train.mpTrainId = 5
  train.timetable = tt
  MP_World.trains[5] = { id = 5, driverId = 7, composition = "USB_F74E_2x", length = train:getLength(), course = 3, tripKey = "trip", tripDay = 20808 }
  MP_Puppets.puppets[5] = { id = 5, composition = train, driven = true }
  trip = { destroy = function(t) t.destroyed = true end }
  tripsBy[train] = trip
  g_scenario.tasks = { mainVehicle = train:getFirstVehicle(false) }
  g_scenario.lastPlayerVehicle = train:getFirstVehicle(false)
  g_scenario.currentTask = nil
  freePlay.serviceComposition = train
  MP_Takeover.driving = { trainId = 5, composition = train, freePlay = freePlay, mode = "player", reportTimer = 0, playerTimetable = tt, playerStop = 1,
    confirmed = true, service = "U8" }
  MP_Takeover.keepFromControlCenter(train)
  MP_Takeover:watchRedSignals(train)
  MP_Takeover.watchBodies(MP_Takeover.driving)
  MP_Takeover.watchExit = function() end
  train:getCabForDirection(sign):setCurrentUser(player)
  if mode == "ai" then
    player.cab = nil
    train:setIsAIControlled(true, true)
    MP_Takeover:guard(train.aiController, tt)
    train.aiController:onTimetableChanged(tt, 2)
    MP_Takeover.driving.mode, MP_Takeover.driving.ai = "ai", train.aiController
  end
end
function now() return MP_Takeover.driving.composition end
function tell(change, unitId)
  MP_World:onReliableMessage(MP_Msg.TRAIN_COUPLING, { trainId = 5, change = change, tripKey = change > 0 and "trip" or "", tripDay = 20808, stopIndex = 2,
    unitId = unitId or 0 })
end
-- a unit of the server's: its front at x, looking the way the trains come in
function serverUnit(id, number, x)
  MP_World:onReliableMessage(MP_Msg.TRAIN_SPAWN, { trainId = id, line = "", service = "", composition = "USB_F74E_1x", baseComposition = "USB_F74E_1x",
    cars = "unit=" .. number, course = 0, length = 32, hidden = 1, load = 0, tripKey = "", tripDay = 0, stopIndex = 0, unit = 1 })
  MP_World:onReliableMessage(MP_Msg.TRAIN_STOP, { trainId = id, doors = 0, load = 0, tripKey = "", tripDay = 0, stopIndex = 0 })
  local t = MP_World.trains[id]
  t.segment, t.distance, t.rearLeads = sign == 1 and 1 or 2, sign == 1 and x or TRACK - x, sign == -1
  t.speed, t.updatedAt, t.statesAt = 0, clock, clock
end
-- the one the train is to couple, at the far end of the siding
function unitWaits() serverUnit(8, 903, sign == 1 and 1112 or 1004) end
function serverRemoves(id) MP_World:onReliableMessage(MP_Msg.TRAIN_REMOVE, { trainId = id, reason = 0 }) end
function unitHere(id) local p = MP_Puppets.puppets[id]; return p and p.composition end
function task(t, previous) g_scenario.currentTask = t; t:onTaskStarted(hud, hud) end
-- v: m/s the way the train goes
function frame(v)
  clock = clock + 0.05
  for _, t in pairs(MP_World.trains) do if t.unit then t.updatedAt = clock end end
  MP_Puppets:manage()
  if MP_Takeover.driving ~= nil then
    local c = now()
    if v ~= nil then c:setCurrentSpeed(v * sign * (c.virtualSegment == 1 and 1 or -1)) end
  end
  local all = {}
  for c in pairs(compositions) do all[#all + 1] = c end
  for _, c in ipairs(all) do
    if compositions[c] and #c.composition > 0 then
      c:updateCollisions()		-- as the game: before it moves (TrainComposition.update)
      if #c.composition > 0 then
        c:initVirtualTrain(c.virtualSegment, c.virtualDistance + c:getCurrentSpeed() * 0.05, true)
        c:updateCouplings(0.05)
      end
    end
  end
  if g_scenario.currentTask and g_scenario.currentTask.update then g_scenario.currentTask:update(0.05) end
  MP_GesamtPatch:updateNoPause(0.05)
  MP_Takeover:updateNoPause(0.05)
  MP_Coupling:updateNoPause(0.05)
end
function front() local a, b = extent(now()); return sign == 1 and b or -a end
function run(v, metres) local from, n = front(), 0; while front() - from < metres and n < 20000 do frame(v); n = n + 1; if #now().composition ~= cars then break end end; frame(0) end
function forward(v, metres) cars = #now().composition; run(v, metres) end
function spawnMessage(length, cars) return { trainId = 5, line = "U8", service = "U8", composition = "USB", baseComposition = "USB", cars = cars or "", course = 3, length = length,
  hidden = 0, load = 0, tripKey = "trip", tripDay = 20808, stopIndex = 2, unit = 0 } end
function serverForms(length) MP_World:onReliableMessage(MP_Msg.TRAIN_SPAWN, spawnMessage(length)) end
function sentOf(msgType) local out = {} for _, m in ipairs(sent) do if m.type == msgType then out[#out + 1] = m.data end end return out end
function count(t) local n = 0 for _ in pairs(t) do n = n + 1 end return n end
function reportedAt() return report.segment == 1 and report.distance or TRACK - report.distance end
'''

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def read(*path):
    with open(os.path.join(*path), encoding="utf-8") as f:
        return f.read()


def function(text, name):
    start = text.index(f"\n{name} = function")
    return text[start:text.index("\nend\n", start) + 5]


def game():
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    vehicle = os.path.join(GAME_LUA, "RailVehicle")
    composition = read(vehicle, "TrainComposition.lua")
    # what the decompiler lost: nils, and the locals these values were swapped with
    composition = composition.replace("return nil, , ", "return nil, nil, nil")
    for broken, right in (
        ("index2 = index1\n\t\tindex1 = index2\n\t\tvehicle2 = vehicle1\n\t\tvehicle1 = vehicle2",
         "index1, index2, vehicle1, vehicle2 = index2, index1, vehicle2, vehicle1"),
        ("tc2 = tc1\n\t\ttc1 = tc2\n\t\tvehicle2 = vehicle1\n\t\tvehicle1 = vehicle2\n\t\tvehicle2Front = vehicle1Front\n\t\tvehicle1Front = vehicle2Front",
         "tc1, tc2, vehicle1, vehicle2, vehicle1Front, vehicle2Front = tc2, tc1, vehicle2, vehicle1, vehicle2Front, vehicle1Front"),
    ):
        assert composition.count(broken) == 1, "the game's TrainComposition.lua has changed"
        composition = composition.replace(broken, right)
    for chunk in (WORLD, CARS, composition, read(vehicle, "RailVehicle_Coupling.lua"),
                  function(read(vehicle, "RailVehicle.lua"), "RailVehicle.onVehicleHit"), GAME, MULTIPLAYER):
        L.execute(chunk)
    # the map mod, in a sandbox of its own as the game's main.lua makes it
    sources = [read(MAP_MOD, *path) for path in (("Patches", "USB_TrainCoupling.lua"), ("Patches", "USB_CouplingTasks.lua"),
                                                 ("DataTables", "Maps", "USB_U8Units.lua"))]
    L.execute('''
      function inMod(source)
        if UBahnSimBerlin_Gesamt == nil then UBahnSimBerlin_Gesamt = setmetatable({}, { __index = _G }) end
        local f = assert(loadstring(source)); setfenv(f, UBahnSimBerlin_Gesamt); f()
      end
      gameMeta = setmetatable({}, { __index = _G })
    ''')
    for source in sources:
        L.globals().inMod(source)
    L.execute("setmetatable(_G, { __index = { UBahnSimBerlin_Gesamt = UBahnSimBerlin_Gesamt } })")
    for name in ("MP_Protocol", "MP_Texts", "MP_World", "MP_Puppets", "MP_Takeover", "MP_Coupling", "Patches/Coupling",
                 "Patches/TrainComposition", "Patches/UBahnSimBerlin_Gesamt"):
        if name == "MP_Texts":
            L.execute("MP_Dlc = { ofTrain = function() end, ofTimetable = function() end, ofContent = function() end }; "
                      "MP_Debriefing = { update = function() end, isWaiting = function() end }")
        L.execute(read(LUA_DIR, name + ".lua"))
    L.execute("MP_GameMode.blockCoupling()")
    L.execute(SETUP)
    return L


COUPLES = "{ coupleStanding = true, couplingMaxLength = 80 }"
SPLITS = "{ uncoupleFrontUnits = 1, uncouplingMinLength = 80 }"


def couple(L, direction):
    print(f"== coupling, into the siding in platform direction {direction}")
    ev, ex = L.eval, L.execute
    new_order = "101 102 903" if direction == 1 else "903 101 102"
    ex(f"drive({direction}, {{ 101, 102 }}, {COUPLES}); frame(0); tell(1); frame(0); none = MP_Coupling.unit; unitWaits(); frame(0); seen = unitHere(8); frame(0)")
    check(ev("none == nil and seen ~= nil and MP_Coupling.unit == nil") is True and ev("spawned") == "USB_F74E_1x", "the unit is a train of the server's, also before the train may couple it")
    check(ev("seen:getActiveCab() == nil and seen.aiController.timetable == nil and not MP_Takeover.isFree(8)") is True, "nobody is in it, and nobody can take it over")
    ex("tell(1, 8); frame(0); a, b = extent(MP_Coupling.unit.composition); if sign == -1 then a, b = -b, -a end")
    check(ev("MP_Coupling.unit.composition == seen") is True, "the server names it")
    stop, end = (1080, 1112) if direction == 1 else (-1036, -1004)
    check(abs(ev("a") - stop) < 0.1 and abs(ev("b") - end) < 0.1, f"from where the train couples to where the longer one stands: {ev('a')} to {ev('b')}")
    ex("MP_Takeover.driving.playerStop = 2; T = UBahnSimBerlin_Gesamt.USB_TaskCoupleStanding:new(train:getFirstVehicle(false), tt, 2); "
       "after = setmetatable({ mainVehicle = train:getFirstVehicle(false) }, Task._mt); T.nextTask = after; task(T)")
    check(ev("headline") == "$SSB_Task_CoupleTrain_Headline", "the map mod's task is there")
    # a train of the server's comes near: nothing couples with it
    ex("forward(5, 270)")
    before = ev("front()")
    ex("forward(0.3, 30)")
    check(ev("now():getLength()") == 96 and ev("order(now())") == new_order and ev("unpaired(now())") is False,
          f"coupled on contact: {ev('order(now())')}, after {ev('front()') - before:.1f} m")
    check(ev("now() == train and MP_Coupling.unit == nil and compositions[train] == true and count(compositions) == 1") is True, "one train, the player's")
    sent = ev("sentOf(MP_Msg.PLAYER_COUPLING)")
    check(len(sent) == 1 and sent[1]["change"] == 1 and sent[1]["trainId"] == 5, "the server is told, once")
    check(ev("T:isCompleted()") is True and ev("T.coupled") is True, "the task is done")
    at = (ev("reportedAt()") - stop) * (1 if direction == 1 else 1)
    at = ev("reportedAt()") * (1 if direction == 1 else -1) - stop
    check(abs(at) < 1.0, f"until the server has it, the front is where it was: {at:.2f} m off")
    check(ev("unitHere(8) == nil and MP_World.trains[8] ~= nil") is True, "the unit's train is ours now, and isn't made again")
    ex("serverRemoves(8); serverForms(96); frame(0); frame(0); frame(0)")
    at = ev("reportedAt()") * (1 if direction == 1 else -1) - end
    check(abs(at) < 1.0 and ev("MP_Takeover.driving.reformed") is None, f"then where it is: {at:.2f} m off")
    check(ev("MP_World.trains[5].driverId") == 7 and ev("MP_Takeover.driving ~= nil") is True and ev("#messages") == 0, "the player keeps the train")
    ex("tell(0); frame(0)")
    check(ev("MP_Takeover.driving ~= nil") is True, "nothing planned any more: no refusal")


def too_fast(L, direction):
    print(f"== driving into the unit too fast, platform direction {direction}")
    ev, ex = L.eval, L.execute
    start = (f"drive({direction}, {{ 101, 102 }}, {COUPLES}); frame(0); unitWaits(); tell(1, 8); forward(5, 250); MP_Takeover.driving.playerStop = 2; "
             "T = UBahnSimBerlin_Gesamt.USB_TaskCoupleStanding:new(train:getFirstVehicle(false), tt, 2); task(T); for _ = 1, 50 do frame(0) end; "
             "unit = MP_Coupling.unit.composition; ua, ub = extent(unit); ")
    hit = "for _ = 1, 200 do frame(6.1); if MP_Coupling.unit.hitAt then break end end; "
    gap = "(function() local a, b = extent(now()); return sign == 1 and ua - b or a - ub end)()"
    # the train's position as the server was told it, from the unit
    told = "(sign == 1 and ua - reportedAt() or reportedAt() - ub)"
    ex(start + hit)
    inside = ev(gap)
    check(inside < 0 and ev("now():getCurrentSpeed() == 0 and #now().composition == 4") is True, f"22 km/h: the train stops, {-inside:.2f} m inside the unit, and isn't coupled")
    # the power is still on: what it gains per frame, before it is stopped again
    ex("nearest, done = 99, false; for _ = 1, 30 do frame(0.05); done = done or T:isCompleted(); nearest = math.min(nearest, " + told + ") end")
    check(ev("done") is False and ev("T.skipped") is False, "the task goes on: no stop, no summary")
    ex("for _ = 1, 30 do frame(0) end")
    check(3 < ev(gap) < 6 and ev("MP_Takeover.putBack") is None, f"it is put back: {ev(gap):.2f} m before the unit")
    check(ev("xa == nil and extent(unit) == ua and unit:getCurrentSpeed() == 0") is True and ev("nearest") > 0, "the unit stays where it is, and the server never had the train in it")
    check(ev("#messages") == 1 and "TooFast" in ev("messages[1]") or ev("#messages == 1 and messages[1] == MP_Texts.en.MP_Coupling_TooFast") is True, "the player is told, once")
    ex("for _ = 1, 300 do frame(1); if #now().composition == 6 then break end end; frame(0)")
    check(ev("#now().composition") == 6 and len(ev("sentOf(MP_Msg.PLAYER_COUPLING)")) == 1 and ev("T:isCompleted()") is True, "slowly: it couples, the task is done")
    ex(start + "cars = 4; run(3.5, 60)")
    check(ev("#now().composition") == 6 and ev("#messages") == 0, "12.6 km/h: coupled at once")
    # no room to put it back
    ex("putBack = MP_Puppets.putBack; MP_Puppets.putBack = function() return false end; " + start + hit + "for _ = 1, 60 do frame(0) end; for _ = 1, 40 do frame(0.3) end")
    check(ev("#now().composition") == 4 and ev("messages[1]") == "$MP_Coupling_BackOff" and ev("T:isCompleted()") is False, "can't be put back: the player is told to back off")
    ex("for _ = 1, 30 do frame(-1) end; frame(0); for _ = 1, 100 do frame(1) end; MP_Puppets.putBack = putBack")
    check(ev("#now().composition") == 6, "and couples after that")
    ex(start + hit + "for _ = 1, 100 do frame(0) end; serverRemoves(8); frame(0); serverForms(96); frame(0); frame(0); frame(0)")
    check(ev("#now().composition") == 6, "if they don't try again, the server does it as usual")


def split(L, direction):
    print(f"== splitting, into the siding in platform direction {direction}")
    ev, ex = L.eval, L.execute
    ex(f"drive({direction}, {{ 101, 102, 103 }}, {SPLITS}); frame(0); tell(2); old = train")
    arrival = "train:getCabForDirection(sign * (train.virtualSegment == 1 and 1 or -1))"
    departure = "now():getCabForDirection(-sign * (now().virtualSegment == 1 and 1 or -1))"
    request = "UBahnSimBerlin_Gesamt.USB_TrainCoupling.requestUncoupleFromCab"
    ex(f"ok = {request}(player.cab)")
    check(ev("ok") is False and ev("messages[1]") == "$MP_NoCoupling" and ev("#now().composition") == 6, "not at the platform")
    ex("forward(5, 312); MP_Takeover.driving.playerStop = 2")
    ex(f"messages = {{}}; ok = {request}({departure})")
    check(ev("ok") is False and ev("messages[1]") == "$MP_Coupling_OtherCab", "not from the cab at the other end")
    ex("messages = {}; ok = player.cab:getVehicle():requestUncouple(false) or player.cab:getVehicle():requestUncouple(true)")
    check(ev("ok") is False and ev("messages[1]") == "$MP_NoCoupling", "not by another way")
    ex("T = UBahnSimBerlin_Gesamt.USB_TaskUncoupleUnits:new(train:getFirstVehicle(false), tt, 2); "
       "after = setmetatable({ mainVehicle = train:getFirstVehicle(false) }, Task._mt); "
       "function after:overrideParameter(n, v) self.mainVehicle = v end; T.nextTask = after; task(T)")
    check(ev("headline") == "$SSB_Task_SplitTrain_Headline" and ev("T:isCompleted()") is False, "the map mod's task waits for it")
    ex(f"messages = {{}}; arrivalCab = player.cab; ok = {request}(player.cab); done = T:isCompleted(); frame(0)")
    kept, left = ("101 102", "103") if direction == 1 else ("102 103", "101")
    check(ev("ok") is True and ev("order(now())") == kept and ev("now():getLength()") == 64, f"the train goes on with {ev('order(now())')}")
    ex("part = MP_Coupling.part.composition")
    check(ev("order(part)") == left, "the unit that came in first stays")
    check(ev("done") is True and ev("T.mainVehicle:getTrainComposition() == now()") is True and ev("after.mainVehicle:getTrainComposition() == now()") is True,
          "the tasks go on with the train")
    check(ev("g_scenario.lastPlayerVehicle:getTrainComposition() == now() and g_scenario.tasks.mainVehicle:getTrainComposition() == now() "
             "and freePlay.serviceComposition == now() and MP_Puppets.puppets[5].composition == now() and now().mpTrainId == 5 "
             "and part.mpTrainId == nil and tripsBy[now()] == trip and now().timetable == tt "
             "and part.timetable == nil") is True, "and all we have of it, its service and its trip too")
    check(ev("rawget(now(), 'onPassedStopSignal') ~= nil and rawget(now(), 'assignTimetable') ~= nil and rawget(now(), 'spawnVehicles') ~= nil "
             "and rawget(part, 'onPassedStopSignal') == nil and rawget(part, 'assignTimetable') == nil") is True,
          "with our handlers; the unit has none")
    check(ev(f"player.cab == {departure}") is True, "the player is in the cab at the other end")
    check(len(ev("sentOf(MP_Msg.PLAYER_COUPLING)")) == 1 and ev("sentOf(MP_Msg.PLAYER_COUPLING)[1].change") == 2, "the server is told")
    place = "sign == 1 and 1112 or 1004"
    ex(f"U = UBahnSimBerlin_Gesamt.USB_U8Units; units = setmetatable({{ sidings = {{ [part] = {{}} }}, timer = 0 }}, {{ __index = U }}); units:update(3); "
       f"serverForms(64); spawned = nil; serverUnit(9, {left}, {place}); frame(0); frame(0)")
    check(ev("MP_Coupling.finishing") is None and ev("MP_Takeover.driving.reformed") is None and ev("#messages") == 0, "the server has it")
    check(ev("unitHere(9) == part and not part.killPending and spawned == nil and MP_Coupling.part == nil and part.mpTrainId == 9") is True, "the cars that stay are the server's unit")
    ex("d = part.aiController; x, y = extent(part); d:updateGap(MP_World.trains[9], 0.05)")
    check(ev("d.trainId == 9 and not d.needsRespawn") is True and abs(ev("d.gap")) < 1, f"{ev('d.gap'):.2f} m from where the server has it")
    ex("sign = -sign; forward(8, 400); for _ = 1, 700 do frame(0) end")
    check(ev("unitHere(9) == part and not part.killPending and count(compositions) == 2") is True, "it stays, also when the train is far away")
    ex("serverRemoves(9); for _ = 1, 25 do frame(0) end")
    check(ev("part.killPending and unitHere(9) == nil") is True, "until the server takes it away")


def by_server(L, direction):
    print(f"== the server does it, platform direction {direction}")
    ev, ex = L.eval, L.execute
    ex(f"drive({direction}, {{ 101, 102 }}, {COUPLES}); frame(0); unitWaits(); tell(1, 8); forward(5, 250); MP_Takeover.driving.playerStop = 2; "
       "T = UBahnSimBerlin_Gesamt.USB_TaskCoupleStanding:new(train:getFirstVehicle(false), tt, 2); task(T); for _ = 1, 50 do frame(0) end")
    check(ev("MP_Coupling.unit ~= nil and #now().composition == 4 and T:isCompleted() == false") is True, "the player stops 30 m before the unit")
    ex("unit = unitHere(8); serverRemoves(8); frame(0); kept = not unit.killPending; serverForms(96); tell(0); frame(0); frame(0); frame(0)")
    check(ev("kept and unitHere(8) == nil and count(compositions) == 1") is True, "the unit's train goes first, and its cars are taken")
    new_order = "101 102 903" if direction == 1 else "903 101 102"
    check(ev("order(now())") == new_order and ev("messages[1]") == "$MP_Coupling_ServerCoupled", f"it is coupled here too: {ev('order(now())')}")
    check(len(ev("sentOf(MP_Msg.PLAYER_COUPLING)")) == 0 and ev("T:isCompleted()") is True, "without telling the server; the task is done")

    ex(f"drive({direction}, {{ 101, 102, 103 }}, {SPLITS}); frame(0); tell(2); forward(5, 312); MP_Takeover.driving.playerStop = 2; "
       "T = UBahnSimBerlin_Gesamt.USB_TaskUncoupleUnits:new(train:getFirstVehicle(false), tt, 2); task(T); "
       # the electrical coupling takes a moment to let go
       "function RailVehicle:getElectricalCouplingDuration() return 0.5 end; "
       "serverForms(64); spawned = nil; serverUnit(9, sign == 1 and 103 or 101, sign == 1 and 1112 or 1004); frame(0); early = #now().composition; busy = T:isCompleted(); for _ = 1, 15 do frame(0) end; "
       "function RailVehicle:getElectricalCouplingDuration() return 0 end")
    check(ev("early") == 6 and ev("busy") is False, "the task waits until the coupling has let go")
    kept = "101 102" if direction == 1 else "102 103"
    check(ev("order(now())") == kept and ev("T:isCompleted()") is True and ev("messages[1]") == "$MP_Coupling_ServerSplit"
          and len(ev("sentOf(MP_Msg.PLAYER_COUPLING)")) == 0, f"then it is split as well: {ev('order(now())')}")
    check(ev("player.cab:getVehicle():getTrainComposition() == now() and MP_Takeover.driving ~= nil") is True, "the player stays with the train")
    check(ev("unitHere(9) ~= nil and order(unitHere(9))") == ("103" if direction == 1 else "101") and ev("spawned") is None, "the other part is the server's unit")


def local_ai(L, direction):
    print(f"== the game's AI drives the player's train, platform direction {direction}")
    ev, ex = L.eval, L.execute
    ex(f"drive({direction}, {{ 101, 102 }}, {COUPLES}, 'ai'); frame(0); ai = now().aiController; ai:updateApproach(0.05)")
    check(ev("ai.plain") == 1, "nothing planned: the game's approach")
    ex("unitWaits(); tell(1, 8); forward(5, 200); ai:updateApproach(0.05)")
    check(ev("ai.plain") == 1 and ev("ai.aim ~= nil") is True, "it drives up to the unit")
    ex("forward(5, 79); forward(0.3, 0.5); ai:updateApproach(0.05); frame(0)")
    check(ev("now():getLength()") == 96 and len(ev("sentOf(MP_Msg.PLAYER_COUPLING)")) == 1 and ev("MP_Takeover.driving.ai == now().aiController") is True,
          "and couples it")

    ex(f"drive({direction}, {{ 101, 102, 103 }}, {SPLITS}, 'ai'); frame(0); tell(2); forward(5, 312); arrives = true; "
       "before = now().aiController; before:updateApproach(0.05); frame(0); frame(0)")
    kept = "101 102" if direction == 1 else "102 103"
    check(ev("order(now())") == kept and len(ev("sentOf(MP_Msg.PLAYER_COUPLING)")) == 1, f"it leaves the first unit: {ev('order(now())')}")
    check(ev("MP_Takeover.driving.ai == now().aiController and now().aiController.timetable == tt and now():getIsAIControlled() "
             "and MP_Takeover.driving.mode == 'ai'") is True, "and drives on")
    at = ev("reportedAt()")
    end = 1112 if direction == 1 else 1004
    check(abs(at - end) < 1.0, f"until the server has it, its front is where it was: {at - end:.2f} m off")
    ex("destroyed = nil; now().mpNoDestroy = true; now():destroy(); kept = not now().killPending; now().mpNoDestroy = nil")
    check(ev("kept") is True, "it can't be removed by the AI")


def nothing_planned(L):
    print("== nothing planned")
    ev, ex = L.eval, L.execute
    ex(f"drive(1, {{ 101, 102, 103 }}, {SPLITS}); forward(5, 312); MP_Takeover.driving.playerStop = 2; "
       "T = UBahnSimBerlin_Gesamt.USB_TaskUncoupleUnits:new(train:getFirstVehicle(false), tt, 2); headline = nil; task(T)")
    check(ev("headline") is None and ev("T:isCompleted()") is True, "no task to uncouple: this is where players got stuck")
    ex("tell(2); T = UBahnSimBerlin_Gesamt.USB_TaskUncoupleUnits:new(train:getFirstVehicle(false), tt, 2); task(T); on = T:isCompleted(); tell(0)")
    check(ev("on") is False and ev("T:isCompleted()") is True, "one that is on goes away when the plan does")
    ex(f"drive(1, {{ 101, 102 }}, {COUPLES}); other = build({{ 500 }}, 1, 1112, 1); other.mpTrainId = 9; other:setIsAIControlled(true); "
       "T = UBahnSimBerlin_Gesamt.USB_TaskCoupleStanding:new(train:getFirstVehicle(false), tt, 2); task(T)")
    check(ev("T:isCompleted()") is True, "no task to couple")
    ex("MP_Takeover.driving.playerStop = 2; forward(5, 275); forward(0.3, 10)")
    check(ev("#now().composition") == 4 and ev("#other.composition") == 2, "a train of the server's isn't coupled by pushing it")
    ex(f"drive(1, {{ 101, 102 }}, {COUPLES}); other = build({{ 500 }}, 1, 1112, 1); other.mpTrainId = 9; other:setIsAIControlled(true); "
       "tell(1, 8); T = UBahnSimBerlin_Gesamt.USB_TaskCoupleStanding:new(train:getFirstVehicle(false), tt, 2); "
       "MP_Takeover.driving.playerStop = 2; task(T); for _ = 1, 50 do frame(0) end")
    check(ev("MP_Coupling.unit == nil and T.otherVehicle == nil and count(compositions) == 2") is True, "nor taken for the unit when it stands in its place")
    ex("other:destroy(true); unitWaits(); for _ = 1, 50 do frame(0) end")
    check(ev("MP_Coupling.unit ~= nil and T.otherVehicle ~= nil") is True, "once it has left, the unit is there")
    ex("unit = unitHere(8); serverRemoves(8); tell(1); for _ = 1, 25 do frame(0) end")
    check(ev("MP_Coupling.unit == nil and unit.killPending and T:isCompleted() == false") is True, "the server takes it away: so does this game")
    ex("unitWaits(); tell(1, 8); frame(0); MP_Takeover:handBack('released'); frame(); MP_Coupling:updateNoPause(0.05)")
    check(ev("MP_Coupling.planned == nil and unitHere(8) ~= nil and not unitHere(8).killPending") is True, "it stays when the player gives the train back")


def refused(L):
    print("== the server refuses")
    ev, ex = L.eval, L.execute
    ex(f"drive(1, {{ 101, 102, 103 }}, {SPLITS}); frame(0); tell(2); forward(5, 312); MP_Takeover.driving.playerStop = 2; "
       "UBahnSimBerlin_Gesamt.USB_TrainCoupling.requestUncoupleFromCab(player.cab); frame(0); short = MP_Takeover.driving.composition; tell(0)")
    check(ev("MP_Takeover.driving") is None and len(ev("sentOf(MP_Msg.HANDBACK)")) == 1 and ev("#messages") == 1, "the train goes back, the player is told")
    ex("part = MP_Coupling.part.composition; for _ = 1, 30 do if MP_Coupling.part then MP_Coupling:updateNoPause(0.05) end end")
    check(ev("part.killPending and MP_Coupling.part == nil") is True, "what was left goes away for it")
    ex("t = MP_World.trains[5]; t.driverId = nil; t.segment, t.distance, t.speed, t.updatedAt, t.statesAt = 1, 1112, 0, clock, clock; "
       "t.cars = 'unit=101\\nunit=102\\nunit=103'; MP_Puppets:manage(); same = MP_Puppets.puppets[5].composition == short; "
       "MP_Avatars.ownTrainId = nil; for c in pairs(compositions) do if c ~= short then c:destroy(true) end end; "
       "MP_Puppets:manage(); MP_Avatars.ownTrainId = 5")
    check(ev("same") is True, "as long as the player is aboard it stays as it is")
    check(ev("MP_Puppets.puppets[5].composition:getLength()") == 96, "then it has the server's cars again")
    ex(f"drive(1, {{ 101, 102 }}, {COUPLES}); frame(0); unitWaits(); tell(1, 8); forward(5, 270); forward(0.3, 30)")
    ex("done = now():getLength(); tell(0); frame(0)")
    check(ev("done") == 96 and ev("MP_Takeover.driving == nil and MP_World.trains[8].takenAt == nil") is True, "a coupling: the unit's train may come back")


def others(L):
    print("== a train somebody else couples")
    ev, ex = L.eval, L.execute
    ex("drive(1, { 101, 102 }, {}); MP_Takeover.driving = nil; p = MP_Puppets.puppets[5]; p.driven = false; p.controller = { needsRespawn = false }; "
       "MP_Avatars.ownTrainId = nil; t = MP_World.trains[5]; t.driverId = 8; t.doors = 'closed'; t.vehicleMirror = {}; "
       "t.segment, t.distance, t.speed, t.updatedAt, t.statesAt = 1, 800, 0, clock, clock; clock = clock + 1; "
       "serverForms(96); t.cars = 'unit=101\\nunit=102\\nunit=903'; MP_Puppets:manage(); early = MP_Puppets.puppets[5].composition == train; "
       "clock = clock + 0.1; t.updatedAt, t.statesAt, t.distance = clock, clock, 900; MP_Puppets:manage(); new = MP_Puppets.puppets[5].composition")
    check(ev("MP_World.trains[5] == t and t.driverId == 8 and t.vehicleMirror == nil") is True, "it stays the train it was, with cars that are told anew")
    check(ev("early") is True, "it waits for a position newer than that")
    check(ev("new ~= train and train.killPending and new:getLength() == 96") is True and ev("order(new)") == "903 102 101", f"then there is a new one: {ev('order(new)')}")
    ex("MP_Puppets:manage(); MP_Puppets:manage()")
    check(ev("MP_Puppets.puppets[5].composition == new") is True, "once")


def watched(L, direction):
    print(f"== another train does it, seen from here, platform direction {direction}")
    ev, ex = L.eval, L.execute
    # a train of the server's AI, where the player's was driven to
    ex("""
      function watch(list, metres, unit)
        drive(DIRECTION, list, {}); if unit then unitWaits() end; frame(0); forward(5, metres)
        MP_Takeover.driving, player.cab = nil, nil
        p, t = MP_Puppets.puppets[5], MP_World.trains[5]; p.driven = false; MP_Puppets:adopt(5); t.driverId, spawned = nil, nil
        t.length = train:getLength()
        place(watchedFront())
      end
      function watchedFront() local a, b = extent(MP_Puppets.puppets[5].composition); return sign == 1 and b or a end
      -- the server's train: its front at x, looking the way it came or back
      function place(x, back)
        local first = (sign == 1) ~= (back == true)
        t.segment, t.distance, t.speed, t.updatedAt, t.statesAt = first and 1 or 2, first and x or TRACK - x, 0, clock, clock
      end
      function follow(n) for _ = 1, n or 1 do clock = clock + 0.05; t.updatedAt = clock; for _, u in pairs(MP_World.trains) do u.updatedAt = clock end
        MP_Puppets:manage(); local c = MP_Puppets.puppets[5] and MP_Puppets.puppets[5].controller; state = c and c:followFormation(t) end end
    """.replace("DIRECTION", str(direction)))
    ex("MP_Avatars.ownTrainId = nil")
    far = "(sign == 1 and 1112 or 1004)"
    gap = "(function() local c = p.controller; c.pathTimer = 0; c:updateGap(t, 0.05); return c.gap end)()"
    new_order = "101 102 903" if direction == 1 else "903 101 102"

    ex("watch({ 101, 102 }, 279.5, true); unit = unitHere(8); back = watchedFront() - sign * train:getLength(); serverRemoves(8); follow(); kept = not unit.killPending; "
       "serverForms(96); place(back, true); follow()")
    check(ev("kept and p.composition == train and MP_Puppets.puppets[5] == p and spawned == nil and count(compositions) == 1") is True, "it couples the unit with its own cars, nothing is made anew")
    check(ev("order(train)") == new_order and ev("unpaired(train)") is False and ev("train:getLength()") == 96, f"{ev('order(train)')}")
    check(ev("state == nil and p.formation == t.formation and unitHere(8) == nil") is True, "then it stands for a moment")
    ex("follow(25)")
    check(ev("state == t") is True and abs(ev(gap)) < 1 and ev("p.controller.needsRespawn") is False, "and leaves the other way, where the server has it")
    check(ev("train:getActiveCab() == nil and p.controller.cabChangeAt ~= nil") is True, "its driver walks to the other cab")

    ex("watch({ 101, 102 }, 250, true); stood = t.distance; serverRemoves(8); serverForms(96); place(0, true); follow(10)")
    check(ev("state ~= t and state ~= nil and state.distance == stood and state.speed == 0 and #train.composition == 4") is True, "not there yet: it goes on to where the server's train stood")
    check(ev("not unitHere(8).killPending") is True, "and the unit waits")
    ex(f"t.cars, t.rearLeads = 'unit=101\\nunit=102\\nunit=903', sign == 1; follow(200); place({far} - sign * 96, true); follow(45)")
    check(ev("MP_Puppets.puppets[5].composition ~= train and MP_Puppets.puppets[5].composition:getLength()") == 96 and ev("unitHere(8)") is None, "if it never gets there, it is made anew as before")

    kept, left = ("101 102", "103") if direction == 1 else ("102 103", "101")
    ex(f"watch({{ 101, 102, 103 }}, 312); back = watchedFront() - sign * 96; train.timetable = tt; serverForms(64); serverUnit(9, {left}, {far}); place(back, true); follow()")
    check(ev("spawned == nil and count(compositions) == 2 and unitHere(9) ~= nil") is True, "it leaves the unit with its own cars, nothing is made anew")
    check(ev("order(p.composition)") == kept and ev("order(unitHere(9))") == left, f"{ev('order(p.composition)')} go on, {ev('order(unitHere(9))')} stays")
    check(ev("p.composition.mpTrainId == 5 and p.composition.aiController == p.controller and p.controller.trainComposition == p.composition and unitHere(9).mpTrainId == 9 "
             "and unitHere(9).aiController.trainId == 9 and unitHere(9).timetable == nil and unitHere(9):getActiveCab() == nil") is True, "each with its own controller")
    ex("follow(25)")
    check(ev("state == t") is True and abs(ev(gap)) < 1, "where the server has it")
    ex("u = MP_World.trains[9]; d = MP_Puppets.puppets[9].controller; d:updateGap(u, 0.05)")
    check(abs(ev("d.gap")) < 1 and ev("d.needsRespawn") is False, "the unit too")

    ex(f"watch({{ 101, 102, 103 }}, 312); back = watchedFront() - sign * 96; MP_Avatars.ownTrainId = 5; serverForms(64); serverUnit(9, {left}, {far}); place(back, true); follow()")
    check(ev("order(p.composition)") == kept, "also with the player aboard")


def units_of_the_map_mod(L):
    print("== the map mod's own units")
    ev, ex = L.eval, L.execute
    ex(f"drive(1, {{ 101, 102 }}, {COUPLES}); U = UBahnSimBerlin_Gesamt.USB_U8Units; calls, own = 0, 0; "
       "units = setmetatable({ sidings = {}, timer = 0 }, { __index = U }); units.updateRadioCall = function() calls = calls + 1 end; "
       "ghost = build({ 77 }, 1, 1500, 1); units.sidings[ghost] = {}; units:update(3)")
    check(ev("ghost.killPending") is True and ev("calls") == 0, "gone in multiplayer, and no radio call for what isn't planned")
    ex("tell(1, 8); units:update(3)")
    check(ev("calls") == 1, "a call for what is")
    ex("isMulti = false; units.controlCenter = { isTemporary = true }; units:update(3); left = units.timer; isMulti = true")
    check(ev("left") == 2 - 3 or ev("left") <= 2, "in singleplayer the map mod's own function runs")


def texts():
    print("== texts")
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(read(LUA_DIR, "MP_Texts.lua"))
    for name in ("MP_Coupling_OtherCab", "MP_Coupling_TooFast", "MP_Coupling_BackOff", "MP_Coupling_ServerCoupled", "MP_Coupling_ServerSplit", "MP_Coupling_Refused"):
        for language in ("en", "de"):
            check(bool(L.eval(f"MP_Texts.{language}.{name}")), f"{name}: {language}")


def main():
    texts()
    if os.path.isdir(GAME_LUA) and os.path.isdir(MAP_MOD):
        L = game()
        for direction in (1, 2):
            couple(L, direction)
            too_fast(L, direction)
            split(L, direction)
            by_server(L, direction)
            local_ai(L, direction)
            watched(L, direction)
        nothing_planned(L)
        refused(L)
        others(L)
        units_of_the_map_mod(L)
    else:
        print("SKIPPED the rest: MP_GAME_LUA not set, or no map mod there")
    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
