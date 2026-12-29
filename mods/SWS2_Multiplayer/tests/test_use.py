"""Test of what players do with trains they don't drive (Lua/MP_Use.lua): passenger doors,
windows, end doors and folding seats, asked of the server and done by the driver's game.

Three games, each with its own Lua, and the same train of two cars: Anna drives it (or nobody
does), Bert is aboard and clicks, Carl watches. MP_Doors, MP_Vehicle, MP_World and MP_Use run in
each of them; messages go through the wire and a model of the server's rules (the Rust server's
own are tested in mp-server/tests/uses.rs).

Car 1 has a cab in front (driver's place at x = 8 m), car 2 has none:
  passenger doors   three a side, wings that open them, a close button
  cabDoors          1 the cab's back door, named by the cab; 2 a window anybody can move; 3 a
                    window that asks whether the player may use the train; 4 the cab's window;
                    5 a side door that keeps the train from moving
  seats             two folding seats and one in the cab
  others            a sun visor, a ladder at the cab, a button in the car that opens a door

It runs on a model of the game's classes, and with the game's Lua (MP_GAME_LUA, as test_signals)
again on its own: InteractableManager, BaseInteractable, InteractableButton, DoorManager,
VehicleDoor, VehicleCabDoor and InteractableComponent.

  pip install lupa
  python tests/test_use.py
"""
import os
import re
import sys

from lupa import luajit21 as lj

import codec as P
from codec import LUA_DIR, load_patches

GAME_LUA = os.environ.get("MP_GAME_LUA", "")

ENGINE = r'''
clock = 0
logs = {}
MP_Net = { now = function() return clock end, log = function(...) table.insert(logs, string.format(...)) end }
sentUses, sentDoors, sentVehicle = {}, {}, {}
function MP_Net:sendReliable(connection, t, data) if t == MP_Msg.PLAYER_USE then table.insert(sentUses, data) end end
MP_Session = { state = "connected", server = { connection = "server" } }
MP_Gate = { addListener = function() end }
MP_Announcements = { update = function() end, play = function() end }
MP_Takeover = {}
function getTime() return clock end
function getNoNil(a, b) if a == nil then return b end return a end
function ifelse(c, a, b) if c then return a end return b end
function clamp(v, a, b) return math.max(a, math.min(b, v)) end
function clamp01(v) return clamp(v, 0, 1) end
function printf() end
function include() end
-- whatever else the engine is asked for does nothing
local quiet = setmetatable({}, { __index = function() return function() end end })
SavegameUtil, AudioComponent, Debug, AnalogGauge, EventManager = quiet, quiet, quiet, nil, quiet
g_inputMapper = { getKeyDown = function(self, key) return key == "Interactable_Focus" and mouseDown == 1 end,
                  getKey = function(self, key) return key == "Interactable_Focus" and mouseDown ~= nil end }
g_GUI = { anyPopupActive = function() return false end, isMouseCursorVisible = function() return false end }
touched = 0
WidgetInteractionComponent = { hitWidget = function(range) assert(range == 5) touched = touched + 1 end }
g_controlCenter = { getTime = function() return clock end }
Input = { getMousePosition = function() return { x = 0, y = 0 } end }
Vector2 = { zero = { x = 0, y = 0 } }
Vector3 = {}
Vector3.__index = Vector3
Vector3.__sub = function(a, b) return Vector3.new(a.x - b.x, a.y - b.y, a.z - b.z) end
function Vector3.new(x, y, z) return setmetatable({ x = x, y = y, z = z }, Vector3) end
Vector3.zero, Vector3.one = Vector3.new(0, 0, 0), Vector3.new(1, 1, 1)
function Vector3.dotProduct(a, b) return a.x * b.x + a.y * b.y + a.z * b.z end
function Vector3.distanceTo(a, b) local d = a - b return math.sqrt(Vector3.dotProduct(d, d)) end
Transform = { identity = 0, lerp = function(a, b, t) return b end }
Rotator = quiet
TableUtil = { isEmpty = function(t) return t == nil or next(t) == nil end }
sounds2D = 0
GameplayStatics = { playSound2D = function() sounds2D = sounds2D + 1 end, spawnSoundAtLocation = function() return nil end, getIsPaused = function() return false end,
                    getViewTarget = function() return nil end }
Utils = { setMaterialParameterBool = function() end, setMaterialParameterNumber = function() end, sign = function(v) return v < 0 and -1 or v > 0 and 1 or 0 end }
PrimitiveComponent = { createMaterialInstanceDynamic = function() return {} end }
Object = { isValid = function() return true end }
-- meshes: { car = vehicle, name = ..., bones = { [bone] = place in the car } }; an animation instance is its mesh
SceneComponent = { setActive = function() end, attachToComponent = function() end, getActor = function(mesh) return mesh.car.vehicleBody end,
                   getLocation = function(mesh) return Vector3.new(mesh.car.center, 0, 0) end }
SkeletalMeshComponent = { getAnimInstance = function(mesh) return mesh end,
  getBoneTransform = function(mesh, bone)
    local x = mesh.car.bones[bone]
    return x ~= nil and { location = Vector3.new(mesh.car.center + x, 1, 1) } or nil
  end }
Actor = { getForwardVector = function(body) return Vector3.new(1, 0, 0) end, getLocation = function(body) return Vector3.new(body.car.center, 0, 0) end,
          getSceneComponent = function(body, name) body.meshes[name] = body.meshes[name] or { car = body.car, name = name, times = {} } return body.meshes[name] end }
AnimInstance = { setAnimationTime = function(anim, name, t) anim.times[name] = t end, setAnimationSequence = function() end,
                 setBoneScale = function() end, setBoneTransform = function() end }
Interactable = { getHitBone = function() if aim ~= nil then return aim.mesh, aim.bone end end, getHitStaticMesh = function() return nil end }
RailwaySystem = { getLocation = function(s, d) if s == 1 then return Vector3.new(d, 0, 0) end end }
local hud = setmetatable({}, { __index = function() return function() end end })
g_scenario = { getHUD = function() return { getInteractionHUD = function() return hud end, getInteractionSliderHUD = function() return hud end, getInputInfoHUD = function() return hud end } end }
'''

CLASS = r'''
function Class(name, base, parent)
  base = base or {}
  base._mt = { __index = base }
  base.class = function() return base end
  base.className = function() return name end
  base.parentClass = parent ~= nil and function() return parent end or nil
  base.emptyNew = function(class) return setmetatable({}, class._mt) end
  base.inheritsFrom = function(self, other)
    local c = base
    while c ~= nil do
      if c == other then return true end
      c = c.parentClass ~= nil and c.parentClass() or nil
    end
    return false
  end
  if parent ~= nil then setmetatable(base, { __index = parent }) end
  return base
end
'''

