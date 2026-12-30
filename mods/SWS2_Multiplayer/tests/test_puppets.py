"""Test of the client puppets (Lua/MP_Puppets.lua) on a simulated track.

The game's RailwaySystem, ControlCenter and TrainComposition are replaced by a straight
two-way track (segment 1 one way, segment 2 the other way, 2000 m) and a composition
that moves by its speed like the game's updateVirtual (with limitDeltaWay). The server's
train is scripted: it drives, stops, reverses and jumps; the puppet must follow.

  pip install lupa
  python tests/test_puppets.py
"""
import os
import sys

from lupa import luajit21 as lj
from codec import load_patches

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_DIR = os.path.join(os.path.dirname(HERE), "Lua")

STUBS = r'''
-- the game's draws MP_Identity wraps
MultipleUnit, VehicleNumber, Utils, Player = {}, {}, Utils or {}, Player or {}
clock = 0
logs = {}
MP_Net = { now = function() return clock end, log = function(fmt, ...) table.insert(logs, string.format(fmt, ...)) end }
MP_World = { trains = {}, writePlatforms = function(self, train) platformsFor = train end }
EventManager = { addModListener = function() end }
MP_Gate = { addListener = function() end }
MP_GameMode = { isMultiplayerScenario = function() return true end }
g_scenario = { isLoading = false, hasGameStarted = true }

TRACK = 2000
RailwaySystem = {
  isRailwaySystemPresent = function() return true end,
  getSegmentLength = function(s) if s == 1 or s == 2 then return TRACK end end,
  flipSegment = function(s, d) return (s == 1) and 2 or 1, TRACK - d end,
  getDistanceBetweenSegments = function(a, da, b, db, hops)
    -- as in the game: no way between two places that are the same
    if a == b and db > da then return true, db - da, { a, a } end
    return false
  end,
  walkOnSegment = function(s, d, by) return s, d + by end,
  getPathByLength = function(s, d, by) return { s }, d + by, d, noTrack and 5 or 0 end,
  setSwitchesForPathSegments = function(segments) return true end,
}
CCUtils = { getPlatformAimSegment = function() end, flipSegments = function(t) local r = {} for i = #t, 1, -1 do r[#r + 1] = RailwaySystem.flipSegment(t[i], 0) end return r end }

-- composition: x = position of its true front along segment 1, o = 1 if it faces along segment 1
Composition = {}
-- the game's position of a train: the front of its first car, whichever end leads
Composition.__index = function(c, key)
  if key == "virtualSegment" then return c.o == 1 and 1 or 2 end
  if key == "virtualDistance" then return c.o == 1 and c.x or TRACK - c.x end
  if key == "virtualLength" then return c.length end
  return Composition[key]
end
function Composition:initVirtualTrain(seg, dist, bogie)
  assert(bogie, "the position is the first bogie's")
  self.x = seg == 1 and dist or TRACK - dist
end
function Composition:_onTrainEndChanged() self.signalsReset = (self.signalsReset or 0) + 1 end
function Composition:updateLocation() self.located = self.x end
function Composition:onPassedStopSignal(signal) self.passedRed = signal end
function Composition:getSpeedLimit(limitType) return self.speedLimits ~= nil and self.speedLimits[limitType] or 999 end
function Composition:setSpeedLimit(limitType, limit) self.speedLimits[limitType] = limit end
compositions = {}
function Composition:getTrainFront() if self.o == 1 then return 1, self.x end return 2, TRACK - self.x end
function Composition:getTrainRear()
  if self.o == 1 then return 1, self.x - self.length end
  return 2, TRACK - (self.x + self.length)
end
function Composition:setActiveDirection(d) self.activeDirection = d end
function Composition:getActiveDirection() return self.activeDirection end
function Composition:setCurrentSpeed(v) self.currentSpeed = v end
function Composition:limitDeltaWay(m) self.limit = m end
-- as the game: a TrainAIController is created when none is set
function Composition:setIsAIControlled(v, customInit)
  if self.isAIControlled == v then return end
  self.isAIControlled = v
  if v and self.aiController == nil then self.aiController = TrainAIController.new(self)
  elseif not v then self.aiController = nil end
end
function Composition:getIsAIControlled() return self.isAIControlled == true end

-- the game's AI: drives at `drive` m/s; the density check and the end of the timetable as the game's
TrainAIController = {}
TrainAIController.__index = TrainAIController
function TrainAIController.new(c) return setmetatable({ trainComposition = c, currentStopIndex = -1 }, TrainAIController) end
function TrainAIController:onTimetableChanged(tt, idx, takeover)
  self.timetable, self.currentStopIndex, self.takeover = tt, idx or 1, takeover
end
function TrainAIController:update(dt)
  if self.timetable == nil then return end
  if self.timetable.runAIService and not self.timetable:shouldRunForCurrentDensity() then
    self.trainComposition:destroy(true); return
  end
  self.playerInside = self.trainComposition:isPlayerInside()
  if self.wantDestroy then self.trainComposition:destroy(true) end
  if self.finished then self:onTimetableCompleted(); return end
  if self.drive then self.trainComposition:setCurrentSpeed(self.drive) end
end
function TrainAIController:onTimetableCompleted() self.trainComposition:destroy() end
function Composition:getCurrentSpeed(abs) return abs and math.abs(self.currentSpeed) or self.currentSpeed end
function Composition:destroy() self.killPending = true end
function Composition:foreachVehicle(f) for _, v in ipairs(self.vehicles) do f(v) end end
function Composition:isPlayerInside() return true end
function readyCalls() local e = puppet().vehicles[1].events; return e and e.onAIReadyForDeparture or 0 end
EInteriorLightState = { Off = 1, Permanent = 2, Auto = 3 }
function Composition:callEvent(name) self.events[name] = (self.events[name] or 0) + 1 end
function Composition:allDoorsClosed()
  for _, v in ipairs(self.vehicles) do if v.dm.closed ~= true then return false end end
  return true
end

-- cars: a platform (side 1) is detected for them once they stand; they face the other way on it
DoorManager = {}
platformA = { platformSide = 1, vehicles = {} }
Vehicle = {}
Vehicle.__index = Vehicle
function Vehicle:callEvent(name) self.events = self.events or {}; self.events[name] = (self.events[name] or 0) + 1 end
function Vehicle:getComponent(class) if class == DoorManager then return self.dm end end
function Vehicle:getCurrentStation()
  if self.composition.currentSpeed == 0 then platformA.vehicles[self] = 2; return "Alex", platformA end
end
function Vehicle:boardPassengersVirtual(d) self.passengerCount = math.max(0, math.min(self.maxPassengerCount, self.passengerCount + d)) end
local DM = {}
DM.__index = DM
function DM:unlockDoors(side) self.unlockedSide = side; self.closed = false end
function DM:closeDoors() self.closeCalls = (self.closeCalls or 0) + 1; self.closeCount = self.closeCalls; if self.closeCalls >= 2 then self.closed = true end end
function DM:allPassengersLeave() self.allLeave = true end

-- timetables of the day as the game generated them (id with date prefix)
TT = {}
TT.__index = TT
function TT:getLatestUniqueId() return self.id end
function TT:getTimetablePIS() if self.isServiceRun then return nil end return { pisOf = self.id } end
function TT:getStopIndexPIS(i) return i end
function TT:getNumStops() return 10 end
function TT:getStop(i) return { index = i, station = { nameShort = "S" .. i } } end
function TT:getUniqueFollowupTimetable() return self.followup end
function TT:isParking() return self.parks == true end
function TT:shouldRunForCurrentDensity() return false end     -- low density: the game's AI would remove it
timetableList = {
  setmetatable({ id = "26-12-15_Zo:0450_MB:0470" }, TT),
  setmetatable({ id = "26-12-16_Zo:0450_MB:0470" }, TT),
  setmetatable({ id = "26-12-16_MB:0480_Zo:0500" }, TT),
}
function Composition:assignTimetable(tt, isClone, idx, dontInform)
  self.assignCalls = (self.assignCalls or 0) + 1
  self.unassignWarned = self.unassignWarned or (self.timetable ~= nil)
  self.timetable = tt
  self.aiController:onTimetableChanged(tt, idx)
  return tt
end
function Composition:getActiveCab() return self.activeCab end
function Composition:getCabForDirection(d) return "cab" .. d end
-- the cabs are strings here: "cab1" at the train's front, "cab-1" at its rear
function string.getCabOrientation(cab) return cab == "cab-1" and -1 or 1 end
function Composition:activateCab(c)
  self.activeCab = c; self.cabLog = (self.cabLog or "") .. "+" .. c
  self.activeDirection = (c == "cab-1") and -1 or 1     -- the cab's own direction (onCabActivated)
end
function Composition:deactivateCab(c) if self.activeCab == c then self.activeCab = nil; self.cabLog = (self.cabLog or "") .. "-" .. c end end
function Composition:getLength() return self.length end
function Composition:onPISInfoUpdated(pis, idx, suppress)
  self.pis = idx; self.pisOf = pis ~= nil and pis.pisOf or nil
  if not suppress then self.announced = (self.announced or 0) + 1; self.lastAnnounced = idx end
end
function Composition:step(dt)
  if self.killPending then return end
  if self.isAIControlled and self.aiController then self.aiController:update(dt) end
  local delta = self.currentSpeed * dt
  local m = self.limit; self.limit = nil
  if m ~= nil then
    if m == 0 then delta = 0
    elseif (delta > 0 and m > 0 and delta > m) or (delta < 0 and m < 0 and delta < m) then delta = m end
  end
  self.x = self.x + self.o * delta
end
trips = {}
g_controlCenter = {
  getTimetables = function(cc) return timetableList end,
  findTripByComposition = function(cc, c) return trips[c] end,
  spawnTrainComposition = function(cc, name, seg, dist, prefix, dontRegister, ignoreLocks)
    local c = setmetatable({ name = name, length = 60, currentSpeed = 0, activeDirection = 1, isVirtual = true, events = {},
      o = (seg == 1) and 1 or -1, x = (seg == 1) and dist or TRACK - dist, vehicles = {} }, Composition)
    for i = 1, 2 do
      table.insert(c.vehicles, setmetatable({ composition = c, isVirtual = true, maxPassengerCount = 80, passengerCount = 0,
        dm = setmetatable({ closed = true }, DM) }, Vehicle))
    end
    table.insert(compositions, c)
    return c
  end,
}
-- as the game: in direction 2 the train is built from its tail, its rear leads
g_controlCenter._spawn_spawnTrainCompositionInternal = function(cc, name, seg, dist, prefix, direction)
  if direction ~= 2 then return cc:spawnTrainComposition(name, seg, dist) end
  local s, d = RailwaySystem.flipSegment(RailwaySystem.walkOnSegment(seg, dist, -60))
  local c = cc:spawnTrainComposition(name, s, d)
  c:setActiveDirection(-1)
  return c, {}
end

-- the server's train: front s at distance d on its segment
function serverState(seg, dist, speed)
  local t = MP_World.trains[5] or { id = 5, line = "U2", composition = "Berlin_A3L92_4x", hidden = false, load = 50, doors = "closed",
    tripKey = "Zo:0450_MB:0470", tripDay = 20803, stopIndex = 2 }
  t.segment, t.distance, t.speed, t.updatedAt = seg, dist, speed, clock
  MP_World.trains[5] = t
end
function puppet() local p = MP_Puppets.puppets[5]; return p and p.composition end

-- take-over: session, messages, the sandbox's FreePlay controller and a cab
MP_Msg = { TAKEOVER_REQUEST = 50, TAKEOVER_REPLY = 51, HANDBACK = 52, TRAIN_CONTROL = 53, PLAYER_TRAIN = 54 }
MP_Session = { state = "connected", server = { playerId = 3, connection = 1 } }
sent = {}
function MP_Net:sendReliable(conn, msgType, data) table.insert(sent, { type = msgType, data = data, reliable = true }) end
function MP_Net:send(conn, msgType, data) table.insert(sent, { type = msgType, data = data }) end
function sentOf(msgType) local out = {} for _, m in ipairs(sent) do if m.type == msgType then table.insert(out, m) end end return out end
freePlay = { messages = {}, services = {} }
-- the game's text system with the sandbox's English texts the mod uses
SSB_TEXTS = {
  SSB_FreePlay_ConfirmServiceTakeover = "Do you want to take over %s?",
  SSB_FreePlay_ServiceTakenOver = "You have taken over %s.",
  SSB_FreePlay_ConfirmServiceHandover = "Do you want to hand over %s to the AI?",
  SSB_FreePlay_ServiceHandedToAI = "%s has been handed over to the AI.",
  SSB_FreePlay_NoActiveService = "You are not driving any service.",
  SSB_FreePlay_ServiceFinished = "Service completed. You can take over another service at any time.",
  SSB_FreePlay_Menu_HandOverService = "Hand Over Service",
  SSB_FreePlay_Menu_EnterCabFirst = "Please enter the cab of your train first.",
  SSB_FreePlay_TimetableAssignmentFailed = "The service couldn't be assigned to this train.",
  SSB_FreePlay_AITrainNoService = "This AI train doesn't have a service that can be taken over.",
  SSB_FreePlay_TargetTrainUnavailable = "The train is no longer available.",
}
g_l10n = { strings = {} }
function g_l10n:addText(lang, key, text) if lang == "en" then self.strings[key] = text end end
function g_l10n:get(text)
  if text:sub(1, 1) == "$" then return self.strings[text:sub(2)] or SSB_TEXTS[text:sub(2)] or text end
  return text
end
function g_l10n:format(text, ...) return string.format(self:get(text), ...) end
SSB_FreePlayController = { getServiceName = function(tt) return "U2 (" .. tt.id .. ")" end }
function freePlay:showMessage(text, ...) table.insert(self.messages, g_l10n:format(text, ...)) end
-- the sandbox's hand-over: its question, then handOverService (wrapped by the game mode)
function freePlay:handOverService(composition, timetable, stopIndex) return MP_Takeover:onGameHandOver(self, composition) end
function freePlay:promptActiveServiceHandover()
  local composition, timetable, stopIndex = self:getActiveService()
  if composition == nil then self:showMessage("$SSB_FreePlay_NoActiveService"); return end
  self:showConfirmation(g_l10n:format("$SSB_FreePlay_ConfirmServiceHandover", SSB_FreePlayController.getServiceName(timetable)),
    function() self:handOverService(composition, timetable, stopIndex) end)
end
function text(key) return g_l10n:get(key) end
function freePlay:showConfirmation(text, yes, no) self.question, self.yes, self.no = text, yes, no end
function freePlay:startService(composition, timetable, stopIndex)
  local wasAI = composition:getIsAIControlled()
  composition:setIsAIControlled(false)
  table.insert(self.services, { composition = composition, timetable = timetable, stopIndex = stopIndex, wasAI = wasAI })
  self.service = self.services[#self.services]
  trips[composition] = { destroy = function(t) t.destroyed = true; trips[composition] = nil end }   -- the game's local trip
  return true
end
function freePlay:getActiveService()
  local s = self.service
  if s == nil or s.composition:getIsAIControlled() then return nil end
  return s.composition, s.timetable, s.stopIndex
end
-- the scenario's player tasks (SSB_TaskStack)
freePlay.scenario = { tasks = { calls = {} }, startTask = function(s, task) s.currentTask = task end }
for _, name in ipairs({ "clear", "setMainVehicle", "setPreviousTimetable" }) do
  freePlay.scenario.tasks[name] = function(t, value) t.calls[name] = value or true end
end
function freePlay.scenario.tasks:generateFromTimetable(tt, count, direction, stopIndex, dontAssign)
  self.generated = { timetable = tt, count = count, stopIndex = stopIndex, dontAssign = dontAssign }
  return count > 0 and tt:getUniqueFollowupTimetable() or tt
end
function freePlay.scenario.tasks:getTask() return { timetable = self.generated.timetable, stopIndex = self.generated.stopIndex } end
function Composition:getFirstVehicle() return self.vehicles[1] end
function Composition:getVehicles() return self.vehicles end
function freePlay:_clearPlayerTasks() self.cleared = (self.cleared or 0) + 1 end
function freePlay:_clearService() self.service = nil end
function freePlay:_getDriverCab() if cab.currentUser ~= nil then return cab end end
function menuAction(title)
  for _, a in ipairs(MP_Takeover:getMenuActions(freePlay)) do if text(a.title) == title then return a end end
end
function menuTitles()
  local t = {} for _, a in ipairs(MP_Takeover:getMenuActions(freePlay)) do t[#t + 1] = text(a.title) end return table.concat(t, ",")
end
cab = { currentUser = "player" }
function cab:getVehicle() return { getTrainComposition = function() return puppet() end } end
function cab:setCurrentUser(u) self.currentUser = u end
function lastMessage() return freePlay.messages[#freePlay.messages] end
'''