# what the game's classes do, as far as a click on a train goes
MODEL = r'''
local registered = {}
InteractableManager = Class("InteractableManager")
function InteractableManager.setup() g_interactableManager = g_interactableManager or InteractableManager:emptyNew() return g_interactableManager end
function InteractableManager:registerInteractable(i, mesh, bone) registered[mesh] = registered[mesh] or {}; registered[mesh][bone:lower()] = i end
function InteractableManager:getInteractable(mesh, bone) return registered[mesh] ~= nil and registered[mesh][(bone or "?"):lower()] or nil end
function InteractableManager:onInteraction(mesh, bone, isHovered, isFocused)
  local interactable = self:getInteractable(mesh, bone)
  if isFocused then
    if interactable ~= self.interactable and self.interactable ~= nil then self.interactable:onFocused(false) end
    self.interactable = interactable
  end
end
function InteractableManager:updateInteractables()
  local mesh, bone = Interactable.getHitBone()
  if g_inputMapper:getKeyDown("Interactable_Focus") then
    self:onInteraction(mesh, bone, false, true)
    WidgetInteractionComponent.hitWidget(5)
  elseif not g_inputMapper:getKey("Interactable_Focus") then self:onInteraction(nil, nil, false, true) end
  self:onInteraction(mesh, bone, true, false)
end
function InteractableManager:update() if self.interactable ~= nil then self.interactable:onFocused(true) end end

BaseInteractable = Class("BaseInteractable")
function BaseInteractable:new(mesh, data)
  self = self:emptyNew()
  self.name, self.skeletalMeshId, self.animInstance, self.boneName, self.clickCount, self.wasPressed = data.name, mesh, mesh, data.boneName, 0, false
  self.callback = function() end
  InteractableManager.setup():registerInteractable(self, mesh, data.boneName)
  return self
end
function BaseInteractable:setCallback(f) self.callback = f end
function BaseInteractable:onFocused(on) if self.wasPressed ~= on then self.wasPressed = on; self.callback(on) end end
function BaseInteractable:updateKeyInput() end
function BaseInteractable:getLocation() local t = SkeletalMeshComponent.getBoneTransform(self.skeletalMeshId, self.boneName) return t and t.location end
InteractableButton = Class("InteractableButton", nil, BaseInteractable)
function InteractableButton:onFocused(on) self.isPressedMouse = on end
function InteractableButton:updateKeyInput()
  if (self.isPressedMouse or false) ~= self.wasPressed then self.wasPressed = self.isPressedMouse or false; self.callback(self.wasPressed, 0) end
end

VehicleCabDoor = Class("VehicleCabDoor")
function VehicleCabDoor:new(manager, data)
  self = self:emptyNew()
  self.vehicle, self.doorStateIndex, self.isUnlocked, self.cabAnimSequences, self.prevents, self.interactableAliases = manager.vehicle, 1, true, data.cabAnimSequences, data.preventsTraction, {}
  self.interactable = BaseInteractable:new(Actor.getSceneComponent(self.vehicle.vehicleBody, data.skeletalMesh), data.interactable)
  self.interactable:setCallback(function(isDown) data.interactable.callback(self, isDown) end)
  self.till = 0
  return self
end
function VehicleCabDoor:canPreventTraction() return self.prevents or false end
function VehicleCabDoor:blockInteraction() return not self.vehicle:getTrainComposition():allowUserInteractions() end
function VehicleCabDoor:update() end
function VehicleCabDoor:evaluateInteraction()
  if clock < self.till then return end
  self.doorStateIndex = self.doorStateIndex % #self.cabAnimSequences + 1
  self.till = clock + self.cabAnimSequences[self.doorStateIndex].animWithSound.animationDuration
  GameplayStatics.playSound2D()
end

VehicleDoor = Class("VehicleDoor")
function VehicleDoor:new(manager, data)
  self = self:emptyNew()
  self.vehicle, self.side, self.animTimeTarget, self.animTimeCurrent, self.isUnlocked, self.doorInteractables = manager.vehicle, data.side, 0, 0, false, {}
  for kind, class in pairs({ btnCloseDoor = InteractableButton, doors = BaseInteractable }) do
    for _, d in pairs(data.interactables[kind]) do
      local i = class:new(Actor.getSceneComponent(self.vehicle.vehicleBody, d.skeletalMesh), d)
      i:setCallback(function(isDown, duration) d.callback(self, isDown, duration) end)
      table.insert(self.doorInteractables, i)
    end
  end
  return self
end
function VehicleDoor:setIsUnlocked(on) self.isUnlocked = on; if not on then self.animTimeTarget = 0 end end
function VehicleDoor:openDoor() if self.isUnlocked then self.animTimeTarget = 1 end end
function VehicleDoor:closeDoor() self.animTimeTarget = 0 end
function VehicleDoor:closeDoorSoftly() self.animTimeTarget = 0 end
function VehicleDoor:update(dt)
  if self.vehicle:getTrainComposition():allowUserInteractions() then for _, i in ipairs(self.doorInteractables) do i:updateKeyInput(dt, true) end end
end

DoorManager = Class("DoorManager")
function DoorManager:new(vehicle)
  self = self:emptyNew()
  self.vehicle, self.doorsUnlocked, self.doorsToUnlock, self.passengerDoors, self.cabDoors = vehicle, { [-1] = false, [1] = false }, {}, {}, {}
  return self
end
function DoorManager:onBodyCreated()
  for _, d in ipairs(self.vehicle.dataTable.doors.passengerDoors) do
    local door = VehicleDoor:new(self, d)
    table.insert(self.passengerDoors, door)
    if self.doorsUnlocked[door.side] then door:setIsUnlocked(true) end
  end
  for _, d in ipairs(self.vehicle.dataTable.doors.cabDoors) do table.insert(self.cabDoors, VehicleCabDoor:new(self, d)) end
end
function DoorManager:onBodyDestroyed() self.passengerDoors, self.cabDoors = {}, {} end
function DoorManager:unlockDoors(side) self.doorsUnlocked[side] = true; for _, d in ipairs(self.passengerDoors) do if d.side == side then d:setIsUnlocked(true) end end end
function DoorManager:lockDoors(side) self.doorsUnlocked[side] = false; for _, d in ipairs(self.passengerDoors) do if d.side == side then d:setIsUnlocked(false) end end end
function DoorManager:update(dt) for _, d in ipairs(self.passengerDoors) do d:update(dt) end end

InteractableComponent = Class("InteractableComponent")
function InteractableComponent:new(vehicle) self = self:emptyNew(); self.vehicle = vehicle; self:onBodyDestroyed(); return self end
function InteractableComponent:onBodyDestroyed() self.vehicleInteractables, self.interactablesWithAnim = {}, {} end
function InteractableComponent:onBodyCreated()
  local v = self.vehicle.dataTable.interactables.vehicleInteractables
  for kind, class in pairs({ buttons = InteractableButton, ladders = InteractableLadder, fixtures = InteractableFixture, interactablesWithAnim = BaseInteractable }) do
    for name, d in pairs(v[kind] or {}) do
      local i = class:new(Actor.getSceneComponent(self.vehicle.vehicleBody, d.skeletalMesh), d)
      if d.callback ~= nil then i:setCallback(function(isDown) d.callback(self.vehicle, isDown, 0) end) end
      self.vehicleInteractables[name] = i
      if kind == "interactablesWithAnim" then
        local sequences = {}
        for n, s in pairs(d.animationSequences) do sequences[n] = { animationDuration = s.animationDuration, animationCurrentTime = 0, rateScale = 1, isOver = false } end
        self.interactablesWithAnim[name] = { animInteractable = i, animSequences = sequences, animNameABP = d.animNameABP }
      end
    end
  end
end
function InteractableComponent:update(dt)
  if not self.vehicle:getTrainComposition():allowUserInteractions() then return end
  for _, i in pairs(self.vehicleInteractables) do i:updateKeyInput(dt, false) end
  for _, t in pairs(self.interactablesWithAnim) do
    local s = t.animSequences[t.currentAnimSequence]
    if s ~= nil then s.animationCurrentTime = s.animationCurrentTime + dt; s.isOver = s.animationDuration < s.animationCurrentTime end
  end
end
function InteractableComponent:EvaluateInteraction(name, names)
  local t = self.interactablesWithAnim[name]
  local s = t.animSequences[t.currentAnimSequence]
  if s ~= nil and not s.isOver then return end
  local i = t.animInteractable
  i.clickCount = i.clickCount >= #names and 1 or i.clickCount + 1
  t.currentAnimSequence = names[i.clickCount]
  t.animSequences[t.currentAnimSequence].animationCurrentTime, t.animSequences[t.currentAnimSequence].isOver = 0, false
end
'''

TRAIN = r'''
InteractableLadder = Class("InteractableLadder", nil, BaseInteractable)
InteractableFixture = Class("InteractableFixture", nil, BaseInteractable)
for _, c in ipairs({ InteractableLadder, InteractableFixture }) do
  c.new = function(self, mesh, data) local i = BaseInteractable:new(mesh, data); return setmetatable(i, c._mt) end
  c.onFocused = function(self, on) if on and not self.wasPressed then self.used = (self.used or 0) + 1 end self.wasPressed = on end
end
InteractableManager.setup()

Vehicle = Class("Vehicle")
function Vehicle:getComponent(class) return self.components[class] end
function Vehicle:getOrientation() return 1 end
function Vehicle:getTrainComposition() return self.composition end
function Vehicle:needsDetailUpdate() return true end
function Vehicle:getIsAIControlled() return self.composition.aiController ~= nil end
function Vehicle:getCurrentSpeed() return 0 end
function Vehicle:getCurrentWheelSpeed() return 0 end
function Vehicle:getCurrentStation() return nil end
function Vehicle:isCameraWithin() return false end
function Vehicle:callEvent() end

local function sequences(n, text)
  local out = {}
  for i = 1, n do out[i] = { doorState = i == 1 and 1 or 3, doorStateText = text or "$SSB_ia_CabDoorOpen", animWithSound = { animationDuration = 0.5, animationPath = "p", soundPath = "s", rateScale = 1 } } end
  return out
end
local function cabDoor(bone, check, more)
  local d = { skeletalMesh = "Interior", boneName = bone, animNameABP = bone, cabAnimSequences = sequences(2), interactable = { name = "$door", boneName = bone,
    callback = function(door, isDown) if isDown and not (check and door:blockInteraction()) then door:evaluateInteraction() end end } }
  for k, v in pairs(more or {}) do d[k] = v end
  return d
end
local function passengerDoor(n, side)
  local id = n .. (side == -1 and "L" or "R")
  return { side = side, animNameABP = id, animationPath = "p", animationLength = 1, durationOpen = 1, durationClose = 1, audioComponent = "Audio", animCloseWaitTimer = 0,
    doorMeshes = { { skeletalMesh = "Door" .. id, lightMaterialSlot = 1 } }, isAccessibleAccess = true, x = ({ 5, 0, -5 })[n],
    interactables = {
      doors = { wing = { name = "$open", skeletalMesh = "Door" .. id, boneName = "wing" .. id, callback = function(door, isDown) if isDown then door:openDoor() end end } },
      btnCloseDoor = { close = { name = "$close", skeletalMesh = "Interior", boneName = "close" .. id, callback = function(door, isDown)
        if held then           -- as the DT4's: closes while it is held
          if isDown then door:closeDoor() else door:openDoor() end
        elseif isDown then door:closeDoor() end
      end } },
    } }
end
local function seat(name)
  return { name = "$seat", skeletalMesh = "Interior", boneName = name, animNameABP = name,
    animationSequences = { open = { animationDuration = 0.6, animationPath = "p" }, close = { animationDuration = 0.6, animationPath = "p" } },
    callback = function(vehicle, isDown) if isDown then vehicle:getComponent(InteractableComponent):EvaluateInteraction(name, { "open", "close" }) end end }
end

function makeCar(composition, n)
  local v = Vehicle:emptyNew()
  local first = n == 1
  v.composition, v.center, v.components, v.cabs = composition, 100 - (n - 1) * 20, {}, {}
  v.bones = { back = 6.5, window = 3, checked = -3, cabWindow = 7.5, side = 7, seatA = 2, seatB = -2, seatCab = 6.2, visor = 8.5, ladder = 7, open2R = 0, driver = 8 }
  v.dataTable = {
    doors = {
      passengerDoors = { passengerDoor(1, -1), passengerDoor(2, -1), passengerDoor(3, -1), passengerDoor(1, 1), passengerDoor(2, 1), passengerDoor(3, 1) },
      cabDoors = first and { cabDoor("back", false), cabDoor("window", false), cabDoor("checked", true), cabDoor("cabWindow", false, { cabAnimSequences = sequences(2, "$G1E_ia_WindowOpen") }), cabDoor("side", false, { preventsTraction = true }) }
        or { cabDoor("back", false), cabDoor("window", false) },
    },
    interactables = { vehicleInteractables = {
      buttons = { accessible = { name = "$open", skeletalMesh = "Interior", boneName = "open2R", callback = function(vehicle, isDown) if isDown then vehicle:getComponent(DoorManager).passengerDoors[5]:openDoor() end end } },
      ladders = first and { ladder = { name = "$ladder", skeletalMesh = "Interior", boneName = "ladder" } } or nil,
      fixtures = first and { visor = { name = "$visor", skeletalMesh = "Interior", boneName = "visor" } } or nil,
      interactablesWithAnim = first and { seatB = seat("seatB"), seatA = seat("seatA"), seatCab = seat("seatCab") } or nil,
    } },
  }
  v.components[DoorManager] = DoorManager:new(v, v.dataTable)
  v.components[InteractableComponent] = InteractableComponent:new(v, v.dataTable)
  if first then v.cabs[1] = { cabOrientation = 1, modules = {}, interactables = {}, cabData = { companion = { partitionCabDoor = 1, entries = {} } } } end
  createBody(v)
  return v
end
function createBody(v)
  v.vehicleBody = { car = v, meshes = {} }
  for _, c in pairs(v.components) do c:onBodyCreated() end
  for i, door in ipairs(v.components[DoorManager].passengerDoors) do
    door.getExteriorLocation = function() return Vector3.new(v.center + v.dataTable.doors.passengerDoors[i].x, door.side * 1.5, 0) end
  end
  for _, cab in ipairs(v.cabs) do
    cab.iaCabSeat = BaseInteractable:new(Actor.getSceneComponent(v.vehicleBody, "Cab"), { name = "$driver", boneName = "driver" })
    cab.iaCabSeat:setCallback(function(isDown) if isDown then seatClicked = (seatClicked or 0) + 1 end end)
    v.bones.lever = 8.3
    cab.interactables = { iaCabSeat = cab.iaCabSeat, lever = BaseInteractable:new(Actor.getSceneComponent(v.vehicleBody, "Cab"), { name = "$lever", boneName = "lever" }) }
    cab.interactables.lever:setCallback(function(isDown) if isDown then leverMoved = true end end)
  end
end
function destroyBody(v)
  for _, c in pairs(v.components) do c:onBodyDestroyed() end
  v.vehicleBody = nil
end

composition = {}
function composition:getVehicles() return self.vehicles end
function composition:getTrainFront() return 1, 110 end
function composition:getTrainRear() return 1, 70 end
function composition:getActiveCab() return nil end
function composition:allowUserInteractions() return self.aiController == nil or mayUse == true end
composition.vehicles = { makeCar(composition, 1), makeCar(composition, 2) }

function doorOf(car, index) return composition.vehicles[car].components[DoorManager].passengerDoors[index] end
function cabDoorOf(car, index) return composition.vehicles[car].components[DoorManager].cabDoors[index] end
function seatOf(name) return composition.vehicles[1].components[InteractableComponent].interactablesWithAnim[name] end
function isOpen(car, index) return doorOf(car, index).animTimeTarget > 0.5 end

-- the game's updates, then the mod's
function frame(dt, driving)
  clock = clock + dt
  g_interactableManager:updateInteractables(dt)
  g_interactableManager:update(dt)
  if mouseDown ~= nil then mouseDown = mouseDown + 1 end
  for _, v in ipairs(composition.vehicles) do
    if v.vehicleBody ~= nil then for _, c in pairs(v.components) do c:update(dt) end end
  end
  local train = MP_World.trains[7]
  mirrorTimer = (mirrorTimer or 0) - dt
  if MP_Takeover.driving ~= nil then
    MP_Doors.report(MP_Takeover.driving, function(d) table.insert(sentDoors, d) end)
    MP_Vehicle.report(MP_Takeover.driving, function(d) table.insert(sentVehicle, d) end)
  elseif train.driverId ~= nil and train.doorMirror ~= nil and mirrorTimer <= 0 then
    mirrorTimer = MP_Doors.APPLY_INTERVAL
    MP_Doors.apply(puppet.controller, train.doorMirror)
  end
  MP_Vehicle:updateNoPause(dt)
  MP_Use:updateNoPause(dt)
end

puppet = { id = 7, composition = composition, controller = { trainComposition = composition, trainId = 7 } }
MP_Puppets = { puppets = { [7] = puppet }, isActive = function() return true end }
function drive(isMine)
  puppet.driven = isMine
  composition.aiController = not isMine and {} or nil
  MP_Takeover.driving = isMine and { trainId = 7, composition = composition, mode = "player" } or nil
end
'''

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def game_source(name):
    """The game's Lua, decompiled. Values the decompiler lost ("return nil, ", "(a, )") are nil, and a "return" in the
    middle of a file (Class.lua: only declarations for the editor follow it) ends the file."""
    with open(os.path.join(GAME_LUA, name), encoding="utf-8") as f:
        text = f.read()
    text = re.split(r"^return\n\n", text, maxsplit=1, flags=re.M)[0]
    text = re.sub(r"^(\s*return [^\n{]*),[ \t]*$", r"\1, nil", text, flags=re.M)
    text = re.sub(r",[ \t]*\)", ", nil)", text)
    return re.sub(r",[ \t]*,", ", nil,", text)