# Berlin's M10 terminus (lengths from the map export; -n is segment n the other way):
#   1144 -> 1156 -> 1158 -> 1160 -> 1146        1158 is only 3 m long, with a switch at both
#           -1162 -> 1158 -> 1164 -> 1152       ends. The game's search follows the switches.
TERMINUS = r'''
plainTrack, plainMode, plainModes = RailwaySystem, CCUtils.getOperationMode, CCT_OperationMode
CCT_OperationMode = { SignalGuided = 1, Independent = 2 }
CCUtils.getOperationMode = function() return terminusMode end
local lengths = { [1144] = 75.4, [1156] = 34.5, [1158] = 3, [1160] = 29.1, [1164] = 29.3, [1146] = 53.5, [1152] = 53.1, [1162] = 34.6 }
local nexts = {}
local function join(a, b)
  for _, pair in ipairs({ { a, b }, { -b, -a } }) do
    nexts[pair[1]] = nexts[pair[1]] or {}
    table.insert(nexts[pair[1]], pair[2])
  end
end
join(1144, 1156); join(1156, 1158); join(-1162, 1158); join(1158, 1160); join(1158, 1164); join(1160, 1146); join(1164, 1152)
switches = {}
for from, to in pairs(nexts) do switches[from] = to[1] end
RailwaySystem = setmetatable({
  getSegmentLength = function(s) return lengths[math.abs(s)] end,
  getNextSegments = function(s) return nexts[s] or {} end,
  getNextSegment = function(s) return switches[s] end,
  flipSegment = function(s, d) return -s, lengths[math.abs(s)] - d end,
  walkOnSegment = function(s, d, by)
    if by < 0 then
      local a, b = RailwaySystem.walkOnSegment(-s, lengths[math.abs(s)] - d, -by)
      if a == nil then return nil end
      return RailwaySystem.flipSegment(a, b)
    end
    d = d + by
    while d > lengths[math.abs(s)] do
      if switches[s] == nil then return nil end
      s, d = switches[s], d - lengths[math.abs(s)]
    end
    return s, d
  end,
  getPathByLength = function(s, d, by)
    assert(by <= 0, "only looked for behind a train")
    local path, a, missing = { s }, -s, -by - d
    while missing > 0 and switches[a] ~= nil do
      a = switches[a]
      table.insert(path, 1, -a)
      missing = missing - lengths[math.abs(a)]
    end
    return path, math.max(-missing, 0), d, math.max(missing, 0)
  end,
  getDistanceBetweenSegments = function(a, da, b, db)
    local walked, path = -da, { a }
    if a == b then return db > da, db - da, path end
    while switches[a] ~= nil do
      walked = walked + lengths[math.abs(a)]
      a = switches[a]
      path[#path + 1] = a
      if a == b then return true, walked + db, path end
    end
    return false
  end,
  setSwitchesForPathSegments = function(path)
    switchCalls = (switchCalls or 0) + 1
    for i = 1, #path - 1 do
      for composition in pairs(g_controlCenter.trainCompositions or {}) do
        local under = composition.bodyPath ~= nil and composition:bodyPath() or {}
        for n = 1, #under - 1 do
          if switches[path[i]] ~= path[i + 1] and (under[n] == path[i] or under[n + 1] == -path[i]) then movedUnder = composition.name end
        end
      end
      switches[path[i]] = path[i + 1]
    end
    return true
  end,
}, { __index = plainTrack })

function terminus(segment, distance)
  local follower = setmetatable({ trainId = 5, direction = 1, lastSpeed = 0, places = {} }, MP_PuppetController)
  follower.getLeadingEnd = function(self, direction) if direction == 1 then return segment, distance end return -segment, 0 end
  return follower
end

-- a tram of 30 m whose bogies are 2.5 m from its ends; it moves and derails as the game's
-- (TrainComposition.updateVirtual, _moveAlongSegments)
local Tram = {}
Tram.__index = function(t, key) return Tram[key] or rawget(Composition, key) end
function Tram:getTrainFront() return RailwaySystem.walkOnSegment(self.virtualSegment, self.virtualDistance, 2.5) end
function Tram:getTrainRear()
  local segment, distance = self:getTrainFront()
  return RailwaySystem.walkOnSegment(segment, distance, -30)
end
function Tram:bodyPath()
  local segment, distance = self:getTrainFront()
  return (RailwaySystem.getPathByLength(segment, distance, -30))
end
function Tram:onDerailed(why) self.derailed = self.derailed or why end
function Tram:step(dt)
  self.aiController:update(dt)
  local delta, limit = self.currentSpeed * dt, self.limit
  self.limit = nil
  if limit ~= nil then delta = math.min(delta, limit) end
  local s, d = self.virtualSegment, self.virtualDistance + delta
  while d > lengths[math.abs(s)] do
    local to = switches[s]
    if to == nil or switches[-to] ~= -s then self:onDerailed("ran into a switch"); return end
    s, d = to, d - lengths[math.abs(s)]
  end
  self.virtualSegment, self.virtualDistance = s, d
  self.really = delta / dt
end
function tram(id, segment, distance)
  local c = setmetatable({ name = id, length = 30, virtualLength = 25, currentSpeed = 0, activeDirection = 1, isVirtual = true,
    events = {}, vehicles = {}, isAIControlled = true }, Tram)
  c.virtualSegment, c.virtualDistance = RailwaySystem.walkOnSegment(segment, distance, -2.5)
  c.aiController = MP_PuppetController.new(id, c)
  g_controlCenter.trainCompositions[c] = true
  return c
end

-- the server's tram `id` runs along `path` from `at` m, from a stand; a state every 0.2 s, here
-- `late` s after it was true. Returns the puppet, the largest gap and the lowest speed it had
-- while the server's went on.
-- Far from the player (`farAway`): a state once a second and when the train starts or stops, and the
-- game moves it only every 40th frame (ControlCenter._updateInternal: one train without bodies per frame).
function ride(id, path, at, late, seconds, delay, puppet, each)
  local total = 0
  for _, s in ipairs(path) do total = total + lengths[math.abs(s)] end
  local function place(way)
    for _, s in ipairs(path) do
      if way <= lengths[math.abs(s)] then return s, way end
      way = way - lengths[math.abs(s)]
    end
  end
  local way, speed, from, sent, under = at, 0, clock, {}, false
  local worst, slowest, nextState = 0, 99, clock
  local frames, stood = 0, true
  puppet = puppet or tram(id, place(at))
  while clock < from + seconds do
    if clock >= from + (delay or 0) then speed = math.min(speed + 0.7 / 60, 5.5) end
    if way + speed / 60 > total - 5 then speed = 0 end
    local news = farAway and stood ~= (speed < 0.05)
    stood = speed < 0.05
    if clock >= nextState or news then
      if clock >= nextState then nextState = nextState + (farAway and 1 or 0.2) end
      local s, d = place(way)
      table.insert(sent, { segment = s, distance = d, speed = speed, accel = (speed > 0 and speed < 5.5) and 0.7 or 0, validAt = clock })
    end
    while sent[1] ~= nil and clock >= sent[1].validAt + late do
      local t = MP_World.trains[id] or { id = id, doors = "closed", load = 0 }
      for key, value in pairs(table.remove(sent, 1)) do t[key] = value end
      t.updatedAt = clock
      MP_World.trains[id] = t
    end
    way = way + speed / 60
    clock = clock + 1 / 60
    frames = frames + 1
    if MP_World.trains[id] ~= nil then
      if not farAway then puppet:step(1 / 60) elseif frames % 40 == 0 then puppet:step(40 / 60) end
    end
    if each ~= nil then each(1 / 60) end
    if puppet.derailed ~= nil or puppet.aiController.needsRespawn then
      return puppet, puppet.derailed or puppet.aiController.respawnReason, 0, 0
    end
    local front, distance = puppet:getTrainFront()
    local there, thereAt = place(way)
    local ahead, metres = RailwaySystem.getDistanceBetweenSegments(front, distance, there, thereAt)
    if ahead then worst = math.max(worst, metres) end
    if speed > 1.7 then slowest = math.min(slowest, puppet.really) end
  end
  return puppet, nil, worst, slowest
end
function newDay(...)
  for from, to in pairs(nexts) do switches[from] = to[1] end
  local set = { ... }
  for n = 1, #set, 2 do switches[set[n]] = set[n + 1] end
  g_controlCenter.trainCompositions, MP_World.trains, movedUnder = {}, {}, nil
  if MP_Puppets.switches ~= nil then MP_Puppets.switches = {} end
end
function terminusBack()
  RailwaySystem, CCUtils.getOperationMode, CCT_OperationMode = plainTrack, plainMode, plainModes
  g_controlCenter.trainCompositions, MP_World.trains = nil, terminusTrains
end
terminusTrains = MP_World.trains
newDay()
'''

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


# hands the player's train to the AI at a stop: `active` direction and cab, `lies` which way round
# the train lies on the platform's track (0: not there)
CABS = r'''
occupies, plainStop, doorsShut, activeService = Composition.occupiesSection, TT.getStop, Composition.allDoorsClosed, freePlay.getActiveService
function cabs(stop, active, cab, lies)
  local c = puppet()
  MP_Takeover.driving.mode = "player"
  c.isVirtual = false          -- its driver is near: it has bodies
  c:setIsAIControlled(false)
  freePlay.getActiveService = function() return c, c.timetable, 3 end
  MP_Takeover.driving.playerStop, g_scenario.currentTask = nil, nil
  c.currentSpeed, c.activeDirection, c.activeCab = 0, active, cab
  stop.station = { nameShort = "S", getPlatform = function() return { segments = {}, sourceDistance = 0, targetDistance = 1 } end }
  Composition.occupiesSection = function() return true, lies or 1 end
  Composition.allDoorsClosed = function() return false end
  TT.getStop = function() return stop end
  MP_Takeover:letAIDrive(freePlay)
end
function cabsBack()
  Composition.occupiesSection, TT.getStop, Composition.allDoorsClosed, freePlay.getActiveService = occupies, plainStop, doorsShut, activeService
  puppet().activeDirection, puppet().activeCab, puppet().isVirtual = 1, "cab1", true
end
'''


# train 5 as another player's: two cars with a cab each, the cars and their cabs back to back
ANOTHERS = r'''
refreshed = 0
function string.updateCharacterVisibility(cab) refreshed = refreshed + 1 end
do
  local c = puppet()
  c.getVehicles = function(self) return self.vehicles end
  for i, v in ipairs(c.vehicles) do
    v.cabs = { i == 1 and "cab1" or "cab-1" }
    v.getOrientation = function() return i == 1 and 1 or -1 end
  end
end
-- what their game says (MP_Vehicle.capture); nil: nothing new
function tells(cab, trip, who)
  local entries = {}
  if cab ~= nil then table.insert(entries, { car = 1, key = "cab", num = who or 1, text = cab }) end
  if trip ~= nil then table.insert(entries, { car = 1, key = "trip", num = 0, text = trip }) end
  MP_Vehicle.receive(MP_World.trains[5], { level = 1, entries = entries }, 3)
end
function theirs()
  MP_World.trains[5].driverId = 9
  puppet().aiController.mpFrame, puppet().aiController.mpFrameDriver = 1, 9      -- both see it the same way round
end
function givenBack() MP_World.trains[5].driverId, MP_World.trains[5].vehicleMirror = nil, nil end
'''