REAL = ["RailVehicle/Components/Subcomponents/VehicleCabDoor.lua", "RailVehicle/Components/Subcomponents/VehicleDoor.lua",
        "RailVehicle/Components/DoorManager.lua", "RailVehicle/Components/InteractableComponent.lua"]

ANNA, BERT, CARL = 5, 8, 9
DOOR, WINDOW, SEAT, CAB_DOOR = 1, 2, 3, 4


class Game:
    def __init__(self, player_id, real):
        self.id = player_id
        self.lua = lj.LuaRuntime(unpack_returned_tuples=True)
        self.lua.execute(ENGINE)
        if real:
            for name in ["Essentials/Class.lua", "Essentials/InteractableManager.lua",
                         "RailVehicle/Cab/BaseInteractable.lua", "RailVehicle/Cab/InteractableButton.lua"] + REAL:
                self.lua.execute(game_source(name))
        else:
            self.lua.execute(CLASS)
            self.lua.execute(MODEL)
        for name in ("MP_Protocol.lua", "MP_Doors.lua", "MP_World.lua", "MP_Vehicle.lua", "MP_Use.lua"):
            with open(os.path.join(LUA_DIR, name), encoding="utf-8") as f:
                self.lua.execute(f.read())
        load_patches(self.lua)
        self.lua.execute(TRAIN)
        self.lua.execute(f"MP_Session.server.playerId = {player_id}; MP_World.trains = {{ [7] = {{ id = 7, speed = 0, doors = 'closed' }} }}; drive(false)")

    def ex(self, code):
        self.lua.execute(code)

    def ev(self, code):
        return self.lua.eval(code)

    def take(self, name):
        """What was sent, as Python data."""
        out = [self.plain(d) for d in self.lua.globals()[name].values()]
        self.ex(f"{name} = {{}}")
        return out

    def plain(self, v):
        if lj.lua_type(v) != "table":
            return v
        if len(v) > 0 or not list(v.keys()):
            return [self.plain(x) for x in v.values()]
        return {k: self.plain(x) for k, x in v.items()}

    def table(self, v):
        if isinstance(v, dict):
            return self.lua.table_from({k: self.table(x) for k, x in v.items()})
        if isinstance(v, list):
            return self.lua.table_from([self.table(x) for x in v])
        return v

    def get(self, msg, data, reliable=True):
        data = P.roundtrip(msg, data, reliable=reliable)
        self.lua.globals().MP_World.onReliableMessage(self.lua.globals().MP_World, msg, self.table(data))


class World:
    """The three games and the server between them."""

    def __init__(self, real, driven=True):
        self.games = {i: Game(i, real) for i in (ANNA, BERT, CARL)}
        self.anna, self.bert, self.carl = (self.games[i] for i in (ANNA, BERT, CARL))
        self.driver, self.refuse, self.open = None, False, True
        self.uses, self.doors, self.vehicle, self.kept = [], None, {}, {}
        self.lag, self.time, self.late = 0, 0, []      # s a message of the server takes
        for g in self.games.values():
            g.ex("MP_World.trains[7].doors = 'open'")
        if driven:
            self.take_over()
        self.run(0.5)

    def tell(self, msg, data, to=None):
        for i in to or self.games:
            if self.lag > 0:
                self.late.append((self.time + self.lag, i, msg, data))
            else:
                self.games[i].get(msg, data)

    def take_over(self):
        self.driver = ANNA
        self.kept = {}
        self.anna.ex("drive(true)")
        self.tell(P.Msg.TRAIN_CONTROL, {"trainId": 7, "playerId": ANNA})

    def hand_back(self):
        self.driver = None
        self.anna.ex("drive(false)")
        self.tell(P.Msg.TRAIN_CONTROL, {"trainId": 7, "playerId": 0})
        for (car, key), e in self.vehicle.items():
            kind = {"d": WINDOW, "a": SEAT}.get(key[0]) if key[1:].isdigit() else None
            if kind and e["num"] != (1 if kind == WINDOW else 0):
                self.tell(P.Msg.TRAIN_USE, {"trainId": 7, "car": car, "kind": kind, "side": 0, "index": int(key[1:]), "state": int(e["num"])})
        self.doors, self.vehicle = None, {}

    def server(self):
        for d in self.anna.take("sentDoors"):
            d["cars"] = [{k: int(x) for k, x in c.items()} for c in d["cars"]]
            self.doors = d
            self.tell(P.Msg.TRAIN_DOORS, d, (BERT, CARL))
        for d in self.anna.take("sentVehicle"):
            for e in d["entries"]:
                self.vehicle[(e["car"], e["key"])] = e
            if d["entries"]:
                self.tell(P.Msg.TRAIN_VEHICLE, d, (BERT, CARL))
        for i, g in self.games.items():
            for d in g.take("sentUses"):
                d = P.roundtrip(P.Msg.PLAYER_USE, {k: int(v) for k, v in d.items()}, reliable=True)
                self.uses.append((i, d["kind"], d["car"], d["side"], d["index"], d["state"]))
                if self.refuse or i == self.driver:
                    continue
                if self.driver is None:
                    if d["kind"] != DOOR or self.open:
                        self.tell(P.Msg.TRAIN_USE, d)
                elif d["kind"] != DOOR or self.doors["cars"][d["car"] - 1]["unlocked"] & d["side"]:
                    self.tell(P.Msg.TRAIN_USE, d, (self.driver,))

    def run(self, seconds, dt=0.02):
        for _ in range(round(seconds / dt)):
            self.time += dt
            while self.late and self.late[0][0] <= self.time:
                _, i, msg, data = self.late.pop(0)
                self.games[i].get(msg, data)
            for g in self.games.values():
                g.lua.globals().frame(dt)
            self.server()

    def click(self, game, car, bone, mesh="Interior", hold=0.1, after=1.0):
        """Clicks on a bone of a car; the requests this led to."""
        before = len(self.uses)
        game.ex(f"aim = {{ mesh = Actor.getSceneComponent(composition.vehicles[{car}].vehicleBody, '{mesh}'), bone = '{bone}' }}; mouseDown = 1")
        self.run(hold)
        game.ex("aim, mouseDown = nil, nil")
        self.run(after)
        return [u[1:] for u in self.uses[before:]]

    def everywhere(self, code):
        return [g.ev(code) for g in self.games.values()]

    def warnings(self):
        return [line for g in self.games.values() for line in g.lua.globals().logs.values()]