def another_players_train(g, server, run):
    """Everything about it changes when its driver does it, whatever the server's train does."""
    print("== another player's train changes ends when they do")
    L.execute(ANOTHERS)
    first, second = "26-12-16_MB:0480_Zo:0500", "26-12-16_Zo:0450_MB:0470"
    c = g.puppet()
    x = server["x"]
    kept = L.eval("{ key = MP_World.trains[5].tripKey, doors = MP_World.trains[5].doors, stop = MP_World.trains[5].stopIndex, at = MP_World.trains[5].atStop }")
    looks = lambda: (c.activeCab, c.activeDirection)
    L.execute(f"MP_World.trains[5].tripKey, MP_World.trains[5].stopIndex, MP_World.trains[5].atStop, MP_World.trains[5].departed = 'MB:0480_Zo:0500', 9, 9, false; "
              f"MP_World.trains[5].doors = 'open'; theirs(); tells('1:kF1', '{first}')")
    run(1)
    check(looks() == ("cab1", 1) and c.aiController.hidesDriver is True and g.refreshed == 2,
          "taken over: the cab stays on, the game's driver has left it")
    c.cabLog = ""

    server["o"], server["x"] = -1, x - 60      # what an older server or mod shows, and what driving backwards starts with
    run(60)
    check(c.aiController.direction == -1 and looks() == ("cab1", 1) and c.cabLog == "",
          "the other end leads, but they are still in the old cab: it stays on, the lights stay")
    run(4, accel_to=3.0)
    check(looks() == ("cab1", -1) and abs(c.x - 60 - server["x"]) < 3, "driven backwards: the lights turn, the cab stays")
    run(8, accel_to=0.0)
    server["o"], server["x"] = 1, server["x"] + 60
    run(3)
    server["v"] = 1.0
    run(1)
    server["v"] = 0.0
    run(3)
    check(looks() == ("cab1", 1) and c.cabLog == "", "forwards again: as before, no cab was switched")

    L.execute("tells('')")
    run(1)
    check(c.activeCab is None, "they switch the cab off: off here")
    run(60)
    check(c.activeCab is None and c.cabLog == "-cab1", "and it stays off: no AI walks to the other one")
    L.execute("tells('2:kR1')")
    run(0.1)
    check(looks() == ("cab-1", -1) and c.cabLog == "-cab1+cab-1", "they switch the other one on: on at once")

    print("== and gets its next trip when they take it")
    shown = lambda: (c.timetable.id, c.pisOf, c.pis)
    before = shown()
    check(before[:2] == (first, first), f"the old trip is shown ({before})")
    calls = c.assignCalls
    L.execute("MP_World.trains[5].tripKey, MP_World.trains[5].stopIndex, MP_World.trains[5].atStop = 'Zo:0450_MB:0470', 1, 1")
    run(5)
    check(shown() == before and c.assignCalls == calls and L.eval("puppet().aiController.currentStopIndex") == 9,
          "the server's next trip has begun, theirs hasn't: sign, service and stop stay")
    L.execute(f"tells(nil, '{second}')")
    run(0.5)
    check(shown() == (second, second, 1) and c.assignCalls == calls + 1, "they take the next service: now the sign changes")
    L.execute(f"tells(nil, '{first}')")
    run(0.5)
    L.execute("MP_World.trains[5].stopIndex, MP_World.trains[5].atStop = 7, 7")
    run(0.5)
    check(shown() == (first, first, 1) and L.eval("puppet().aiController.currentStopIndex") == 1,
          "taken before the server's begins: at its first stop, whatever stop the server's train is at")
    calls = c.assignCalls
    L.execute("MP_World.trains[5].tripKey, MP_World.trains[5].stopIndex, MP_World.trains[5].atStop = 'MB:0480_Zo:0500', 2, 2")
    run(0.5)
    check(shown() == (first, first, 2) and c.assignCalls == calls, "the server's follows: its stops count again, nothing is assigned twice")
    L.execute("tells(nil, '')")
    run(0.5)
    check(shown() == (first, first, 2) and c.assignCalls == calls, "no service for a moment: the last one stays")
    L.execute("tells(nil, 'unknown here'); MP_World.trains[5].tripKey, MP_World.trains[5].stopIndex, MP_World.trains[5].atStop = 'Zo:0450_MB:0470', 1, 1")
    run(0.5)
    check(shown() == (second, second, 1), "one that isn't known here: the server's")
    L.execute("MP_World.trains[5].vehicleMirror = nil; MP_World.trains[5].tripKey = 'MB:0480_Zo:0500'")
    run(0.5)
    check(shown()[0] == first and c.activeCab == "cab-1", "a mod that doesn't say: the server's, as before")

    print("== their local AI, and the AI after them")
    L.execute(f"tells('2:kR1', '{first}', 2)")
    run(0.5)
    check(c.aiController.hidesDriver is False, "their local AI drives: it sits in the cab in use")
    c.cabLog = ""
    server["o"], server["x"] = -1, server["x"] - 60
    run(2)
    L.execute("givenBack()")
    run(3)
    check(looks() == ("cab-1", -1) and c.cabLog == "", "given back in the right cab: nothing is switched")
    L.execute(f"theirs(); tells('', '{first}')")
    run(1)
    L.execute("givenBack()")
    run(0.5)
    check(c.activeCab is None and c.aiController.hidesDriver is False, "given back with the cab off")
    run(1)
    check(looks() == ("cab-1", -1), "the AI's driver switches the one in front on")
    server["o"], server["x"] = 1, server["x"] + 60
    L.execute(f"theirs(); tells('2:kR1', '{first}')")
    run(2)
    check(looks() == ("cab-1", -1), "given back while the cab behind is on:")
    L.execute("givenBack()")
    run(2)
    check(looks() == ("cab1", 1), "the AI's driver switches it off and the one in front on")
    L.execute("theirs(); tells('')")
    run(1)
    L.execute("givenBack()")
    run(0.2)
    server["o"], server["x"] = -1, server["x"] - 60
    run(10)
    check(c.activeCab is None, "the server sends its driver to the other end at once: they walk")
    run(40)
    check(looks() == ("cab-1", -1), "and switch that one on")
    server["o"], server["x"] = 1, server["x"] + 60
    run(50)
    check(looks() == ("cab1", 1), "an AI train changes ends as before")
    L.globals().kept = kept
    L.execute("""for _, v in ipairs(puppet().vehicles) do v.cabs, v.getOrientation = nil, nil end
      puppet().getVehicles, string.updateCharacterVisibility = nil, nil
      MP_World.trains[5].tripKey, MP_World.trains[5].doors, MP_World.trains[5].stopIndex, MP_World.trains[5].atStop = kept.key, kept.doors, kept.stop, kept.at""")
    run(8)


def main():
    global L
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(STUBS)
    for script in ("MP_Texts.lua", "MP_Dlc.lua", "MP_Doors.lua", "MP_Identity.lua", "MP_Puppets.lua", "MP_Vehicle.lua", "MP_Use.lua"):
        with open(os.path.join(LUA_DIR, script), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
    L.execute("MP_Texts.install()")
    g = L.globals()
    dt, state_every = 1 / 60, 12        # 60 fps, server states at 5 Hz

    # the server's train in segment-1 coordinates: x_front, facing +1 or -1
    server = {"x": 100.0, "o": 1, "v": 0.0}

    def send():
        if server.get("gone"):
            return
        if server["o"] == 1:
            g.serverState(1, server["x"], server["v"])
        else:
            g.serverState(2, 2000 - server["x"], server["v"])

    frame = [0]
    accel = {"max": 0.0, "min": 0.0, "v": None}

    def run(seconds, accel_to=None):
        for _ in range(int(seconds / dt)):
            frame[0] += 1
            g.clock = g.clock + dt
            if accel_to is not None:
                server["v"] = min(accel_to, server["v"] + 0.7 * dt) if accel_to > server["v"] else \
                    max(accel_to, server["v"] - 0.8 * dt)
            server["x"] += server["o"] * server["v"] * dt
            if frame[0] % state_every == 0:
                send()
            L.execute("MP_Puppets:updateNoPause(%f)" % dt)
            c = g.puppet()
            if c is not None:
                c.step(c, dt)
                v = abs(c.currentSpeed)
                if accel["v"] is not None and not (v == 0 and accel["v"] < 0.3):    # final standstill snap
                    a = (v - accel["v"]) / dt
                    accel["max"], accel["min"] = max(accel["max"], a), min(accel["min"], a)
                    if a < -5 and os.environ.get("DBG"): print("   jump", accel["v"], "->", v, "gap", server["x"] - c.x, "srv v", server["v"])
                accel["v"] = v

    print("== spawn at the server's position")
    send()
    run(0.5)
    c = g.puppet()
    check(c is not None and abs(c.x - 100) < 0.01 and c.o == 1, "puppet spawned at the server's front, same heading")

    check(L.eval("puppet().timetable") is not None and L.eval("puppet().timetable.id") == "26-12-16_Zo:0450_MB:0470",
          "trip assigned: the game's timetable of the server's day")
    check(L.eval("puppet().pis") == 2 and L.eval("puppet().activeCab") == "cab1", "displays at stop 2, cab active")
    check(L.eval("puppet().announced") is None, "no announcement when a train appears")

    print("== follow while the server drives")
    worst_ahead, worst_behind = 0.0, 0.0
    for _ in range(40):
        run(0.5, accel_to=16.0)
        c = g.puppet()
        diff = c.x - server["x"]
        worst_ahead, worst_behind = max(worst_ahead, diff), min(worst_behind, diff)
    print(f"   server at {server['x']:.1f} m, puppet {c.x:.1f} m, speed {c.currentSpeed:.1f} m/s")
    check(abs(c.x - server["x"]) < 3.0, "follows within 3 m at speed")
    check(worst_ahead < 0.5, f"never ahead of the server's position by more than 0.5 m ({worst_ahead:.2f})")
    check(accel["max"] <= 1.01 and accel["min"] >= -1.31,
          f"smooth: acceleration {accel['max']:.2f}, braking {-accel['min']:.2f} m/s2 at most")
    la = L.eval("puppet().aiController.lastAcceleration")
    check(0.4 < la < 1.0, f"engine sound: smoothed acceleration {la:.2f} while speeding up")

    print("== stop")
    run(30, accel_to=0.0)
    run(5)
    c = g.puppet()
    check(server["v"] == 0 and abs(c.x - server["x"]) < 0.5 and c.currentSpeed == 0, "stops at the server's stop point")
    check(accel["min"] >= -1.31, f"braked smoothly ({-accel['min']:.2f} m/s2 at most)")

    print("== the server's last centimetres: 0.2 m/s, then it stands at once")
    worst = 0.0
    for extra in (0.0, 0.05, 0.1, 0.15):      # wherever between two reports it stops
        server["v"] = 0.2
        run(6 + extra)
        server["v"] = 0.0
        run(4)
        worst = max(worst, g.puppet().x - server["x"])
    check(worst < 0.03, f"the puppet does not come to rest past it ({worst:+.2f} m)")

    print("== doors at the stop")
    check(L.eval("puppet().vehicles[1].passengerCount") == 40, "load at spawn: 50 % of 80 seats")
    L.execute('MP_World.trains[5].doors = "open"; MP_World.trains[5].load = 25; MP_World.trains[5].stopIndex = 2; MP_World.trains[5].atStop = 2')
    run(1)
    c = g.puppet()
    check(L.eval("puppet().vehicles[1].dm.unlockedSide") == -1 and L.eval("puppet().vehicles[2].dm.unlockedSide") == -1,
          "doors unlocked on the platform side (car faces the other way: -1)")
    check(g.MP_Puppets.stats.doorsOpened == 1, "doors opened once")
    check(L.eval("puppet().pis") == 2 and L.eval("puppet().announced") is None, "arriving at stop 2: displays unchanged, nothing announced")
    L.execute('MP_World.trains[5].doors = "closing"; MP_World.trains[5].load = 70')
    run(1.0)
    check(L.eval("puppet().events.onAIDoorsClosingSoon") == 1 and L.eval("puppet().vehicles[1].dm.closeCalls") is None,
          "closing warning first, doors still open")
    x_before = g.puppet().x
    L.execute('MP_World.trains[5].doors = "open"')      # the server opens again before they were shut
    run(1.0)
    check(L.eval("puppet().vehicles[1].dm.closed") is False and L.eval("puppet().aiController.doorPhase") == "open",
          "opened again while closing: doors open")
    L.execute('MP_World.trains[5].doors = "closing"; for _, v in ipairs(puppet().vehicles) do v.dm.closeCalls = 0 end')
    run(1.0)
    server["v"] = 3.0          # the server already moves; the puppet holds until the doors are shut
    run(1.5)
    check(abs(g.puppet().x - x_before) < 0.01 and (L.eval("puppet().vehicles[1].dm.closeCalls") or 0) >= 1,
          "holds while the doors close")
    run(3)
    check(L.eval("puppet().vehicles[1].dm.closed") is True and g.puppet().x > x_before + 1, "doors shut, then drives on")
    check(L.eval("readyCalls()") == 1, "and the cars were told once that it leaves (HK: brake release sound)")
    check(L.eval("puppet().vehicles[1].passengerCount") == 56, "load after departure: 70 % of 80 seats")
    check(L.eval("puppet().pis") == 2 and L.eval("puppet().announced") is None, "displays still at stop 2 right after departure")
    run(8)
    check(L.eval("puppet().pis") == 3 and L.eval("puppet().announced") == 1 and L.eval("puppet().lastAnnounced") == 3,
          "30 m after departure: displays and announcement of stop 3, once")
    run(5)
    check(L.eval("puppet().announced") == 1, "no repeated announcement")
    L.execute('MP_World.trains[5].tripKey = "MB:0480_Zo:0500"; MP_World.trains[5].stopIndex = 1; MP_World.trains[5].atStop = 1')
    run(0.5)
    check(L.eval("puppet().timetable.id") == "26-12-16_MB:0480_Zo:0500" and L.eval("puppet().pis") == 1
          and L.eval("puppet().assignCalls") == 2 and not L.eval("puppet().unassignWarned"),
          "next trip assigned (without telling the ControlCenter), displays at its first stop")
    check(L.eval("puppet().announced") == 1, "new trip: not announced")
    L.execute('MP_World.trains[5].tripKey = "Xx:0001_Yy:0002"')
    run(0.5)
    check(g.MP_Puppets.stats.tripsMissing == 1 and L.eval("puppet().timetable.id") == "26-12-16_MB:0480_Zo:0500",
          "unknown trip: counted, the last timetable stays")
    L.execute('MP_World.trains[5].tripKey = "MB:0480_Zo:0500"')
    L.execute('MP_World.trains[5].doors = "closed"')
    run(20, accel_to=0.0)
    run(5)

    print("== the next trip starts while the doors are open, then the train changes ends")
    L.execute('MP_World.trains[5].doors = "open"; MP_World.trains[5].load = 0; puppet().aiController.trip = "old"')
    L.execute('puppet().aiController.doorPhase = "open"; for _, v in ipairs(puppet().vehicles) do v.dm.unlockedSide = nil; v.dm.allLeave = nil end')
    run(1)
    check(L.eval("puppet().aiController.newTripAt") is not None and L.eval("puppet().vehicles[1].dm.unlockedSide") is None,
          "new trip noted, not announced at once")

    print("== reversal: the server's front is now the other end")
    rear = server["x"] - 60
    server.update({"x": rear, "o": -1, "v": 0.0})
    send()
    run(2)
    c = g.puppet()
    check(L.eval("puppet().aiController.direction") == -1 and g.MP_Puppets.stats.reversed == 1, "puppet drives the other way")
    check(c.activeDirection == 1, "the train looks the old way until the driver is there (lights of some trains follow it)")
    check(c.activeCab is None and c.cabLog.endswith("-cab1"), "the cab in front is switched off (driver leaves it)")
    check(L.eval("puppet().aiController.currentStopIndex") is not None and L.eval("puppet().aiController.timetable") is not None,
          "controller has timetable and current stop like the game's AI (announcements)")
    run(30)
    c = g.puppet()
    check(c.activeCab is None and c.activeDirection == 1, "the driver is still walking through the train (60 m at 5 km/h)")
    L.execute("puppet().aiController:onTimetableChanged(puppet().timetable, 1)")
    check(g.puppet().activeCab is None, "a trip that comes meanwhile switches no cab on")
    check(L.eval("puppet().vehicles[1].dm.unlockedSide") is None, "no announcement of the new trip before a cab is in use")
    run(15)
    c = g.puppet()
    check(L.eval("puppet().vehicles[1].dm.unlockedSide") == -1 and L.eval("puppet().vehicles[1].dm.allLeave") is None,
          "doors released again from the new cab (announces the new direction), nobody has to leave")
    L.execute('MP_World.trains[5].doors = "closed"; puppet().aiController.doorPhase = "closed"')
    check(c.activeCab == "cab-1" and c.activeDirection == -1, f"then the cab at the other end is switched on ({c.cabLog})")
    run(20, accel_to=8.0)
    c = g.puppet()
    check(abs((c.x - 60) - server["x"]) < 3.0, f"rear end follows the server ({c.x - 60:.1f} vs {server['x']:.1f})")
    check(g.MP_Puppets.stats.respawned == 0, "no respawn needed")

    print("== changing ends: turning back on the way, a fast stop, a player's train, a take-over meanwhile")
    walk = L.eval('''function(direction, prepare, byPlayer)
      local c = puppet()
      local ctl = MP_PuppetController.new(5, c)
      c.aiController, c.activeCab, c.cabLog = ctl, "cab" .. c.activeDirection, ""
      if prepare then prepare(ctl) end
      ctl:changeEnds(direction, byPlayer)
      return ctl
    end''')
    old = L.eval("{ c = puppet().aiController, d = puppet().activeDirection, cab = puppet().activeCab, log = puppet().cabLog, r = MP_Puppets.stats.reversed }")
    ctl = walk(1, None, False)
    first = ctl.cabChangeAt
    ctl.changeEnds(ctl, -1, False)
    check(ctl.direction == -1 and ctl.cabChangeAt is not None and ctl.cabChangeAt >= first and c.activeDirection == -1,
          "turned back on the way: the driver walks back")
    L.globals().clock += 100
    ctl.updateCab(ctl, 0)
    check(c.activeCab == "cab-1" and c.activeDirection == -1 and ctl.cabChangeAt is None, "and switches the first cab on again")
    ctl = walk(1, L.eval("function(ctl) ctl.currentStop = { fastTurnAround = true } end"), False)
    check(abs(ctl.cabChangeAt - L.globals().clock - 3) < 1e-6, "fastTurnAround: 3 s at most, as the game's AI")
    c.activeDirection = -1
    ctl = walk(1, None, True)
    ctl.updateCab(ctl, 0)
    check(c.activeCab == "cab1" and c.activeDirection == 1, "another player's train: the cab they switched on, at once")
    ctl = walk(-1, None, False)
    puppet = L.eval("MP_Puppets.puppets[5]")
    before = puppet.controller
    puppet.controller = ctl
    handlers = L.eval("{ puppet().onPassedStopSignal, puppet().onIllegalTurnaroundDetected, puppet().onCollided, puppet().onDerailed }")
    g.MP_Puppets.release(g.MP_Puppets, 5)
    check(c.activeDirection == -1, "taken over while the driver walks: the train looks the way it leads")
    puppet.driven, puppet.controller = False, before
    c.onPassedStopSignal, c.onIllegalTurnaroundDetected, c.onCollided, c.onDerailed = handlers[1], handlers[2], handlers[3], handlers[4]
    c.aiController, c.activeDirection, c.activeCab, c.cabLog, g.MP_Puppets.stats.reversed = old.c, old.d, old.cab, old.log, old.r

    print("== a train that appeared in platform direction 2: its rear leads, as in the game")
    L.execute("MP_World.trains[5].rearLeads = true")
    server.update({"x": 1400.0, "o": 1, "v": 0.0})
    send()
    run(2)
    c = g.puppet()
    reversed_before = g.MP_Puppets.stats.reversed
    check(c.o == -1 and c.activeDirection == -1 and abs(c.x + 60 - 1400) < 0.5,
          "created the other way round, its rear at the server's front")
    check(L.eval("puppet().aiController.direction") == -1, "the controller drives it rear first")
    run(10, accel_to=8.0)
    check(abs(c.x + 60 - server["x"]) < 3 and c.o == -1, "follows the server")
    check(g.MP_Puppets.stats.reversed == reversed_before, "without changing ends")
    run(20, accel_to=0.0)
    L.execute("MP_World.trains[5].rearLeads = false; MP_Puppets.stats.respawned = 0")

    print("== jump: the server's train is far away")
    server.update({"x": 300.0, "o": 1, "v": 0.0})
    send()
    run(2)
    c = g.puppet()
    check(g.MP_Puppets.stats.respawned == 1 and c is not None and abs(c.x - 300) < 0.01, "respawned at the new position")

    print("== a train standing exactly where the server has it")
    respawns = g.MP_Puppets.stats.respawned
    server["x"] = g.puppet().x
    for _ in range(5):
        run(1)
        g.puppet().x = server["x"]
    check(g.MP_Puppets.stats.respawned == respawns, "stays, no respawn")

    print("== a switch on a track without signals (M10 terminus): nobody but the client sets it")
    L.execute(TERMINUS)
    look = "follower = terminus(1156, 30); follower:lookUp({ segment = %d, distance = 5 }); if follower.clearWay then follower:clearWay() end"
    for mode, found in ((2, True), (1, False)):
        g.terminusMode = mode
        L.execute("newDay(1158, 1164); " + look % 1160)
        gap, respawn, switch = L.eval("follower.gap"), L.eval("follower.needsRespawn"), L.eval("switches[1158]")
        if found:
            check(not respawn and abs(gap - (4.5 + 3 + 5)) < 1e-6 and switch == 1160, f"follows the server's train over it ({gap:.1f} m, switch to {switch})")
        else:
            check(respawn is True and switch == 1164, "on a track with signals the switch stays as the server's routes set it")
    g.terminusMode = 2
    L.execute("newDay(1158, 1160, -1158, 1162); " + look % 1164)
    check(not L.eval("follower.needsRespawn") and L.eval("switches[1158]") == 1164 and L.eval("switches[-1158]") == -1156,
          "the other way round too, both ways")
    L.execute("""newDay(1158, 1164); placed = nil
      spawner = { _spawn_spawnTrainCompositionInternal = function(cc, name, segment, distance) placed = switches[1158]; return {} end }
      appearing = { rearLeads = true, segment = 1160, distance = 10, length = 30 }
      MP_Puppets.create(spawner, appearing, "M10")""")
    check(g.placed == 1160, f"a train that appears on it gets the switch to its front first ({g.placed})")
    L.execute("""newDay(1158, 1164); tram(8, 1164, 10); placed = nil; created = MP_Puppets.create(spawner, appearing, "M10")""")
    check(g.created is None and g.placed is None and g.movedUnder is None, "not while another one stands on the switch: it appears later")

    print("== the server's tram goes over the 3 m between two switches")
    ways = (("to /5, switch set to /4", "{ 1156, 1158, 1160, 1146 }", "1158, 1164"), ("to /4, switch set to /5", "{ 1156, 1158, 1164, 1152 }", "1158, 1160"),
            ("out of /5, switch set to the siding", "{ -1160, -1158, -1156, -1144 }", "-1158, 1162"),
            ("switch behind it set for the other track", "{ 1156, 1158, 1160, 1146 }", "-1158, 1162"),
            ("all switches set for it", "{ 1156, 1158, 1160, 1146 }", ""))
    for text, path, switches in ways:
        for late in (0.0, 0.05, 0.15, 0.25):
            first = 28.0 if path.startswith("{ -1160") else 34.1
            L.execute(f"newDay({switches}); it, wrong, worst, slowest = ride(5, {path}, {first}, {late}, 14)")
            check(g.wrong is None and g.movedUnder is None and g.worst < 3.0 and g.slowest > 1.0,
                  f"{text}, states {late * 1000:.0f} ms late: " + (str(g.wrong) if g.wrong else f"at most {g.worst:.1f} m behind, never slower than {g.slowest:.1f} m/s"))
    for text, path, switches in ways:
        for late in (0.05, 0.25):
            first = 28.0 if path.startswith("{ -1160") else 34.1
            L.execute(f"newDay({switches}); farAway = true; it, wrong, worst, slowest = ride(5, {path}, {first}, {late}, 30); farAway = false")
            L.execute("local t = MP_World.trains[5]; local s, d = it:getTrainFront(); local ok, m = RailwaySystem.getDistanceBetweenSegments(s, d, t.segment, t.distance); left = (s == t.segment and math.abs(t.distance - d)) or (ok and m) or 999")
            check(g.wrong is None and g.movedUnder is None and g.worst < 7.0 and g.left < 2.0,
                  f"far away, {text}, states {late * 1000:.0f} ms late: " + (str(g.wrong) if g.wrong else f"at most {g.worst:.1f} m behind, there in the end ({g.left:.2f} m)"))
    L.execute("""newDay(1158, 1164)
      MP_World.trains[9] = { id = 9, doors = "closed", load = 0, segment = 1164, distance = 10, speed = 0, updatedAt = clock, validAt = clock }
      other = tram(9, 1164, 10); gone = 0
      waits, seen = nil, false
      it, wrong, worst, slowest = ride(5, { 1156, 1158, 1160, 1146 }, 1, 0.05, 25, 0, nil, function(dt)
        MP_World.trains[9].updatedAt = clock
        if it5 == nil then for c in pairs(g_controlCenter.trainCompositions) do if c.name == 5 then it5 = c end end end
        if clock - (started or clock) > 10 then
          if g_controlCenter.trainCompositions[other] ~= nil then waits = it5:getTrainFront(); g_controlCenter.trainCompositions[other] = nil end
        end
        started = started or clock
      end)
      at = it:getTrainFront()""")
    check(g.wrong is None and g.movedUnder is None and g.waits in (1156, 1158), f"a tram still standing on the switch: ours waits before it ({g.waits}, {g.wrong or g.movedUnder})")
    check(g["at"] in (1160, 1146), f"and goes on once it is gone ({g['at']})")
    L.execute("""newDay(1158, 1164)
      local a, b = terminus(1156, 34), terminus(-1162, 34)
      a.trainId, b.trainId = 5, 6
      a:lookUp({ segment = 1160, distance = 5 }); b:lookUp({ segment = 1164, distance = 5 })
      if a.clearWay then heldA, heldB = a:clearWay(), b:clearWay(); a:clearWay() end
      kept = switches[1158] == 1160 and switches[-1158] == -1156
      clock = clock + 1
      if a.clearWay then laterB = b:clearWay() end
      later = switches[1158] == 1164 and switches[-1158] == 1162""")
    check(g.heldA is None and g.heldB is not None and g.kept, "two on their way to the same switch: it stays with the first")
    check(g.laterB is None and g.later, "then it is the other one's")
    L.execute("""newDay()
      local a, b = terminus(1156, 34), terminus(1156, 20)
      a.trainId, b.trainId = 5, 6
      a:lookUp({ segment = 1160, distance = 5 }); b:lookUp({ segment = 1160, distance = 5 })
      if a.clearWay then a:clearWay(); heldB = b:clearWay() end""")
    check(g.heldB is None, "not kept from one that goes the same way")
    L.execute("""newDay()
      local waiting, passing = terminus(1156, 34), terminus(-1162, 34)
      waiting.trainId, passing.trainId = 5, 6
      waiting:lookUp({ segment = 1156, distance = 34.1 }); passing:lookUp({ segment = 1160, distance = 5 })
      if waiting.clearWay then
        heldA = waiting:clearWay(); heldB = passing:clearWay()
        heldA, unknownA = waiting:clearWay()
      end
      kept = switches[-1158] == 1162""")
    check(g.heldB is None and g.kept, "nor by one whose server's train still stands before it")
    check(g.heldA is None and g.unknownA is not None and g.unknownA < 1, "which does not go over it either")
    L.execute("terminusBack()")

    print("== the game's speed limits cap the puppet")
    L.execute("puppet().speedLimits = { [1] = 999, [5] = 1.8, [6] = 0 }")    # 1.8 km/h; 999 and 0 don't count
    top = 0.0
    for _ in range(160):
        run(0.1, accel_to=5.0)
        top = max(top, abs(g.puppet().currentSpeed))
    check(top <= 0.5 + 1e-6, f"never faster than the game allows ({top * 3.6:.2f} km/h)")
    check(any("allows 2 km/h here, the server drives" in v for v in g.logs.values()), "the mismatch is logged")
    check(any("last signal nil" in v for v in g.logs.values()), "with the limits it is about")
    L.execute("SpeedLimitType = { Signal = 1, TrackElement = 5 }; puppet().speedLimits = { [1] = 40, [5] = 20 }; ctl = MP_Puppets.puppets[5].controller")
    check(abs(L.eval("ctl:getLocalSpeedLimit()") * 3.6 - 40) < 0.01, "without bodies: the track's limit is out of date, only the others count")
    L.execute("puppet().isVirtual = false")
    check(abs(L.eval("ctl:getLocalSpeedLimit()") * 3.6 - 20) < 0.01, "with bodies: the track's limit counts")
    L.execute("puppet().isVirtual = true; SpeedLimitType = nil")
    L.execute("puppet().speedLimits = nil")
    server["x"], server["v"] = g.puppet().x, 0.0
    respawns = g.MP_Puppets.stats.respawned
    run(3)
    check(g.MP_Puppets.stats.respawned == respawns, "caught up without a respawn")

    print("== take-over")
    for script in ("MP_Takeover.lua", "MP_Debriefing.lua"):
        with open(os.path.join(LUA_DIR, script), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
    send()
    run(0.5)
    L.execute('MP_World.trains[5].doors = "closed"; MP_World.trains[5].service = "U2 07:21 MB->Zo"')
    check(L.eval("puppet().aiController:allowUserInteractions()") is False, "moving or doors closed: no way into the cab")
    L.execute('MP_Takeover:prompt(freePlay, cab)')
    check("open doors" in L.eval("lastMessage()") and L.eval("cab.currentUser") is None, "asked anyway: refused, out of the seat")
    L.execute('MP_World.trains[5].doors = "open"')
    check(L.eval("puppet().aiController:allowUserInteractions()") is True, "at the platform with open doors: cab may be entered")
    L.execute('cab.currentUser = "player"; MP_Takeover:prompt(freePlay, cab)')
    check(L.eval("freePlay.question") == "Do you want to take over U2 (26-12-16_MB:0480_Zo:0500)?",
          "the sandbox's question, with its name of the service")
    L.execute("freePlay.yes()")
    req = L.eval("sentOf(MP_Msg.TAKEOVER_REQUEST)")
    check(len(req) == 1 and req[1].data.trainId == 5 and req[1].reliable, "request sent to the server")
    L.execute('MP_Takeover:onReply({ trainId = 5, ok = 0, reason = "already driven by another player" })')
    check("already driven" in L.eval("lastMessage()") and L.eval("cab.currentUser") is None and L.eval("#freePlay.services") == 0,
          "denied: message, out of the seat, nothing taken over")
    L.execute('cab.currentUser = "player"; MP_Takeover:prompt(freePlay, cab); freePlay.yes()')
    L.execute('MP_Takeover:onReply({ trainId = 5, ok = 1, reason = "" })')
    stop = max(L.eval("MP_World.trains[5].stopIndex") or 1, 1)
    check(L.eval("MP_Takeover.getMode()") == "player" and L.eval("puppet().aiController") is None and L.eval("#freePlay.services") == 1
          and L.eval("freePlay.services[1].timetable.id") == "26-12-16_MB:0480_Zo:0500"
          and L.eval("freePlay.services[1].stopIndex") == stop and L.eval("freePlay.services[1].wasAI") is False,
          "granted: the player drives at once, from the stop it stands at, AI already off (the cab stays on)")
    check(L.eval("lastMessage()") == "You have taken over U2 (26-12-16_MB:0480_Zo:0500).", "and is told so, in the sandbox's words")
    L.execute("puppet():onPassedStopSignal('S1'); passed = puppet().passedRed; MP_Takeover.putBack = nil")
    check(L.eval("passed") == "S1" and L.eval("MP_Puppets.puppets[5].driven") is True,
          "the puppet lets go; the game's handlers for a player train apply")
    check(L.eval("MP_Takeover.isDriving(5)") is True and L.eval("MP_Takeover.canTakeOver(5)") is False, "the train is ours")
    L.execute('MP_World.trains[5].driverId = 3')

    print("== let the AI drive")
    L.execute("sent = {}; handled = MP_Takeover:onGameHandOver(freePlay, puppet())")
    check(L.eval("handled") is True and L.eval("MP_Takeover.getMode()") == "ai" and len(L.eval("sentOf(MP_Msg.HANDBACK)")) == 0
          and L.eval("getmetatable(puppet().aiController) == TrainAIController")
          and L.eval("puppet().aiController.timetable.id") == "26-12-16_MB:0480_Zo:0500" and L.eval("puppet().aiController.currentStopIndex") == stop,
          "the game's hand-over to the AI: the local AI drives on, the train stays ours")
    check(L.eval("trips[puppet()]") is None and L.eval("freePlay.service") is None, "player tasks and the local trip are gone")

    print("== the local AI may not remove the train")
    L.execute("puppet().aiController.timetable.runAIService = true")
    c = g.puppet()
    c.step(c, dt)
    check(not c.killPending, "traffic density: the server runs it, the game's AI keeps it")
    L.execute("puppet().aiController.wantDestroy = true")
    c.step(c, dt)
    L.execute("puppet().aiController.wantDestroy = nil")
    check(not c.killPending and any("kept, the server owns it" in v for v in g.logs.values()), "removing it from the AI's update is refused and logged")
    L.execute("puppet():destroy()")
    check(c.killPending is True, "others may still remove it")
    c.killPending = None

    L.execute("sent = {}")
    x0 = g.puppet().x
    respawned0 = g.MP_Puppets.stats.respawned
    server["gone"] = True              # the server now follows the player: no states needed here
    L.execute("puppet().aiController.drive = 5.0")
    for _ in range(int(2 / dt)):
        g.clock = g.clock + dt
        c = g.puppet()
        L.execute("MP_Puppets:updateNoPause(%f); MP_Takeover:updateNoPause(%f)" % (dt, dt))
        c.step(c, dt)
    reports = L.eval("sentOf(MP_Msg.PLAYER_TRAIN)")
    n = len(reports)
    first, last_ = reports[1].data, reports[n].data
    check(38 <= n <= 42, f"position reported 20 times a second ({n} in 2 s)")
    check(last_.segment == 1 and abs(last_.distance - g.puppet().x) < 0.6 and abs(last_.speed - 5.0) < 0.01
          and last_.distance > first.distance + 8, "reports: front, speed, moving on")
    check(g.puppet() is not None and abs(g.puppet().x - (x0 + 10)) < 0.2 and g.MP_Puppets.stats.respawned == respawned0,
          "the local AI drives it, no puppet logic in the way")

    print("== take control")
    check(L.eval("menuTitles()") == "Take Control,Release Train", "menu: Take Control, Release Train")
    check(L.eval("menuAction('Take Control').isAvailable") is False and "stands" in L.eval("text(menuAction('Take Control').unavailableText)"),
          "not while moving")
    L.execute("puppet().aiController.drive = nil; puppet().currentSpeed = 0")
    L.execute('cab.currentUser = nil')
    check(L.eval("menuAction('Take Control').isAvailable") is False
          and L.eval("text(menuAction('Take Control').unavailableText)") == "Please enter the cab of your train first.",
          "not from outside the cab (the sandbox's text)")
    L.execute('cab.currentUser = "player"; freePlay.question = nil; MP_Takeover:prompt(freePlay, cab)')
    check(L.eval("freePlay.question") == "Do you want to take over U2 (26-12-16_MB:0480_Zo:0500)?",
          "sitting down in the cab asks as the sandbox does for an AI train")
    L.execute("puppet().aiController.currentStopIndex = 4; freePlay.yes()")
    check(L.eval("#freePlay.services") == 2 and L.eval("freePlay.services[2].stopIndex") == 4
          and L.eval("freePlay.services[2].timetable.id") == "26-12-16_MB:0480_Zo:0500" and L.eval("freePlay.services[2].wasAI") is False,
          "the game's take-over from the AI's stop, AI already off (the cab stays on)")
    check(L.eval("MP_Takeover.getMode()") == "player" and L.eval("puppet().aiController") is None
          and L.eval("lastMessage()") == "You have taken over U2 (26-12-16_MB:0480_Zo:0500).", "the player drives")
    check(L.eval("menuTitles()") == "Hand Over Service,Release Train", "menu: the sandbox's Hand Over Service, Release Train")

    print("== hand over and take control again")
    L.execute("menuAction('Hand Over Service').run(freePlay)")
    check(L.eval("freePlay.question") == "Do you want to hand over U2 (26-12-16_MB:0480_Zo:0500) to the AI?", "the sandbox's question")
    L.execute("freePlay.yes()")
    check(L.eval("MP_Takeover.getMode()") == "ai" and L.eval("lastMessage()") == "U2 (26-12-16_MB:0480_Zo:0500) has been handed over to the AI.",
          "the AI drives again, the sandbox's message")

    print("== the player drove on some stops, then lets the AI drive")
    L.execute("MP_Takeover:prompt(freePlay, cab); freePlay.yes()")
    # the game's getActiveService stays at the stop of the take-over; the tasks move on
    L.execute("g_scenario.currentTask = { timetable = puppet().timetable, stopIndex = 6 }; MP_Takeover:updateNoPause(0.02)")
    L.execute("g_scenario.currentTask = {}; MP_Takeover:updateNoPause(0.02)")            # a task without a stop (cab, login)
    check(L.eval("select(3, freePlay:getActiveService())") == 4 and L.eval("MP_Takeover.driving.playerStop") == 6, "the player's stop comes from the tasks")
    L.execute("menuAction('Hand Over Service').run(freePlay); freePlay.yes()")
    check(L.eval("MP_Takeover.getMode()") == "ai" and L.eval("puppet().aiController.currentStopIndex") == 6, "the AI goes on from there")

    print("== the player finishes the service")
    L.execute("MP_Takeover:prompt(freePlay, cab); freePlay.yes(); sent = {}")
    run(0.5)
    L.execute("MP_Takeover:updateNoPause(0.02)")
    check(L.eval("MP_Takeover.getMode()") == "player" and len(L.eval("sentOf(MP_Msg.HANDBACK)")) == 0, "not before the end")
    L.execute("freePlay:_clearService(); MP_Takeover:updateNoPause(0.02)")
    check(L.eval("MP_Takeover.driving") is None and len(L.eval("sentOf(MP_Msg.HANDBACK)")) == 1
          and L.eval("getmetatable(puppet().aiController) == MP_PuppetController"), "the server takes the train back")
    L.execute("g_scenario.currentTask = nil; MP_World.trains[5].doors = 'open'; MP_World.trains[5].driverId = nil; "
              "MP_Takeover:prompt(freePlay, cab); freePlay.yes(); MP_Takeover:onReply({ trainId = 5, ok = 1 })")
    check(L.eval("MP_Takeover.getMode()") == "player", "and can be taken over again")

    print("== release")
    server["gone"] = False
    server["x"], server["v"] = g.puppet().x, 0.0
    g.puppet().currentSpeed = 0.0
    L.execute("sent = {}; menuAction('Release Train').run(freePlay)")
    check("back to the server" in (L.eval("freePlay.question") or ""), "asks first")
    L.execute("freePlay.yes()")
    check(len(L.eval("sentOf(MP_Msg.HANDBACK)")) == 1 and L.eval("MP_Takeover.driving") is None, "HANDBACK to the server")
    check(L.eval("puppet().isAIControlled") is True and L.eval("getmetatable(puppet().aiController) == MP_PuppetController")
          and L.eval("rawget(puppet(), 'onPassedStopSignal')") is not None and L.eval("MP_Puppets.puppets[5].driven") is False
          and L.eval("rawget(puppet(), 'destroy')") is None,
          "the puppet follows the server again")
    check(L.eval("menuTitles()") == "Hand Over Service" and L.eval("menuAction('Hand Over Service').isAvailable") is False
          and L.eval("text(menuAction('Hand Over Service').unavailableText)") == "You are not driving any service.",
          "as in the sandbox without a service: Hand Over Service locked")
    L.execute('MP_World.trains[5].driverId = nil; MP_World.trains[5].doors = "closed"')
    run(12, accel_to=5.0)
    check(abs(g.puppet().x - server["x"]) < 3 and g.MP_Puppets.stats.respawned == respawned0, "and drives with it, no respawn")
    server["v"] = 0.0
    run(5)

    print("== end of the timetable: the next service")
    L.execute('MP_World.trains[5].doors = "open"; cab.currentUser = "player"; MP_Takeover:prompt(freePlay, cab); freePlay.yes()')
    L.execute('MP_Takeover:onReply({ trainId = 5, ok = 1, reason = "" })')
    check(L.eval("MP_Takeover.getMode()") == "player", "taken over again")
    L.execute("menuAction('Hand Over Service').run(freePlay); freePlay.yes()")
    L.execute('''second = setmetatable({ id = "second", runAIService = true }, TT); third = setmetatable({ id = "third" }, TT)
      depot = setmetatable({ id = "depot", parks = true }, TT); second.followup = third; third.followup = depot
      puppet().timetable.followup = second; puppet().unassignWarned = nil
      sent = {}; puppet().aiController.finished = true''')
    c = g.puppet()
    c.step(c, dt)
    L.execute("puppet().aiController.finished = nil")
    c.step(c, dt)
    L.execute("MP_Takeover:updateNoPause(%f)" % dt)
    c.step(c, dt)
    check(L.eval("MP_Takeover.getMode()") == "ai" and L.eval("puppet().aiController.timetable.id") == "second"
          and L.eval("puppet().timetable.id") == "second" and L.eval("puppet().aiController.currentStopIndex") == 1
          and L.eval("puppet().unassignWarned") is not True and not c.killPending and len(L.eval("sentOf(MP_Msg.HANDBACK)")) == 0,
          "the AI goes on with it from its first stop, the train stays ours (whatever the density)")
    check(L.eval("lastMessage()") == "Next service: U2 (second)", "and the player is told")
    L.execute("MP_Takeover:prompt(freePlay, cab); freePlay.yes()")
    L.execute("freePlay.scenario.lastPlayerTimetable = second; continued = MP_Takeover:continueWithPlayer(freePlay)")
    check(L.eval("continued") is True and L.eval("freePlay.scenario.tasks.generated.timetable.id") == "third"
          and L.eval("freePlay.scenario.tasks.generated.dontAssign") is False and L.eval("freePlay.scenario.tasks.generated.count") == 0
          and L.eval("freePlay.scenario.tasks.calls.setPreviousTimetable.id") == "second"
          and L.eval("freePlay.scenario.currentTask.timetable.id") == "third" and L.eval("MP_Takeover.driving.playerTimetable.id") == "third",
          "the player's tasks go on with the next service, which the train gets too")
    check(L.eval("MP_Takeover:continueWithPlayer(freePlay)") is False, "a train that is parked next has no next service")
    L.execute("menuAction('Hand Over Service').run(freePlay); freePlay.yes()")

    print("== end of the last service")
    L.execute("puppet().timetable = third; sent = {}; puppet().aiController.finished = true")
    c = g.puppet()
    c.step(c, dt)
    L.execute("MP_Takeover:updateNoPause(%f)" % dt)
    check(not c.killPending and len(L.eval("sentOf(MP_Msg.HANDBACK)")) == 1 and L.eval("lastMessage()").startswith("Service completed.")
          and L.eval("getmetatable(puppet().aiController) == MP_PuppetController"),
          "the server takes it back (the game would have removed it)")
    L.execute('MP_World.trains[5].doors = "closed"')
    run(3)

    print("== an idle player")
    L.execute('''third.followup = second
      MP_World.trains[5].doors = "open"; cab.currentUser = "player"; MP_Takeover:prompt(freePlay, cab); freePlay.yes()
      MP_Takeover:onReply({ trainId = 5, ok = 1, reason = "" }); sent = {}
      MP_Takeover:onIdle({ trainId = 5, seconds = 60 })''')
    check(L.eval("MP_Takeover.getMode()") == "player" and "in 60 seconds" in L.eval("lastMessage()"), "warned first")
    L.execute("puppet().currentSpeed = 3; MP_Takeover:onIdle({ trainId = 5, seconds = 0 }); puppet().currentSpeed = 0")
    L.execute("MP_Takeover:onIdle({ trainId = 6, seconds = 0 })")
    check(L.eval("MP_Takeover.getMode()") == "player", "nothing happens when the train moves again, or for another train")
    L.execute("MP_Takeover:onIdle({ trainId = 5, seconds = 0 })")
    check(L.eval("MP_Takeover.getMode()") == "ai" and len(L.eval("sentOf(MP_Msg.HANDBACK)")) == 0
          and L.eval("lastMessage()") == "The AI drives U2 (26-12-16_MB:0480_Zo:0500), as you didn't drive on. You can take control again.",
          "then the local AI drives, the player is told")
    c = g.puppet()
    c.step(c, dt)
    check(L.eval("puppet().aiController.playerInside") is False and L.eval("puppet():isPlayerInside()") is True,
          "it does not wait for the player to get off, everything else still knows who is inside")
    L.execute("n = #freePlay.messages; MP_Takeover:onIdle({ trainId = 5, seconds = 60 })")
    check(L.eval("#freePlay.messages == n"), "no more warnings while it does")
    L.execute("MP_Takeover:prompt(freePlay, cab); freePlay.yes()")
    check(L.eval("MP_Takeover.getMode()") == "player" and L.eval("MP_Takeover.driving.idle") is None, "the player takes control again")
    L.execute("MP_Takeover:onIdle({ trainId = 5, seconds = 0 }); puppet().timetable.followup = second; puppet().aiController.finished = true")
    c = g.puppet()
    c.step(c, dt)
    L.execute("puppet().aiController.finished = nil; MP_Takeover:updateNoPause(%f)" % dt)
    check(L.eval("MP_Takeover.driving") is None and len(L.eval("sentOf(MP_Msg.HANDBACK)")) == 1,
          "still away at the end of the service: the server gets the train back, whatever comes next")

    print("== the server takes the train back")
    L.execute('''MP_World.trains[5].doors = "open"; MP_World.trains[5].driverId = nil; cab.currentUser = "player"; MP_Takeover:prompt(freePlay, cab); freePlay.yes()
      MP_Takeover:onReply({ trainId = 5, ok = 1, reason = "" }); sent = {}
      MP_Takeover:updateNoPause(0.02)''')
    check(L.eval("MP_Takeover.isDriving(5)") is True, "not named as the driver yet: still ours")
    L.execute("MP_World.trains[5].driverId = 3; MP_Takeover:updateNoPause(0.02)")
    check(L.eval("MP_Takeover.isDriving(5)") is True, "named: ours")
    L.execute("MP_World.trains[5].driverId = nil; MP_Takeover:updateNoPause(0.02)")
    check(L.eval("MP_Takeover.driving") is None and len(L.eval("sentOf(MP_Msg.HANDBACK)")) == 0
          and L.eval("getmetatable(puppet().aiController) == MP_PuppetController"), "taken back: the puppet follows the server, no HANDBACK")

    print("== which cab the AI starts from")
    L.execute('''MP_World.trains[5].doors = "open"; MP_World.trains[5].driverId = nil; cab.currentUser = "player"; MP_Takeover:prompt(freePlay, cab); freePlay.yes()
      MP_Takeover:onReply({ trainId = 5, ok = 1, reason = "" }); sent = {}''')
    L.execute(CABS)
    for name, stop, active, cab, want in (
            ("away at the terminus, not turned yet: through the stop from its start, which changes ends", "{ direction = 1, turnAround = true }", 1, "cab1", (False, "cab1")),
            ("the cab switched off already: the same", "{ direction = 1, turnAround = true }", 1, None, (False, None)),
            ("turned already: not once more", "{ direction = 1, turnAround = true }", -1, "cab-1", (True, "cab-1")),
            ("turned, no cab on: the one it faces", "{ direction = 1, turnAround = true }", -1, None, (True, "cab-1")),
            ("went on with the next service, but never changed ends", "{ direction = 2 }", 1, "cab1", (True, "cab-1")),
            ("an ordinary stop", "{ direction = 1 }", 1, "cab1", (True, "cab1"))):
        L.execute(f"cabs({stop}, {active}, {'nil' if cab is None else repr(cab)})")
        got = (L.eval("puppet().aiController.takeover"), L.eval("puppet().activeCab"))
        check(got == want, f"{name} {got}")
    L.execute("cabs({ direction = 1, turnAround = true }, 1, 'cab1', 0)")
    check(L.eval("puppet().aiController.takeover") is True and L.eval("puppet().activeCab") == "cab1", "not at the platform: as it was")
    L.execute("cabsBack(); MP_Takeover:handBack('test')")
    L.execute("MP_World.trains[5].doors = 'closed'; puppet().timetable.followup = nil")
    run(3)

    print("== a red signal passed")
    server["gone"] = True
    L.execute('''SpeedLimitType = { Signal = 1 }; puppet().speedLimits = { [1] = 50 }; fades = {}
      g_scenario.setScreenFade = function(s, value, duration, permanent) table.insert(fades, value) end
      MP_World.trains[5].doors = "open"; cab.currentUser = "player"; MP_Takeover:prompt(freePlay, cab); freePlay.yes()
      MP_Takeover:onReply({ trainId = 5, ok = 1, reason = "" }); sent = {}''')

    def play(seconds, speed=None):
        for _ in range(round(seconds / dt)):
            g.clock = g.clock + dt
            L.execute("MP_Puppets:updateNoPause(%f)" % dt)
            c = g.puppet()
            if speed is not None:
                c.currentSpeed = speed
            c.step(c, dt)
            L.execute("MP_Takeover:updateNoPause(%f)" % dt)

    def reports():
        r = L.eval("sentOf(MP_Msg.PLAYER_TRAIN)")
        return [r[i].data for i in range(1, len(r) + 1)]

    play(1, 10.0)
    before = reports()[-1]
    signal = g.puppet().x
    L.execute("MP_Signals = { describeRoute = function() return 'at H1' end, onPutBack = function(_, id, signal) givenAgain = { id = id, signal = signal, x = puppet().x } end }")
    L.execute("sent = {}; puppet().speedLimits[1] = 0; puppet():onPassedStopSignal('S2'); puppet():onPassedStopSignal('S2')")
    check(g.puppet().currentSpeed == 0 and L.eval("table.concat(fades, ',')") == "1" and g.puppet().passedRed == "S2",
          "the train stops, the screen goes dark; the game's own handler runs too")
    play(0.4, 0.05)
    r = reports()
    check(len(r) >= 3 and all(x.distance == before.distance and x.speed == 0 for x in r) and before.distance <= signal,
          "the others see it stand before the signal")
    play(0.3)
    check(abs(g.puppet().x - (signal - 5)) < 0.1 and g.puppet().located == g.puppet().x and g.puppet().signalsReset is not None
          and L.eval("table.concat(fades, ',')") == "1", "put back 5 m before the signal while it is dark")
    check(L.eval("puppet().speedLimits[1]") == 50, "with the speed limit it had before the signal")
    check(L.eval("givenAgain.id == 5 and givenAgain.signal == 'S2' and givenAgain.x == puppet().x"), "and gets its route from there again")
    L.execute("MP_Signals = nil")
    play(1.5)
    check(L.eval("table.concat(fades, ',')") == "1,0" and L.eval("MP_Takeover.putBack") is None
          and L.eval("lastMessage()") == "You passed a red signal. Your train is back in front of it.", "then the screen is back, the player is told")
    check(abs(reports()[-1].distance - (signal - 5)) < 0.1 and L.eval("MP_Takeover.getMode()") == "player", "reported from there, the player still drives")
    x = g.puppet().x
    play(1, 5.0)
    check(abs(g.puppet().x - x - 5) < 0.2, "and can drive on")
    L.execute('''SignalChannel = { VisualLocation = 1 }
      behind = 7   -- m from the train's rear to a signal for the other way
      function g_controlCenter:getNextSignalTriggers(channel, segment, distance, class, relevance, range)
        local s = { getSegmentAndDistance = function() return segment, distance + behind end }
        if behind < range then return {}, { s } end
        return {}, {}
      end''')
    for behind, metres in ((7, 4.5), (1, 2), (30, 5)):
        x = g.puppet().x
        L.execute(f"behind = {behind}; puppet():onPassedStopSignal('S2')")
        play(3)
        check(abs(x - g.puppet().x - metres) < 0.1, f"a signal for the other way {behind} m behind it: put back {metres} m")
    L.execute("g_controlCenter.getNextSignalTriggers = nil")

    print("== stopped too short, past the signal the train leaves by")
    L.execute('''exits = {}   -- signals along segment 2 at these places (in metres of segment 1), at stop
      local function at(x) return { getShowsStopAspect = function() return cleared ~= x end, getSegmentAndDistance = function() return 2, TRACK - x end } end
      function g_controlCenter:getNextSignalTriggers(channel, segment, distance, class, relevance, range)
        local found = {}
        if segment == 2 then
          for _, x in ipairs(exits) do
            if TRACK - x > distance and TRACK - x - distance < range then
              table.insert(found, at(x))
              if cleared ~= x then break end
            end
          end
        end
        return found, found
      end
      function g_controlCenter:isPathOccupied(segments, source, target, ignored) checked = { source, target, ignored == puppet() }; return blocked == true end
      CCUtils.getPlatformAimSegment = function(stop) return 1, stopPoint end
      wasStop, wasPlayerStop = TT.getStop, MP_Takeover.updatePlayerStop
      TT.getStop = function(tt, i) return { index = i, turnAround = turns, station = { nameShort = "S" .. i } } end
      MP_Takeover.updatePlayerStop = function() return puppet().timetable, 3 end
      function ends(direction) puppet().activeDirection, puppet().activeCab = direction, "cab" .. direction end''')

    def stop_short(short, past, turns="true", others=""):
        """the player stops `short` m before the stop point, the train `past` m past its exit signal"""
        L.execute("ends(1); cleared = nil; blocked = false")
        play(1, 5.0)
        x = g.puppet().x
        L.execute(f"stopPoint = puppet().x + {short}; exits = {{ {others}puppet().x - puppet().length + {past} }}; turns = {turns}; sent, fades, freePlay.messages = {{}}, {{}}, {{}}")
        return x

    HINT = "You stopped too early: the end of your train hasn't passed the departure signal yet. Drive 4 m further before you change ends."
    messages = lambda: list(L.eval("freePlay.messages").values())
    x = stop_short(12, 3)
    play(2, 0.0)
    check(messages() == [], "not at once")
    play(6, 0.0)
    check(messages() == [HINT] and g.puppet().x == x and L.eval("#fades") == 0, "told once to move up; the train stays")
    L.execute("ends(-1)")
    play(1.2, 0.0)
    check(abs(g.puppet().x - x - 8) < 0.1, "changed ends all the same: it stands 5 m before that signal")
    check(L.eval("math.min(checked[1], checked[2])") == x and abs(L.eval("math.max(checked[1], checked[2])") - x - 8) < 0.1 and L.eval("checked[3]") is True, "the track there was looked at")
    play(2, 0.0)
    last = reports()[-1]
    check(L.eval("table.concat(fades, ',')") == "1,0" and "You changed ends too early" in messages()[-1] and len(messages()) == 2, "in the dark, and the player is told")
    check(last.segment == 2 and abs(last.distance - (2000 - (x + 8 - 60))) < 0.1, "reported from the other end")
    play(3, 0.0)
    check(L.eval("#fades") == 2 and abs(g.puppet().x - x - 8) < 0.1, "once")
    x = stop_short(12, 3)
    play(1, 0.0)
    L.execute("puppet().activeDirection = -1")
    play(5, 0.0)
    check(g.puppet().x == x and L.eval("#fades") == 0, "the reverser at R in the same cab is no change of ends: it stays")

    x = stop_short(12, 3, others="puppet().x - 30, ")
    play(1, 0.0)
    L.execute("ends(-1); blocked = true")
    play(3, 0.0)
    check(g.puppet().x == x and L.eval("#fades") == 0, "another train on the track there: it waits")
    L.execute("blocked = false")
    play(3, 0.0)
    check(abs(g.puppet().x - x - 8) < 0.1, "and is put back once that is gone, whatever signal is further on under the train")

    for name, args, clear in (("the whole train is past the signal", (12, -2), False), ("at the stop point", (0.3, 3), False),
                              ("the signal shows its route", (12, 3), True), ("far from any stop", (200, 3), False)):
        x = stop_short(*args)
        L.execute("cleared = exits[1]" if clear else "")
        play(4, 0.0)
        L.execute("ends(-1)")
        play(3, 0.0)
        check(g.puppet().x == x and messages() == [], f"{name}: nothing happens")
    x = stop_short(12, 3, turns="false")
    play(6, 0.0)
    check(messages() == [], "a stop the train leaves the way it came: no hint")
    L.execute('''ends(1); TT.getStop, MP_Takeover.updatePlayerStop = wasStop, wasPlayerStop
      CCUtils.getPlatformAimSegment = function() end; g_controlCenter.getNextSignalTriggers, g_controlCenter.isPathOccupied = nil, nil''')
    check(not any("Error looking" in x for x in L.eval("logs").values()), "no errors")
    L.execute("fades = {}; noTrack = true; puppet():onPassedStopSignal('S2')")
    x = g.puppet().x
    play(3)
    check(g.puppet().x == x and L.eval("table.concat(fades, ',')") == "1,0", "no room behind it: it stays, the screen comes back")
    L.execute("noTrack = nil; fades = {}; puppet():onPassedStopSignal('S2'); MP_Takeover:handBack('test')")
    play(0.1)
    check(L.eval("table.concat(fades, ',')") == "1,0", "given back meanwhile: the screen doesn't stay dark")
    L.execute("SettingsManager = { getIsRedSignalAllowed = function() return true end }; fades = {}")
    L.execute('''MP_World.trains[5].driverId = nil; MP_World.trains[5].doors = "open"; cab.currentUser = "player"; MP_Takeover:prompt(freePlay, cab); freePlay.yes()
      MP_Takeover:onReply({ trainId = 5, ok = 1, reason = "" }); puppet():onPassedStopSignal('S2')''')
    check(L.eval("#fades") == 0, "not with the game's setting that allows it")
    L.execute("SettingsManager, SpeedLimitType = nil, nil; puppet().speedLimits = nil; MP_Takeover:handBack('test'); MP_World.trains[5].doors = 'closed'")
    server["gone"] = False
    server["x"], server["v"] = g.puppet().x, 0.0
    run(3)

    print("== the end the driver sits at leads, whatever the reverser says")
    L.execute('''MP_World.trains[5].driverId = nil; MP_World.trains[5].doors = "open"; cab.currentUser = "player"; MP_Takeover:prompt(freePlay, cab); freePlay.yes()
      MP_Takeover:onReply({ trainId = 5, ok = 1, reason = "" }); sent = {}; ends(1)''')
    server["gone"] = True
    front = lambda: (1, g.puppet().x)
    back = lambda: (2, 2000 - (g.puppet().x - 60))

    def reported(seconds, speed):
        """what is reported at the end: (segment, distance), speed; within a step of the train's"""
        L.execute("sent = {}")
        play(seconds, speed)
        r = reports()[-1]
        return (r.segment, r.distance), r.speed

    def at(got, place, speed):
        return got[0][0] == place[0] and abs(got[0][1] - place[1]) < 0.2 and abs(got[1] - speed) < 0.01

    check(at(reported(0.5, 0.0), front(), 0), "in the front cab: the front")
    L.execute("puppet().activeDirection = -1")
    check(at(reported(2, 0.0), front(), 0), "reverser at R: still the front, nobody has changed ends")
    check(at(reported(2, -3.0), back(), 3), "driven backwards: the rear leads, at 3 m/s")
    check(at(reported(0.5, 0.0), front(), 0), "stopped: the front again")
    check(at(reported(0.5, 0.5), front(), 0.5), "rolling forwards with the reverser at R: the front")
    L.execute("puppet().activeDirection = 1")
    check(at(reported(0.5, -0.5), front(), 0), "rolling back with the reverser at F: the front, standing")
    L.execute("puppet().activeCab = nil; puppet().activeDirection = -1")
    check(at(reported(2, 0.0), front(), 0), "the cab is off, the player walks: the front")
    L.execute("ends(-1)")
    check(at(reported(0.5, 0.0), back(), 0), "the other cab is on: now the rear")
    L.execute("ends(1); puppet().currentSpeed = 0; puppet().activeDirection = -1; MP_Takeover:handBack('test')")
    check(g.puppet().activeDirection == 1 and g.puppet().activeCab == "cab1", "given back with the reverser at R: it looks the way of its cab")
    L.execute("MP_World.trains[5].doors = 'closed'")
    server["gone"] = False
    server["x"], server["v"] = g.puppet().x, 0.0
    run(3)

    print("== a train is put back")
    spawned, put = g.MP_Puppets.stats.respawned, g.MP_Puppets.stats.putBack or 0
    server["x"] -= 12
    run(1)
    check(abs(g.puppet().x - server["x"]) < 0.1 and g.MP_Puppets.stats.putBack == put + 1 and g.MP_Puppets.stats.respawned == spawned,
          "a train of the server's, moved back before its exit signal: ours too, no respawn")
    server["x"] -= 12
    L.execute("MP_World.trains[5].driverId = 9")
    run(1)
    check(abs(g.puppet().x - server["x"]) < 0.1 and g.MP_Puppets.stats.putBack == put + 2 and g.MP_Puppets.stats.respawned == spawned,
          "a player's: put back too")
    run(8, accel_to=8.0)
    check(abs(g.puppet().x - server["x"]) < 3, "and follows it again")
    run(12, accel_to=0.0)
    L.execute("MP_World.trains[5].driverId = nil")
    another_players_train(g, server, run)

    print("== the game refuses the service")
    L.execute('''startService = freePlay.startService
      function freePlay:startService(composition) self.service = { composition = composition }; return false, "no way" end
      MP_World.trains[5].doors = "open"; cab.currentUser = "player"; MP_Takeover:prompt(freePlay, cab); freePlay.yes()
      MP_Takeover:onReply({ trainId = 5, ok = 1, reason = "" })
      freePlay.startService = startService''')
    check(L.eval("MP_Takeover.getMode()") == "ai" and L.eval("getmetatable(puppet().aiController) == TrainAIController")
          and L.eval("puppet().aiController.takeover") is True and L.eval("freePlay.service") is None
          and "The AI drives it until you take control" in L.eval("lastMessage()"), "the local AI drives it, the player is told")
    L.execute("MP_Takeover:handBack('test'); MP_World.trains[5].doors = 'closed'")
    run(3)

    print("== no states from the server")
    server["v"] = 10.0
    g.MP_World.trains[5].speed = 10.0
    for _ in range(int(5 / dt)):
        g.clock = g.clock + dt
        L.execute("MP_Puppets:updateNoPause(%f)" % dt)
        c = g.puppet()
        if c is not None:
            c.step(c, dt)
    c = g.puppet()
    check(c is not None and c.currentSpeed == 0, "stands still without states")

    print("== a service run has no destination")
    L.execute('''P5 = MP_Puppets.puppets[5].controller; service = setmetatable({ id = "service", isServiceRun = true }, getmetatable(puppet().timetable))
      before, announcedBefore, calls = puppet().timetable, puppet().announced, 0
      shown = puppet().onPISInfoUpdated
      puppet().onPISInfoUpdated = function(c, pis, ...) calls = calls + 1; return shown(c, pis, ...) end
      puppet().timetable = service; P5:onTimetableChanged(service, 1); P5:showStop(2, true)''')
    check(L.eval("puppet().pisOf") is None and L.eval("calls") == 1 and L.eval("puppet().announced == announcedBefore"),
          "the displays go to 'not in service' once, not announced")
    L.execute("puppet().timetable = before; P5:onTimetableChanged(before, 2)")
    check(L.eval("puppet().pisOf") is not None, "the next passenger trip is shown again")

    print("== parked trains are dark, works trains get their cargo")
    L.execute('''CargoManager = {}; lights, cargo, untilDeparture = {}, {}, 60
      parkedTT = setmetatable({ id = "26-12-16_Park", isParking = function() return parkedTT.parks end, parks = true,
        getTimeUntilDeparture = function() return untilDeparture end,
        getStop = function(_, i) return { index = i, cargoState = ({ [2] = "SleepersAll", [5] = "UnloadedAll" })[i] } end }, getmetatable(before))
      getmetatable(before).isParking = function() return false end
      table.insert(timetableList, parkedTT); MP_Puppets.timetableIndex = nil
      MP_World.trains[8] = { id = 8, line = "", composition = "Hamburg_AL1x1", hidden = true, load = 0, doors = "closed", tripKey = "Park",
        tripDay = 20803, stopIndex = 4, atStop = 4, departed = false, segment = 1, distance = 900, speed = 0, updatedAt = clock }''')

    def parked(seconds):
        for _ in range(int(seconds / dt)):
            g.clock = g.clock + dt
            L.execute("MP_World.trains[8].updatedAt = clock; MP_Puppets:updateNoPause(%f)" % dt)
            L.execute('''local p = MP_Puppets.puppets[8]; if p then
              if not p.tapped then p.tapped = true
                p.composition.callEvent = function(c, name, v) if name == "setInteriorLightState" then table.insert(lights, v) end end
                for i, v in ipairs(p.composition.vehicles) do
                  local get = v.getComponent
                  v.getComponent = function(self, class)
                    if class == CargoManager then return i == 1 and { setLoadState = function(_, s) table.insert(cargo, s) end } or nil end
                    return get(self, class)
                  end
                end
              end
              p.composition:step(%f) end''' % dt)

    cab = "MP_Puppets.puppets[8].composition:getActiveCab()"
    parked(3)
    check(L.eval("MP_Puppets.puppets[8].controller.parkedAt") is not None and L.eval(cab) is not None, "parked, the cab is still on")
    parked(10)
    check(L.eval(cab) is None, "the cab is off after 10 s")
    parked(5)
    L.execute("untilDeparture = 4.9")
    parked(1)
    check(L.eval(cab) is None, "the driver walks to the cab")
    parked(60 / 1.38 + 1)
    check(L.eval(cab) is not None, "in the cab before the departure")
    L.execute("lights = {}; MP_World.trains[8].departed = true; MP_World.trains[8].speed = 0")
    parked(1)
    check(L.eval("#lights == 1 and lights[1] == EInteriorLightState.Auto"), "lights automatic again when it leaves")
    L.execute("cargo = {}; parkedTT.parks = false; MP_World.trains[8].stopIndex = 5; MP_World.trains[8].departed = false")
    parked(1)
    check(L.eval("#cargo") == 0, "on the way to the stop: nothing yet")
    L.execute("MP_World.trains[8].atStop = 5")
    parked(1)
    check(L.eval("#cargo == 1 and cargo[1] == 'UnloadedAll'"), "unloaded once at the stop")
    L.execute("MP_Puppets.puppets[8].controller.cargoTimetable = nil; cargo = {}; MP_World.trains[8].stopIndex = 4; MP_World.trains[8].departed = true")
    parked(1)
    check(L.eval("#cargo == 1 and cargo[1] == 'SleepersAll'"), "a train that appears under way has the cargo of the last stop with one")
    L.execute("MP_World.trains[8] = nil; CargoManager = nil; table.remove(timetableList); MP_Puppets.timetableIndex = nil")
    run(0.5)

    print("== the lights inside at every stop, as the game's AI (HK trains have no automatic of their own)")
    L.execute('''lights = {}
      runTT = setmetatable({ id = "26-12-16_Run" }, getmetatable(before))
      sidingTT = setmetatable({ id = "26-12-16_Siding", isParking = function() return true end, getTimeUntilDeparture = function() return 60 end }, getmetatable(before))
      table.insert(timetableList, runTT); table.insert(timetableList, sidingTT); MP_Puppets.timetableIndex = nil
      MP_World.trains[10] = { id = 10, line = "U3", composition = "Berlin_HK_2x", hidden = false, load = 20, doors = "closed", tripKey = "Run",
        tripDay = 20803, stopIndex = 4, segment = 1, distance = 500, speed = 5, updatedAt = clock }''')

    def lit(seconds, change=""):
        """the light switches the train's cars were told in that time"""
        L.execute("lights = {}; local t = MP_World.trains[10]; " + change)
        for _ in range(int(seconds / dt)):
            g.clock = g.clock + dt
            L.execute("local t = MP_World.trains[10]; t.updatedAt = clock; t.distance = t.distance + t.speed * %f; MP_Puppets:updateNoPause(%f)" % (dt, dt))
            L.execute('''local p = MP_Puppets.puppets[10]; if p then
              p.composition.callEvent = function(c, name, v) if name == "setInteriorLightState" then table.insert(lights, v) end end
              p.composition:step(%f) end''' % dt)
        return list(g.lights.values())

    phase = "MP_Puppets.puppets[10].controller.doorPhase"
    off, auto = 1, 3
    close_again = "for _, v in ipairs(MP_Puppets.puppets[10].composition.vehicles) do v.dm.closeCalls = 0 end; "
    arrive = "t.speed = 0; t.stopIndex = t.stopIndex + 1; t.atStop = t.stopIndex; t.departed = false; "
    leaves = 't.doors = "closing"; t.departed = true; t.speed = 5'
    check(lit(4) == [], "appeared between two stops: trains with an automatic light are left to the game")
    check(lit(8, arrive + 't.doors = "open"') == [] and L.eval(phase) == "open", "doors open: nothing yet")
    check(lit(1.5, close_again + 't.doors = "closing"; t.departed = true') == [], "nor during the closing warning")
    told = lit(4, "t.speed = 5")
    check(told != [] and set(told) == {auto} and L.eval(phase) == "closed", f"automatic when its doors close ({told})")
    check(lit(4) == [], "and left alone on the way")
    check(lit(8, arrive + 't.doors = "closed"') == [], "a stop without doors: nothing while it stands")
    check(lit(4, "t.departed = true; t.speed = 5") == [auto], "automatic once when it leaves")

    print("   a player drives it")
    check(lit(8, arrive + 't.doors = "open"') == [] and L.eval(phase) == "open", "at a stop, doors open")
    check(lit(6, close_again + "t.driverId = 9; " + leaves) == [] and L.eval(phase) == "closed", "doors closed by a player: their light switch counts")
    check(lit(8, arrive + 't.doors = "closed"') == [] and lit(4, "t.departed = true; t.speed = 5") == [], "nor when they leave without opening them")
    check(lit(4, "t.driverId = nil") == [], "handed back on the way: the game's event not before its next stop")
    lit(8, arrive + 't.doors = "open"')
    told = lit(6, close_again + leaves)
    check(told != [] and set(told) == {auto}, f"automatic from its next stop on ({told})")

    print("   its next trip")
    check(lit(14, arrive + 't.doors = "open"') == [] and L.eval(phase) == "open", "at the terminus, doors open")
    check(lit(4, 'MP_Puppets.puppets[10].controller.trip = "old"; t.stopIndex, t.atStop = 1, 1') == [auto], "begins with the doors open: the stop before is done")
    told = lit(6, close_again + 't.tripKey = "Siding"; t.doors = "closing"')
    check(told == [off] and L.eval(phase) == "closed", f"is a stand in a siding: dark, also once its doors close ({told})")
    check(lit(4) == [], "and stays dark")
    told = lit(4, "t.departed = true; t.speed = 5")
    check(told != [] and set(told) == {auto}, f"until it leaves ({told})")

    print("   trains without an automatic light arrive lit (by choice, not as in singleplayer)")
    L.execute('''LightManager = {}
      function hk() return MP_Puppets.puppets[10].composition end
      function lightsOf(automatic)
        for _, v in ipairs(hk().vehicles) do
          -- as the game's LightManager: Auto is Permanent without the automatic
          v.lm = { automaticPassengerLight = automatic, interiorLightState = 1,
            getInteriorLightState = function(lm) return lm.interiorLightState end,
            setInteriorLightState = function(lm, s) lm.interiorLightState = (s == 3 and not lm.automaticPassengerLight) and 2 or s end }
          v.getComponent = function(self, class) if class == LightManager then return self.lm end return Vehicle.getComponent(self, class) end
        end
      end
      -- the bodies appear: by day the HK's cab script switches the lights off the first time
      function appear() hk().isVirtual = false; for _, v in ipairs(hk().vehicles) do v.lm.interiorLightState = 1 end end
      function shown() local t = {} for _, v in ipairs(hk().vehicles) do t[#t + 1] = v.lm.interiorLightState end return table.concat(t, ",") end
      lightsOf(false)''')
    lit(1)
    check(L.eval("shown()") == "1,1", "without bodies here: nothing to light")
    lit(0.1, "appear()")
    check(L.eval("shown()") == "2,2", "its bodies appear on the way: lit in every car")
    L.execute("hk().vehicles[1].lm.interiorLightState = 1")
    lit(1)
    check(L.eval("shown()") == "1,2", "once, not over and over")
    lit(1, "hk().isVirtual = true")
    lit(0.1, "appear()")
    check(L.eval("shown()") == "2,2", "and again when they come back")
    lit(1, "t.driverId = 9; appear()")
    check(L.eval("shown()") == "1,1", "a player drives it: as they have it")
    lit(0.1, "t.driverId = nil")
    check(L.eval("shown()") == "2,2", "handed back with the light off: lit at once")
    L.execute("lightsOf(true); hk().isVirtual = true")
    lit(0.1)
    lit(1, "appear()")
    check(L.eval("shown()") == "1,1", "a train with an automatic light: left to the game")
    L.execute("lightsOf(false); hk().isVirtual = true")
    lit(10, 't.speed = 0; t.tripKey = "Siding"; t.stopIndex, t.atStop, t.departed, t.doors = 1, 1, false, "closed"')
    lit(1, "appear()")
    check(L.eval("MP_Puppets.puppets[10].controller.parkedAt") is not None and L.eval("shown()") == "1,1", "parked: dark, also when it appears")
    lit(1, "t.departed = true; t.speed = 5")
    check(L.eval("shown()") == "2,2", "lit when it leaves")
    L.execute("LightManager = nil; MP_World.trains[10] = nil; table.remove(timetableList); table.remove(timetableList); MP_Puppets.timetableIndex = nil")
    run(0.5)

    print("== a train at its stop: at the platform, where the server has it")
    L.execute('''atPlatform = true; platformStation = { nameShort = "HMS", isAtPlatform = function(_, c, platform) askedPlatform = platform; return atPlatform end }
      placeTT = setmetatable({ id = "26-12-16_Place", getStop = function(_, i) return { index = i, station = platformStation, platform = i == 7 and 99 or 3 } end },
        getmetatable(before))
      table.insert(timetableList, placeTT); MP_Puppets.timetableIndex = nil
      places, logBefore = {}, MP_Net.log
      MP_Net.log = function(text, ...) local s = string.format(text, ...)
        if s:find("platform here", 1, true) or s:find("server's place", 1, true) or s:find("down anew", 1, true) then table.insert(places, s) end end
      MP_World.trains[9] = { id = 9, line = "U8", service = "U8 14:32", composition = "Hamburg_AL1x1", hidden = false, load = 0, doors = "closed", tripKey = "Place",
        tripDay = 20803, stopIndex = 4, atStop = 4, departed = false, segment = 1, distance = 1200, speed = 0, updatedAt = clock }''')

    def stand(seconds, moves=True):
        for _ in range(int(seconds / dt)):
            g.clock = g.clock + dt
            L.execute("MP_World.trains[9].updatedAt = clock; MP_Puppets:updateNoPause(%f)" % dt)
            L.execute("local p = MP_Puppets.puppets[9]; if p then local x = p.composition.x; p.composition:step(%f); if %s then p.composition.x = x end end"
                      % (dt, "false" if moves else "true"))

    stand(8)
    check(L.eval("#places") == 0 and L.eval("askedPlatform") == 3 and L.eval("MP_Puppets.stats.placesChecked") == 1, "it is there: checked once, nothing to say")
    L.execute("atPlatform = false; MP_World.trains[9].stopIndex, MP_World.trains[9].atStop = 5, 5")
    stand(3)
    check(L.eval("#places") == 0, "not before it has stood a while")
    stand(20)
    check(L.eval("#places") == 1 and "stop 5, HMS/3, but not at that platform" in L.eval("places[1]"), "another platform, once: " + str(L.eval("places[1]")))
    L.execute("atPlatform = true; MP_World.trains[9].stopIndex, MP_World.trains[9].atStop = 7, 7")
    stand(8)
    check(L.eval("#places") == 1 and L.eval("MP_Puppets.stats.placesChecked") == 2, "a stop off the map has no platform")
    L.execute("MP_World.trains[9].stopIndex, MP_World.trains[9].atStop = 8, 8; MP_World.trains[9].distance = 1210")
    stand(20, moves=False)
    check(L.eval("#places") == 1, "still on its way")
    stand(15, moves=False)
    check(L.eval("#places") == 2 and " m before the server's place" in L.eval("places[2]"), "held on the way: " + str(L.eval("places[2]")))
    L.execute("MP_World.trains[9].distance = 100")
    stand(1)
    check(L.eval("#places") == 3 and "U8 14:32" in L.eval("places[3]") and "to the server's segment 1, 100 m" in L.eval("places[3]"),
          "set down anew, and why: " + str(L.eval("places[3]")))
    print("   status:", L.eval("MP_Puppets:getStatusText()"))
    L.execute("MP_World.trains[9] = nil; MP_Net.log = logBefore; table.remove(timetableList); MP_Puppets.timetableIndex = nil")
    run(0.5)

    print("== a puppet that has fallen behind makes its stop all the same")
    L.execute('''MP_World.trains[5].tripKey = "Zo:0450_MB:0470"; MP_World.trains[5].stopIndex = 4; MP_World.trains[5].atStop = 4
      MP_World.trains[5].doors = "closed"; MP_World.trains[5].departed = true; MP_World.trains[5].load = 40''')
    server.update({"x": 300.0, "o": 1, "v": 0.0})
    send()
    run(3)

    def dwell(stop, load):
        L.execute('MP_World.trains[5].doors = "open"; MP_World.trains[5].stopIndex = %d; MP_World.trains[5].atStop = %d; '
                  'MP_World.trains[5].departed = false; MP_World.trains[5].load = %d' % (stop, stop, load))

    def leave(load):
        L.execute('MP_World.trains[5].doors = "closing"; MP_World.trains[5].departed = true; MP_World.trains[5].load = %d; '
                  'for _, v in ipairs(puppet().vehicles) do v.dm.closeCalls = 0 end' % load)

    # the server's train gets 220 m ahead; then it runs into its stop at 700 m
    run(20, accel_to=16.0)
    g.puppet().x = server["x"] - 220
    while server["v"] > 0 or server["x"] < 600:
        run(0.25, accel_to=16.0 if server["x"] < 700 - 16 * 16 / 1.6 else 0.0)
    stop = server["x"]
    opened, respawned = g.MP_Puppets.stats.doorsOpened, g.MP_Puppets.stats.respawned
    dwell(5, 30)
    lag = stop - g.puppet().x
    check(lag > 60, f"it is {lag:.0f} m behind when the server's train stands")
    run(1)
    check(g.puppet().currentSpeed > 8, f"and does not crawl in ({g.puppet().currentSpeed * 3.6:.0f} km/h)")
    # the server's train leaves before the puppet is there
    leave(55)
    stood, x_stood, t = 0.0, None, 0.0
    while t < 45:
        run(0.25, accel_to=14.0)
        t += 0.25
        c = g.puppet()
        if L.eval("puppet().aiController.doorPhase") == "open":
            stood, x_stood = stood + 0.25, c.x
            if stood == 0.25:
                check(L.eval("puppet().pis") == 5 or L.eval("puppet().aiController.currentStopIndex") == 5, "displays and AI data are at that stop")
    check(x_stood is not None and abs(x_stood - stop) < 0.5 and g.MP_Puppets.stats.doorsOpened == opened + 1,
          f"stood at the server's stop ({x_stood} for {stop:.1f}) with its doors open")
    check(0.5 < stood < 9, f"at least as long as the server's train, at most 8 s ({stood:.2f} s)")
    check(g.puppet().x > stop + 100 and g.MP_Puppets.stats.respawned == respawned and L.eval("puppet().vehicles[1].passengerCount") == 44,
          "then it goes on behind the server's train, with the load of the departure")
    while server["v"] > 0:
        run(0.25, accel_to=0.0)
    run(40)
    check(abs(g.puppet().x - server["x"]) < 0.5 and L.eval("#puppet().aiController.due") == 0, "and has caught up at the next stand")

    print("== a service run has nobody on board")
    L.execute('''seated = {}; returned = 0
      for _, v in ipairs(puppet().vehicles) do
        v.isVirtual = false; v.passengersBySeat, v.reservedSeats = {}, {}
        for i = 1, 3 do
          local agent = {}
          agent.returnAgent = function() returned = returned + 1; v.passengersBySeat[i] = nil; v.reservedSeats[i] = nil end
          if i < 3 then v.passengersBySeat[i] = agent else v.reservedSeats[i] = agent end
        end
      end''')
    run(5)
    check(L.eval("returned") == 0, "passengers stay on a normal service")
    L.execute("puppet().timetable.isServiceRun = true")
    run(3)
    check(L.eval("returned") == 6, "all leave a service run, also those on the way to a seat")
    L.execute("puppet().timetable.isServiceRun = nil; for _, v in ipairs(puppet().vehicles) do v.isVirtual = true end")

    for how in ("the session ends", "the train is gone while connected"):
        print(f"== {how}, the player driving it")
        L.execute("""MP_World.trains[5].doors = "open"; MP_World.trains[5].driverId = nil; cab.currentUser = "player"
          g_scenario.getLocalPlayerCab = function() if cab.currentUser ~= nil then return cab end end
          MP_Takeover:prompt(freePlay, cab); freePlay.yes(); MP_Takeover:onReply({ trainId = 5, ok = 1, reason = "" })
          held, sent, cleared, saved = puppet(), {}, freePlay.cleared or 0, MP_World.trains[5]
          -- what the game still knows of the train when it goes
          atRemove, remove = nil, MP_Puppets.remove
          MP_Puppets.remove = function(self, id)
            atRemove = { service = freePlay.service, cab = cab.currentUser, trip = g_controlCenter:findTripByComposition(held) }
            return remove(self, id) end""")
        check(L.eval("MP_Takeover.getMode()") == "player" and L.eval("freePlay.service") is not None, "the player drives")
        server["gone"] = True
        if how == "the session ends":
            L.execute("MP_Takeover:onSessionEnd(); MP_World.trains[5] = nil")
        else:
            L.execute("MP_World.trains[5] = nil")
            run(0.5)
            check(L.eval("atRemove") is None, "the train stays until the game has let go of it")
            L.execute("MP_Takeover:updateNoPause(0.02)")
        check(L.eval("MP_Takeover.driving") is None and L.eval("freePlay.cleared") == L.eval("cleared") + 1
              and L.eval("freePlay.service") is None and L.eval("cab.currentUser") is None
              and L.eval("g_controlCenter:findTripByComposition(held)") is None and len(L.eval("sentOf(MP_Msg.HANDBACK)")) == 0,
              "tasks, service and trip cleared, out of the cab, no HANDBACK")
        run(0.5)
        check(g.puppet() is None and L.eval("atRemove ~= nil and atRemove.service == nil and atRemove.cab == nil and atRemove.trip == nil"),
              "only then the train is destroyed")
        L.execute("MP_Puppets.remove, g_scenario.getLocalPlayerCab = remove, nil; MP_World.trains[5] = saved; saved.doors = 'closed'")
        server["gone"] = False
        send()
        run(3)

    print("== train removed on the server")
    server["gone"] = True
    L.execute("MP_World.trains[5] = nil")
    run(0.5)
    check(g.puppet() is None and L.eval("compositions[#compositions].killPending == true"), "puppet destroyed")
    check(L.eval("compositions[#compositions].timetable") is None, "without its timetable (the ControlCenter would warn about it)")

    print("== background traffic (timetable hidden from the menus) is shown, but not taken over")
    L.execute('''MP_World.trains[7] = { id = 7, line = "U2", composition = "Berlin_G1E_2x_NP", hidden = true, load = 20, doors = "open",
      tripKey = "none", tripDay = 20803, stopIndex = 2, segment = 1, distance = 200, speed = 0, updatedAt = clock }''')
    run(0.5)
    check(L.eval("MP_Puppets.puppets[7] ~= nil and not MP_Puppets.puppets[7].composition.killPending"), "spawned")
    check(L.eval("MP_Takeover.canTakeOver(7)") is False, "not for players")
    L.execute('''MP_Puppets.puppets[7].composition.timetable = { isHidden = function() return hiddenNow end }; hiddenNow = false''')
    check(L.eval("MP_Takeover.canTakeOver(7)") is True, "a depot run that goes on as a normal service: can be taken over")
    L.execute("hiddenNow = true; MP_World.trains[7].hidden = false")
    check(L.eval("MP_Takeover.canTakeOver(7)") is False, "a normal service that goes on as a depot run: not any more")
    L.execute("MP_World.trains[7] = nil")
    run(0.5)
    check(L.eval("MP_Puppets.puppets[7]") is None, "gone with the server's train")

    print("== the player's density of AI lines leaves trains out, as in singleplayer")
    L.execute('''thinned, scenery, aboard = false, true, false
      thin = setmetatable({ id = "26-12-16_Thin", runAIService = true, shouldRunForCurrentDensity = function() return not thinned end,
        isHidden = function() return scenery end }, TT)
      table.insert(timetableList, thin); MP_Puppets.timetableIndex = nil
      MP_Avatars = { isAboard = function(_, id) return aboard and id == 7 end }
      MP_World.trains[7] = { id = 7, line = "S5", composition = "Berlin_G1E_2x_NP", hidden = true, load = 0, doors = "closed",
        tripKey = "Thin", tripDay = 20803, stopIndex = 2, segment = 1, distance = 200, speed = 0, updatedAt = clock }''')

    def there(change):
        L.execute(change)
        L.execute("MP_World.trains[7].updatedAt = clock")
        run(0.5)
        return L.eval("MP_Puppets.puppets[7] ~= nil and not MP_Puppets.puppets[7].composition.killPending")

    check(there("") is True, "its line runs at this setting: here")
    check(there("thinned = true") is False, "setting turned down: the train goes")
    check(there("") is False, "and does not come back")
    check(there("MP_World.trains[7].driverId = 4") is True, "a player drives it: here all the same")
    check(there("MP_World.trains[7].driverId = nil") is False, "back with the AI: gone")
    check(there("aboard = true") is True, "a player aboard: kept")
    check(there("aboard = false") is False, "nobody aboard any more: gone")
    check(there("scenery = false") is True, "a timetable players can drive is never left out")
    check(there("scenery = true") is False, "scenery again: gone")
    check(there("thinned = false") is True, "setting raised: back")
    L.execute("MP_World.trains[7], MP_Avatars = nil, nil; table.remove(timetableList); MP_Puppets.timetableIndex = nil")
    run(0.5)

    print("== a DLC this player doesn't have")
    L.execute('''missingDlcs = { SubwaySim_Berlin_G1E = true, SubwaySim_Berlin_U4 = true }
      Platform = { isPluginLoaded = function(name) return not missingDlcs[name] end }
      g_contentManager = { getDataTable = function(self, kind, prefix, name)
        if name:find("G1E") then return { contentName = name, dlcName = "SubwaySim_Berlin_G1E" } end
        return { contentName = name }
      end }
      MP_Dlc.freeTrain = function(id, composition, base)
        MP_World.trains[id] = { id = id, line = "U4", composition = composition, baseComposition = base, load = 0, doors = "open",
          tripKey = "none", tripDay = 20803, stopIndex = 2, segment = 1, distance = 200, speed = 0, updatedAt = clock }
      end
      spawnedAs = function(id) return MP_Puppets.puppets[id].composition.name end
      plainPrompt = function(id)
        local c = MP_Puppets.puppets[id].composition
        local seat = { currentUser = "player", getVehicle = function() return { getTrainComposition = function() return c end } end }
        function seat:setCurrentUser(u) self.currentUser = u end
        freePlay.question = nil
        MP_Takeover:prompt(freePlay, seat)
        return seat.currentUser
      end
      MP_Dlc.freeTrain(7, "mods.Repaints.G1E_Red_2x", "Berlin_G1E_2x_NP")
      MP_Dlc.freeTrain(8, "mods.Repaints.A3L92_Red_2x", "Berlin_A3L92_2x")''')
    run(0.5)
    check(L.eval("spawnedAs(7)") == "Berlin_G1E_2x_NP", "a repaint of its train: the game's stand-in instead")
    check(L.eval("spawnedAs(8)") == "mods.Repaints.A3L92_Red_2x", "other repaints as the server picked them")
    L.execute('''u4 = setmetatable({ id = "u4", dlcName = "SubwaySim_Berlin_U4" }, TT)
      plain = setmetatable({ id = "plain" }, TT)
      MP_Puppets.puppets[8].composition.timetable = u4''')
    check(L.eval("MP_Takeover.canTakeOver(8)") is False and L.eval("MP_Puppets.puppets[8].controller:allowUserInteractions()") is True,
          "a trip on its line: not to be taken over, but the cab can be entered")
    check(L.eval("plainPrompt(8)") is None and L.eval("lastMessage()") == 'To drive this train you need the DLC "Berlin U4".'
          and L.eval("freePlay.question") is None, "there the player is told which DLC, and gets up")
    L.execute("MP_Puppets.puppets[8].composition.timetable = plain")
    check(L.eval("MP_Takeover.canTakeOver(8)") is True and L.eval("plainPrompt(8)") == "player" and L.eval("freePlay.question") is not None,
          "a trip elsewhere: asked as always")
    L.execute('''MP_Puppets.puppets[8].composition.vehicles[2].dataTable = { contentName = "Berlin_G1E_A_NP", dlcName = "SubwaySim_Berlin_G1E" }''')
    check(L.eval("MP_Takeover.canTakeOver(8)") is False, "one car of its trains is enough")
    L.execute("plain.followup = u4")
    check(L.eval("MP_Takeover.nextService(plain)") is None, "the next service needs it: the train goes back to the server")
    L.execute("missingDlcs = {}")
    check(L.eval("MP_Takeover.canTakeOver(8)") is True and L.eval("MP_Takeover.nextService(plain) == u4"), "with the DLCs nothing changes")
    L.execute("MP_World.trains[7], MP_World.trains[8], Platform, g_contentManager = nil, nil, nil, nil")
    run(0.5)

    print("== a train without a composition is not spawned")
    L.execute('MP_World.trains[6] = { id = 6, composition = "", hidden = false, segment = 1, distance = 10, speed = 0, updatedAt = clock }')
    run(0.5)
    check(g.MP_Puppets.puppets[6] is None, "skipped")

    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    if "-v" in sys.argv:
        print("\n".join(g.logs.values()))
    return 1 if fails else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    finally:
        for line in L.eval("logs").values(): print("LOG", line)