def drivers_train(real):
    print("== doors of a train another player drives")
    w = World(real)
    a, b = w.anna, w.bert
    check(w.click(b, 1, "wing1R", "Door1R") == [] and w.everywhere("isOpen(1, 4)") == [False] * 3, "a locked door: nothing opens, nothing is asked")
    a.ex("for _, v in ipairs(composition.vehicles) do v.components[DoorManager]:unlockDoors(1) end")
    w.run(0.5)
    check(w.click(b, 1, "wing1R", "Door1R") == [(DOOR, 1, 2, 1, 1)], "unlocked: the request says which door, and open")
    check(w.everywhere("isOpen(1, 4)") == [True] * 3, "open for the driver, the passenger and who watches")
    check(w.everywhere("isOpen(1, 5)") == [False] * 3 and w.everywhere("isOpen(2, 4)") == [False] * 3, "no other door")
    check(w.click(b, 2, "wing3R", "Door3R") == [(DOOR, 2, 2, 3, 1)] and w.everywhere("isOpen(2, 6)") == [True] * 3, "another car, its last door")
    check(w.click(b, 1, "wing1R", "Door1R") == [], "a click on an open door asks for nothing")
    w.run(1)
    check(w.click(b, 1, "close1R") == [(DOOR, 1, 2, 1, 0)], "the close button works here too")
    check(w.everywhere("isOpen(1, 4)") == [False] * 3, "closed for everybody")
    w.run(3)
    check(w.everywhere("isOpen(1, 4)") == [False] * 3 and w.everywhere("isOpen(2, 6)") == [True] * 3, "and it stays like that")

    print("== a close button that has to be held")
    w.run(2)
    b.ex("held = true")
    asked = w.click(b, 2, "close3R", hold=1.0)
    check(asked == [(DOOR, 2, 2, 3, 0), (DOOR, 2, 2, 3, 1)], f"held: closing, let go: open again ({asked})")
    check(w.everywhere("isOpen(2, 6)") == [True] * 3, "open for everybody")
    w.lag = 0.3
    asked = w.click(b, 2, "close3R", hold=0.06, after=2)
    check(asked == [(DOOR, 2, 2, 3, 0), (DOOR, 2, 2, 3, 1)] and w.everywhere("isOpen(2, 6)") == [True] * 3, "also when it is let go before the driver's game answered")
    b.ex("held = nil")

    print("== doors that close a moment after the button (A3E: one of a pair after the other), at any moment")
    for g in w.games.values():
        g.ex('''late = 0
          local door = doorOf(2, 6)
          local update, button = door.update, door.doorInteractables
          door.update = function(self, dt) update(self, dt) if self.closeAt ~= nil and clock >= self.closeAt then self.closeAt = nil; self:closeDoor() end end
          for _, i in ipairs(door.doorInteractables) do
            if i.boneName == "close3R" then i:setCallback(function(isDown) if isDown then door.closeAt = clock + 0.3 end end) end
          end''')
    good = 0
    for _ in range(12):
        asked = w.click(b, 2, "close3R", after=1.5)
        good += asked == [(DOOR, 2, 2, 3, 0)] and w.everywhere("isOpen(2, 6)") == [False] * 3
        w.click(b, 2, "wing3R", "Door3R", after=1.52)        # 161 frames a round, the mirror looks every 10 or 11: each phase once
        good += w.everywhere("isOpen(2, 6)") == [True] * 3
    check(good == 24, f"what the driver's train still shows doesn't undo it ({good} of 24)")
    w.lag = 0

    print("== the driver locks to leave")
    a.ex("for _, v in ipairs(composition.vehicles) do v.components[DoorManager]:lockDoors(1) end")
    w.run(1.5)
    check(w.everywhere("isOpen(2, 6)") == [False] * 3, "all closed")
    for _ in range(5):
        w.click(b, 2, "wing3R", "Door3R", after=0.2)
    check(w.everywhere("isOpen(2, 6)") == [False] * 3, "clicking again and again opens nothing")
    order = {"trainId": 7, "car": 2, "kind": DOOR, "side": 2, "index": 3, "state": 1}
    w.tell(P.Msg.TRAIN_USE, order, (ANNA,))
    w.run(1)
    a.ex("for _, v in ipairs(composition.vehicles) do v.components[DoorManager]:unlockDoors(1) end")
    w.run(5)
    check(w.everywhere("isOpen(2, 6)") == [False] * 3 and a.ev("MP_Use.stats.refused") == 1,
          "a request that comes after locking is refused by the driver's game, for good")

    print("== the server refuses")
    w.refuse = True
    w.click(b, 1, "wing2R", "Door2R")
    check(b.ev("isOpen(1, 5)") and not a.ev("isOpen(1, 5)"), "the click works at once on the player's own screen")
    w.run(5)
    check(w.everywhere("isOpen(1, 5)") == [False] * 3 and b.ev("MP_Use.stats.undone") == 1, "without an answer it is undone")
    check(w.warnings() == [], f"no errors ({w.warnings()[:2]})")


def windows(real):
    print("== windows and seats of a train another player drives")
    w = World(real)
    a, b = w.anna, w.bert
    window = "cabDoorOf(1, 2).doorStateIndex"
    check(w.click(b, 1, "window") == [(WINDOW, 1, 0, 2, 2)] and w.everywhere(window) == [2, 2, 2], "a window opens for everybody")
    w.run(5)
    check(w.everywhere(window) == [2, 2, 2], "and stays open")
    check(w.click(b, 1, "window") == [(WINDOW, 1, 0, 2, 1)] and w.everywhere(window) == [1, 1, 1], "closed again")
    checked = "cabDoorOf(1, 3).doorStateIndex"
    check(w.click(b, 1, "checked") == [(WINDOW, 1, 0, 3, 2)] and w.everywhere(checked) == [2, 2, 2], "also one that only moves where the player may use the train")
    check(w.click(b, 2, "back") == [(WINDOW, 2, 0, 1, 2)] and w.everywhere("cabDoorOf(2, 1).doorStateIndex") == [2, 2, 2], "the end door of a car without a cab")
    state = "seatOf('seatA').animInteractable.clickCount % 2"
    check(w.click(b, 1, "seatA") == [(SEAT, 1, 0, 1, 1)] and w.everywhere(state) == [1, 1, 1], "a folding seat")
    moved = "seatOf('seatA').animInteractable.animInstance.times.seatA or seatOf('seatA').animSequences.open.animationCurrentTime"
    check(min(w.everywhere(moved)) >= 0.6, f"it moves in every game ({w.everywhere(moved)})")
    check(w.click(b, 1, "seatA") == [(SEAT, 1, 0, 1, 0)] and w.everywhere(state) == [0, 0, 0], "folded again")
    two = w.click(b, 1, "seatB", after=0.1) + w.click(b, 1, "seatA", after=1)
    check(two == [(SEAT, 1, 0, 2, 1), (SEAT, 1, 0, 1, 1)] and w.everywhere("seatOf('seatB').animInteractable.clickCount") == [1, 1, 1], "two things right after each other")

    print("== clicked on at any moment between two looks of the mirror (every 0.2 s)")
    right = 0
    for phase in range(24):
        state = 2 - phase % 2
        right += w.click(b, 1, "window", after=1.12) == [(WINDOW, 1, 0, 2, state)] and w.everywhere(window) == [state] * 3
    check(right == 24, f"what the driver's train still shows doesn't undo it ({right} of 24)")

    print("== the driver uses them, too")
    check(w.click(a, 1, "window") == [] and w.everywhere(window) == [2, 2, 2], "nothing to ask: seen as anything on their train")
    before = b.ev("sounds2D"), w.carl.ev("sounds2D")
    w.click(a, 1, "window")
    check((b.ev("sounds2D"), w.carl.ev("sounds2D")) == before, "without its sound everywhere")

    print("== the server refuses")
    w.refuse = True
    w.click(b, 1, "window")
    check(w.everywhere(window) == [1, 2, 1], "open on the player's own screen only")
    w.run(5)
    check(w.everywhere(window) == [1, 1, 1], "undone")
    check(w.warnings() == [], f"no errors ({w.warnings()[:2]})")

    print("== a work wagon: no passenger doors, so its gates aren't folding seats")
    w = World(real)
    for g in w.games.values():
        g.ex("composition.vehicles[1].components[DoorManager].passengerDoors = {}")
    check(w.click(w.bert, 1, "seatA") == [] and w.everywhere("seatOf('seatA').animInteractable.clickCount") == [0, 1, 0], "only on the player's own screen, nothing is asked")
    w.tell(P.Msg.TRAIN_USE, {"trainId": 7, "car": 1, "kind": SEAT, "side": 0, "index": 1, "state": 1}, (ANNA,))
    w.run(5)
    check(w.anna.ev("seatOf('seatA').animInteractable.clickCount") == 0 and w.anna.ev("#MP_Use.orders") == 0, "and refused if somebody asks anyway")


def cabs(real):
    print("== nobody else uses the cab of a train another player drives")
    w = World(real)
    a, b = w.anna, w.bert
    b.ex("mayUse = true")        # even if the game would let them
    for bone, index, what in (("back", 1, "the door the cab names"), ("cabWindow", 4, "the window beside the driver"), ("side", 5, "a door that keeps the train from moving")):
        asked = w.click(b, 1, bone)
        check(asked == [] and w.everywhere(f"cabDoorOf(1, {index}).doorStateIndex") == [1, 1, 1], what)
    check(w.click(b, 1, "seatCab") == [] and w.everywhere("seatOf('seatCab').animInteractable.clickCount") == [0, 0, 0], "the cab's folding seat")
    w.click(b, 1, "visor")
    w.click(b, 1, "lever", "Cab")
    check(b.ev("composition.vehicles[1].components[InteractableComponent].vehicleInteractables.visor.used == nil and leverMoved == nil"), "sun visor and levers")
    check(b.ev("MP_Use.stats.blocked") >= 5, "blocked, not undone")
    w.click(b, 1, "driver", "Cab")
    check(b.ev("seatClicked") == 1, "the driver's seat answers: the game says who drives")
    w.click(b, 1, "ladder")
    check(b.ev("composition.vehicles[1].components[InteractableComponent].vehicleInteractables.ladder.used") == 1, "ladders stay")

    print("== touch screens")
    for g, x, may, what in ((b, 107, False, "in the cab of a train another player drives"), (b, 101, False, "through its door"), (b, 95, True, "further away"), (a, 107, True, "the driver's own")):
        g.ex(f"touched, g_cameraLocation = 0, Vector3.new({x}, 0, 0)")
        w.click(g, 1, "nothing")
        check(g.ev("touched") == int(may), what)

    print("== the driver departs")
    a.ex("composition.vehicles[1].components[DoorManager].cabDoors[1]:evaluateInteraction()")
    w.run(1)
    w.tell(P.Msg.TRAIN_DEPART, {"trainId": 7, "load": 0})
    w.run(2)
    check(w.everywhere("cabDoorOf(1, 1).doorStateIndex") == [2, 2, 2], "their cab's door is their business")
    a.ex("composition.vehicles[1].components[DoorManager].cabDoors[1]:evaluateInteraction()")
    w.run(1)

    print("== a request for a cab's thing is refused by the driver's game")
    for kind, index in ((WINDOW, 1), (WINDOW, 4), (WINDOW, 5), (WINDOW, 9), (SEAT, 3), (SEAT, 7), (CAB_DOOR, 1), (CAB_DOOR, 5), (CAB_DOOR, 2), (9, 1)):
        w.tell(P.Msg.TRAIN_USE, {"trainId": 7, "car": 1, "kind": kind, "side": 0, "index": index, "state": 2 if kind in (WINDOW, CAB_DOOR) else 1}, (ANNA,))
    w.tell(P.Msg.TRAIN_USE, {"trainId": 7, "car": 9, "kind": WINDOW, "side": 0, "index": 2, "state": 2}, (ANNA,))
    w.tell(P.Msg.TRAIN_USE, {"trainId": 7, "car": 1, "kind": WINDOW, "side": 0, "index": 2, "state": 8}, (ANNA,))
    w.run(5)
    check([a.ev(f"cabDoorOf(1, {i}).doorStateIndex") for i in range(1, 6)] == [1] * 5 and a.ev("seatOf('seatCab').animInteractable.clickCount") == 0,
          "whatever the message says, also with numbers that don't exist")
    check(a.ev("#MP_Use.orders") == 0, "and forgotten")

    print("== the driver's own cab")
    w.click(a, 1, "back")
    w.click(a, 1, "lever", "Cab")
    check(w.everywhere("cabDoorOf(1, 1).doorStateIndex") == [2, 2, 2] and a.ev("leverMoved"), "works, and is seen")
    check(w.warnings() == [], f"no errors ({w.warnings()[:2]})")


def ai_train(real):
    print("== a train nobody drives")
    w = World(real, driven=False)
    a, b, c = w.anna, w.bert, w.carl
    for g in w.games.values():
        g.ex("mayUse = true; for _, v in ipairs(composition.vehicles) do v.components[DoorManager]:unlockDoors(1) end")
    check(w.click(b, 1, "wing1R", "Door1R") == [(DOOR, 1, 2, 1, 1)] and w.everywhere("isOpen(1, 4)") == [True] * 3, "a door opens for everybody")
    check(w.click(b, 2, "open2R") == [(DOOR, 2, 2, 2, 1)] and w.everywhere("isOpen(2, 5)") == [True] * 3, "also by a button elsewhere in the car")
    w.run(1)
    check(w.click(b, 1, "close1R") == [(DOOR, 1, 2, 1, 0)] and w.everywhere("isOpen(1, 4)") == [False] * 3, "and closes")
    check(w.click(b, 1, "window") == [(WINDOW, 1, 0, 2, 2)] and w.everywhere("cabDoorOf(1, 2).doorStateIndex") == [2, 2, 2], "a window")
    check(w.click(b, 1, "seatB") == [(SEAT, 1, 0, 2, 1)] and w.everywhere("seatOf('seatB').animInteractable.clickCount") == [1, 1, 1], "a seat")
    quick = 0
    for n in range(11):
        asked = w.click(b, 1, "back", hold=0.04, after=0.02)
        quick += asked == [(CAB_DOOR, 1, 0, 1, 2 - n % 2)] and w.everywhere("cabDoorOf(1, 1).doorStateIndex") == [2 - n % 2] * 3
        w.run(0.72)
    check(quick == 11, f"the cab's door, at once: nobody sees them walk through a closed one ({quick} of 11)")
    check(w.click(b, 1, "side") == [(CAB_DOOR, 1, 0, 5, 2)] and w.everywhere("cabDoorOf(1, 5).doorStateIndex") == [2, 2, 2], "also from outside")
    check(w.click(c, 1, "side") == [(CAB_DOOR, 1, 0, 5, 1)] and w.everywhere("cabDoorOf(1, 5).doorStateIndex") == [1, 1, 1], "somebody else closes it")
    check(w.click(b, 1, "cabWindow") == [] and w.everywhere("cabDoorOf(1, 4).doorStateIndex") == [1, 1, 1], "not the cab's window")
    w.click(b, 1, "seatCab")
    w.click(b, 1, "visor")
    w.click(b, 1, "lever", "Cab")
    b.ex("touched, g_cameraLocation = 0, Vector3.new(107, 0, 0)")
    w.click(b, 1, "nothing")
    check(b.ev("seatOf('seatCab').animInteractable.clickCount == 0 and leverMoved == nil and touched == 0 and "
               "composition.vehicles[1].components[InteractableComponent].vehicleInteractables.visor.used == nil"), "nothing else in its cab: seat, sun visor, levers, screens")
    w.click(b, 1, "driver", "Cab")
    check(b.ev("seatClicked") == 1, "but the driver's seat, to take over")

    c.ex("destroyBody(composition.vehicles[1]); createBody(composition.vehicles[1])")
    check(c.ev("cabDoorOf(1, 2).doorStateIndex") == 1, "a car far away loses its body")
    w.run(1.5)
    check(c.ev("cabDoorOf(1, 2).doorStateIndex") == 2 and c.ev("seatOf('seatB').animInteractable.clickCount") == 1, "and gets window and seat back with it")

    print("== it leaves")
    w.click(b, 1, "side", hold=0.04, after=0.1)        # still opening when the train departs
    check(w.everywhere("cabDoorOf(1, 1).doorStateIndex") == [2, 2, 2] and w.everywhere("cabDoorOf(1, 5).doorStateIndex") == [2, 2, 2], "both doors of its cab are open")
    w.open = False
    w.tell(P.Msg.TRAIN_DEPART, {"trainId": 7, "load": 0})
    w.run(1.5)
    check(w.everywhere("cabDoorOf(1, 1).doorStateIndex") == [1, 1, 1] and w.everywhere("cabDoorOf(1, 5).doorStateIndex") == [1, 1, 1], "they are closed, for everybody")
    check(w.everywhere("cabDoorOf(1, 2).doorStateIndex") == [2, 2, 2], "  the passengers' window stays open")
    w.run(2)
    check(w.click(b, 1, "back") == [(CAB_DOOR, 1, 0, 1, 2)] and w.everywhere("cabDoorOf(1, 1).doorStateIndex") == [2, 2, 2], "somebody in the cab can still get out")
    w.run(3)
    check(w.everywhere("cabDoorOf(1, 1).doorStateIndex") == [2, 2, 2] and w.everywhere("tostring(MP_World.trains[7].leaves)") == ["nil"] * 3, "  it isn't closed again before the next departure")
    w.tell(P.Msg.TRAIN_USE, {"trainId": 7, "car": 1, "kind": DOOR, "side": 2, "index": 3, "state": 1})
    w.run(1)
    check(w.everywhere("isOpen(1, 6)") == [False] * 3, "a request that comes too late opens nothing")
    for g in w.games.values():
        g.ex("mayUse = false; for _, v in ipairs(composition.vehicles) do v.components[DoorManager]:lockDoors(1) end")
    w.run(1)
    check(w.click(b, 1, "wing3R", "Door3R") == [] and w.everywhere("isOpen(1, 6)") == [False] * 3, "locked: nothing to ask")
    check(w.click(b, 2, "window") == [(WINDOW, 2, 0, 2, 2)] and w.everywhere("cabDoorOf(2, 2).doorStateIndex") == [2, 2, 2], "a window while it runs")
    w.refuse = True
    w.click(b, 2, "back")
    check(w.everywhere("cabDoorOf(2, 1).doorStateIndex") == [1, 2, 1], "refused:")
    w.run(5)
    check(w.everywhere("cabDoorOf(2, 1).doorStateIndex") == [1, 1, 1], "  undone, back to what it was")
    w.refuse = False

    print("== taken over and handed back")
    w.take_over()
    w.run(1)
    check(w.everywhere("cabDoorOf(1, 2).doorStateIndex") == [2, 2, 2] and all(g.ev("MP_World.trains[7].used == nil") for g in w.games.values()), "the open window stays open, now as the driver's client says")
    check(w.everywhere("cabDoorOf(1, 1).doorStateIndex") == [2, 2, 2], "so does the cab's door")
    check(w.click(b, 1, "back") == [] and w.everywhere("cabDoorOf(1, 1).doorStateIndex") == [2, 2, 2], "which is the driver's now")
    w.click(a, 1, "back")
    check(w.everywhere("cabDoorOf(1, 1).doorStateIndex") == [1, 1, 1], "  they close it")
    w.click(a, 1, "checked")
    w.click(b, 1, "window")
    check(w.everywhere("cabDoorOf(1, 3).doorStateIndex") == [2, 2, 2] and w.everywhere("cabDoorOf(1, 2).doorStateIndex") == [1, 1, 1], "one more opened, one closed")
    w.click(a, 1, "back")
    w.hand_back()
    w.run(3)
    check(w.everywhere("cabDoorOf(1, 1).doorStateIndex") == [2, 2, 2], "handed back: the cab's door stays as the driver left it")
    for g in w.games.values():
        g.ex("mayUse = true")
    check(w.click(c, 1, "back") == [(CAB_DOOR, 1, 0, 1, 1)] and w.everywhere("cabDoorOf(1, 1).doorStateIndex") == [1, 1, 1], "and is anybody's again")
    check(w.everywhere("cabDoorOf(1, 3).doorStateIndex") == [2, 2, 2] and w.everywhere("cabDoorOf(1, 2).doorStateIndex") == [1, 1, 1], "handed back: as they were left")
    check(w.warnings() == [], f"no errors ({w.warnings()[:2]})")


def main():
    for real in (False, True):
        if real and not os.path.isfile(os.path.join(GAME_LUA, REAL[0])):
            print("\nSKIPPED the game's own classes: MP_GAME_LUA not set")
            break
        print(f"\n######## {'the game' if real else 'a model'}'s classes")
        for part in (drivers_train, windows, cabs, ai_train):
            part(real)
    print()
    print("RESULT: " + ("ALL PASS" if not fails else f"{len(fails)} FAILED: " + "; ".join(fails)))
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
