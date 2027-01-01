"""Test of the vehicle state sync of player trains (Lua/MP_Vehicle.lua).

One physical train of three cars, as in test_doors: the driver's composition A spawned
from the east end, another player's puppet B from the west end (cars in the other order,
each the other way round in it), 8 m behind. B's middle car is a mirrored one (it faces
the other way physically too, as a car of the same type the other way round would).
Lights, horn, cab doors, destination displays, cab switches, buttons, levers and gauges
model the game's (LightManager, AudioManager, VehicleCabDoor, PIS, InteractableSwitch,
InteractableButton, AnalogInputDevice, AnalogGauge). Everything the driver does must
show on the same physical things of B, through the wire and a model of the server's
relay (the Rust server's own is tested in world/relay.rs and tests/test_server.py), which
passes on only what player 9 can see (INTEREST): outside when near, the cabs only when
the camera is close. Also: announcements go to B (its own stay silent), the AI's light
handling cannot undo the driver's lights, and after the hand-back the AI's are back.

  pip install lupa
  python tests/test_vehicle.py

The setting for other players' horns also runs on the game's own SettingsManager with
MP_GAME_LUA = the folder of the game's Lua scripts (as test_use.py).
"""
import os
import re
import sys

from lupa import luajit21 as lj

import codec as P
from codec import LUA_DIR, load_patches

STUBS = r'''
clock = 0
MP_Net = { now = function() return clock end, log = function(...) print(string.format(...)) end }
interestSent = {}
function MP_Net:sendReliable(connection, t, data) table.insert(interestSent, data) end
MP_Msg = { INTEREST = 57 }
MP_Session = { state = "connected", server = { playerId = 9, connection = "server" } }
EventManager = { addModListener = function() end }
MP_Gate = { addListener = function() end }

Vector3 = {}
Vector3.__index = Vector3
Vector3.__sub = function(a, b) return Vector3.new(a.x - b.x, a.y - b.y, a.z - b.z) end
function Vector3.new(x, y, z) return setmetatable({ x = x, y = y, z = z }, Vector3) end
function Vector3.dotProduct(a, b) return a.x * b.x + a.y * b.y + a.z * b.z end
function Vector3.distanceTo(a, b) local d = a - b return math.sqrt(Vector3.dotProduct(d, d)) end
TRACK = 2000
g_scenario = {}
RailwaySystem = {
  getLocation = function(s, d)
    if s == 1 then return Vector3.new(d, 0, 0) elseif s == 2 then return Vector3.new(TRACK - d, 0, 0) end
  end,
}

timeLerp = function(a, b, t, dt) return b end
Transform = { lerp = function(a, b, t) return t end }
AnimInstance = { setBoneTransform = function(anim, bone, tr) anim[bone] = tr end }
Utils = { setMaterialParameterNumber = function(mat, slots, v) mat.value = v end }
sounds = 0
GameplayStatics = { playSound2D = function() sounds = sounds + 1 end }

-- the game's classes (Essentials/Class.lua): instances look methods up in the class
function Class(name, parent)
  local c = {}
  c._mt = { __index = c }
  -- of instances and of classes
  c.inheritsFrom = function(self, other)
    return self == other or getmetatable(self) == other._mt or parent ~= nil and (parent == other or parent:inheritsFrom(other))
  end
  if parent ~= nil then setmetatable(c, { __index = parent }) end
  return c
end
function new(class, t) return setmetatable(t or {}, class._mt) end

LightManager = Class("LightManager")
function LightManager:setHeadLightState(direction, state, dim, index)
  for n, h in ipairs(self.headLights) do
    if h.direction == direction and (index == nil or index == n) then h.state = state; h.dimValue = dim or 1 end
  end
end
function LightManager:_setLight(light, isOn, dim) light.isOn = isOn; light.dimValue = (dim or 1) * (isOn and 1 or 0) end
function LightManager:setInteriorLightState(s) self.interiorLightState = s end
-- the AI's head and tail lights (on direction and cab changes)
function LightManager:_updateHeadTailLights(force)
  self.aiUpdates = (self.aiUpdates or 0) + 1
  for _, h in ipairs(self.headLights) do h.state = 1; h.dimValue = 1 end
  for _, t in ipairs(self.tailLights) do self:_setLight(t, false) end
end

AudioManager = Class("AudioManager")
function AudioManager:setHornState(on)
  local h = self.audioHorn[1]
  if on then h.isActive = true; h.wasReleased = false else h.wasReleased = true end
end

-- as in the game: the vehicles have their own classes derived from the game's
HK_AudioComponent = Class("HK_AudioComponent", AudioManager)

DoorManager = Class("DoorManager")
CabDoor = Class("VehicleCabDoor")
function CabDoor:evaluateInteraction()
  self.doorStateIndex = self.doorStateIndex % #self.cabAnimSequences + 1
  GameplayStatics.playSound2D()
  return self.doorStateIndex
end

PIS = Class("PIS")
function PIS:setDestination(d, line, text) self.destinationData = { d, line or "", text or "" } end
function PIS:enqueueAnnouncement(a, skipQueue) table.insert(self.played, { paths = table.concat(a.audioPaths, "|"), skipBell = a.skipBell, skipQueue = skipQueue }) end

Berlin_PIS = Class("Berlin_PIS", PIS)

InteractableSwitch = Class("InteractableSwitch")
function InteractableSwitch:setPosition(p, noPlayer, noCallback) self.positionCurrent = p; self.quiet = noPlayer and noCallback end
function InteractableSwitch:updatePose(dt) self.pose = self.positionCurrent end
InteractableButton = Class("InteractableButton")
AnalogInputDevice = Class("AnalogInputDevice")
function AnalogInputDevice:updatePose(dt) self.pose = self.valueVisual end
AnalogGauge = Class("AnalogGauge")
function AnalogGauge:updateGauge(target, dt) self._valueLast = target / 100; AnimInstance.setBoneTransform(self.animInstance, self.boneName, self._valueLast) end
Module = Class("Module")

Vehicle = {}
Vehicle.__index = Vehicle
function Vehicle:getComponent(class) return self.components[class] end
function Vehicle:getComponentOfType(class)
  for key, c in pairs(self.components) do if key == class or key:inheritsFrom(class) then return c end end
end
function Vehicle:getOrientation() return self.orientation end
function Vehicle:getTrainComposition() return self.composition end
function Vehicle:isCameraWithin(d) return cameraAt ~= nil and math.abs(cameraAt - self.center) <= d end

function makeCab(orientation)
  local cab = { cabOrientation = orientation, interactables = {}, modules = {} }
  cab.interactables.reverser = new(InteractableSwitch, { positionCurrent = 2 })
  local horn = new(InteractableButton, { isButtonDown = false, posePressed = "down", poseReleased = "up", animInstance = {},
                                          boneName = "b", lightMaterial = {}, materialParameterSlots = {}, lamp = 0 })
  horn.getEmissiveState = function() return horn.lamp end
  cab.interactables.hornButton = horn
  cab.interactables.throttle = new(AnalogInputDevice, { valueCurrent = 0, valueVisual = 0 })
  cab.agSpeed = new(AnalogGauge, { _valueLast = 0, animInstance = {}, boneName = "needle" })
  cab.modules[1] = new(Module, { gauges = { new(AnalogGauge, { _valueLast = 0, animInstance = {}, boneName = "p" }) } })
  return cab
end

-- physical cars: centre x, facing (+1 east)
PHYSICAL = { { center = 450, facing = 1 }, { center = 430, facing = -1 }, { center = 410, facing = 1 } }

Composition = {}
Composition.__index = Composition
function makeComposition(dir, shift, mirrored)
  local c = setmetatable({ dir = dir, shift = shift, vehicles = {} }, Composition)
  local order = dir == 1 and { 1, 2, 3 } or { 3, 2, 1 }
  for _, p in ipairs(order) do
    local facing = PHYSICAL[p].facing * ((mirrored or {})[p] and -1 or 1)
    local v = setmetatable({ composition = c, physical = p, center = PHYSICAL[p].center + shift, facing = facing,
                             orientation = facing * dir, vehicleBody = {}, components = {},
                             dataTable = { PIS = { announcementBell = { "/Game/A/Bell" }, announcementNextStop = { "/Game/A/Next" } } } }, Vehicle)
    local lm = new(LightManager, { interiorLightState = 3,
      headLights = { { direction = 1, state = 1, dimValue = 1 }, { direction = -1, state = 1, dimValue = 1 } },
      tailLights = { { direction = 1, isOn = false, dimValue = 0 }, { direction = -1, isOn = false, dimValue = 0 } },
      interiorCabLights = { { direction = 1, isOn = false, dimValue = 0 }, { direction = -1, isOn = false, dimValue = 0 } },
      exteriorLights = { { isOn = false, dimValue = 0 } } })
    v.components[LightManager] = lm
    v.components[HK_AudioComponent] = new(HK_AudioComponent, { audioHorn = { { isActive = false, wasReleased = false } } })
    v.components[DoorManager] = new(DoorManager, { cabDoors = {
      new(CabDoor, { doorStateIndex = 1, cabAnimSequences = { {}, {}, {} } }) } })
    v.components[Berlin_PIS] = new(Berlin_PIS, { vehicle = v, played = {}, destinationData = { 1, "U1", "Uhlandstr." } })
    v.cabs = { makeCab(1), makeCab(-1) }
    table.insert(c.vehicles, v)
  end
  return c
end
function Composition:getVehicles() return self.vehicles end
function Composition:getTrainFront()
  if self.dir == 1 then return 1, 460 + self.shift end
  return 2, TRACK - (400 + self.shift)
end
function Composition:getTrainRear()
  if self.dir == 1 then return 1, 400 + self.shift end
  return 2, TRACK - (460 + self.shift)
end

A = makeComposition(1, 0)                       -- the driver's
B = makeComposition(-1, -8, { [2] = true })     -- player 9's puppet: other end, middle car mirrored
B.mpTrainId = 7
puppet = { trainComposition = B }

function car(c, p) for _, v in ipairs(c.vehicles) do if v.physical == p then return v end end end

local function light(l) return l.isOn and string.format("%.2f", l.dimValue) or "off" end

-- what can be seen of a composition, physically: by car, by the end things face (E/W)
function physical(c, withCabs)
  local out = {}
  local function add(...) table.insert(out, string.format(...)) end
  for p = 1, 3 do
    local v = car(c, p)
    local function wend(direction) return direction * v.facing > 0 and "E" or "W" end
    local lm = v.components[LightManager]
    for _, h in ipairs(lm.headLights) do add("%d h%s=%d/%.2f", p, wend(h.direction), h.state, h.dimValue) end
    for _, t in ipairs(lm.tailLights) do add("%d t%s=%s", p, wend(t.direction), light(t)) end
    for _, t in ipairs(lm.interiorCabLights) do add("%d c%s=%s", p, wend(t.direction), light(t)) end
    add("%d x=%s", p, light(lm.exteriorLights[1]))
    add("%d il=%d", p, lm.interiorLightState)
    local horn = v.components[HK_AudioComponent].audioHorn[1]
    add("%d horn=%s", p, tostring(horn.isActive and not horn.wasReleased))
    add("%d door=%d", p, v.components[DoorManager].cabDoors[1].doorStateIndex)
    local d = v.components[Berlin_PIS].destinationData
    add("%d pis=%d/%s/%s", p, d[1], d[2], d[3])
    if withCabs then
      for _, cab in ipairs(v.cabs) do
        local e = wend(cab.cabOrientation)
        local i = cab.interactables
        add("%d k%s rev=%d horn=%s lamp=%s throttle=%.2f speed=%.2f pressure=%.2f", p, e, i.reverser.positionCurrent,
          tostring(i.hornButton.isButtonDown), tostring(i.hornButton.lightMaterial.value or i.hornButton.lamp),
          i.throttle.valueCurrent, cab.agSpeed._valueLast, cab.modules[1].gauges[1]._valueLast)
      end
    end
  end
  table.sort(out)
  return table.concat(out, "\n")
end

-- the driver's cab (east end of car 1) and its things
function driverCab() local v = car(A, 1) for _, cab in ipairs(v.cabs) do if cab.cabOrientation * v.facing > 0 then return cab end end end

activeCab = driverCab()
function A:getActiveCab() return activeCab end
A.timetable = { id = "26-12-16_First", getLatestUniqueId = function(self) return self.id end }
-- the cab of a composition at one physical end of a car (1 east, -1 west)
function cabOf(c, p, east) local v = car(c, p) for _, cab in ipairs(v.cabs) do if cab.cabOrientation * v.facing == east then return cab end end end
-- the cab player 9's client finds for the one the driver has on
function toldCab() return MP_Vehicle.cabNamed(B, MP_Doors.frameFor(puppet, train), MP_Vehicle.told(train, "cab").text) end
function toldCabIs(p, east) return rawequal(toldCab(), cabOf(B, p, east)) end

sent = {}
driving = { trainId = 7, composition = A }
MP_Takeover = { driving = driving }
-- as MP_Takeover: the horn every frame, then what changed
function report()
  local function send(d) table.insert(sent, d) end
  MP_Vehicle.watchHorn(driving, send)
  MP_Vehicle.report(driving, send)
end

train = { id = 7, driverId = 5, speed = 0, doorMirror = { segment = 1, distance = 460, receivedAt = 0 } }
MP_World = { trains = { [7] = train } }
MP_Puppets = { puppets = { [7] = { composition = B, controller = puppet } }, isActive = function() return true end }
'''

# the part of the game's SettingsManager (Content/Lua/SettingsManager.lua) a setting of a mod goes through
SETTINGS_MODEL = r'''
SettingsManager = Class("SettingsManager")
function SettingsManager:addSelect(category, name, data)
  local list = self.settingsByCategory[category]
  if list[name] ~= nil then return end
  local setting = {}
  for k, v in pairs(data) do setting[k] = v end
  setting.name = name; list[name] = setting; self.allSettings[name] = setting
  self:loadSetting(category, name, setting)
end
function SettingsManager:initializeSettings() for _, s in pairs(self.allSettings) do self:initializeSetting(s) end end
function SettingsManager:initializeSetting(s)
  if s.init ~= nil then s.values = s.init() end
  s.currentValue = s.default
end
function SettingsManager:applySetting(s) s.set(s.currentValue) end
function SettingsManager:loadSetting(category, name, s)
  local saved = self.fileData[category]
  if saved ~= nil and saved[name] ~= nil then s.currentValue = saved[name] end
end
function SettingsManager:getIndex(s, value) for k, v in pairs(s.values) do if v.value == value then return k end end return 1 end
'''

# My Games, and the game around the manager: a new Lua VM, the settings page, saving, loading
SETTINGS = r'''
debugprint = debugprint or function() end
function startVM(noMod, isLate)
  g_settingsManager = new(SettingsManager, { settingsByCategory = { gameplay = {}, audio = {}, video = {}, system = {} }, allSettings = {}, fileData = {}, lastSettingOrder = 0 })
  g_settingsManager:addSelect("system", "language", { type = "select", default = "en", values = { { value = "en" } }, set = function() end })
  if not noMod and not isLate then MP_Settings.listener.onStartGame() end
  firstUpdate()
  if isLate then MP_Settings.register() end
end
function firstUpdate()
  g_settingsManager:initializeSettings()
  g_settingsManager.fileData = file or {}
  for category, list in pairs(g_settingsManager.settingsByCategory) do
    for name, s in pairs(list) do g_settingsManager:loadSetting(category, name, s) end
  end
end
function saveSettings()
  file = {}
  for category, list in pairs(g_settingsManager.settingsByCategory) do
    file[category] = {}
    for name, s in pairs(list) do file[category][name] = s.currentValue end
  end
end
function hornSetting() return g_settingsManager.allSettings.MP_hearHorns end
-- the System page as SSB_Settings lists it: sections by name, what has none after them
function page()
  local names, settings = {}, g_settingsManager.settingsByCategory.system
  for name in pairs(settings) do table.insert(names, name) end
  table.sort(names, function(a, b)
    local s, t = settings[a], settings[b]
    if s.group ~= nil and t.group ~= nil then
      if s.group == t.group then return a < b end
      return s.group < t.group
    end
    return s.group ~= nil and t.group == nil or s.group == t.group and a < b
  end)
  local out, last = {}, nil
  for _, name in ipairs(names) do
    local s = settings[name]
    if s.group ~= nil and s.group ~= last then last = s.group; table.insert(out, "[" .. last .. "]") end
    if s.relevance == nil or s.relevance({}) then table.insert(out, name) end
  end
  return table.concat(out, " ")
end
function choose(index)
  hornSetting().currentValue = hornSetting().values[index].value
  saveSettings()
end
'''

GAME_LUA = os.environ.get("MP_GAME_LUA")
fails = []


def game_settings():
    """The functions of the game's SettingsManager that SETTINGS_MODEL stands in for."""
    with open(os.path.join(GAME_LUA, "SettingsManager.lua"), encoding="utf-8") as f:
        text = f.read()
    names = "addSelect|addSetting|initializeSettings|initializeSetting|applySetting|loadSetting|getIndex"
    found = re.findall(rf"^SettingsManager\.(?:{names}) = function.*?^end$", text, flags=re.M | re.S)
    assert len(found) == 7, len(found)
    return '''SettingsManager = Class("SettingsManager"); SettingsManager.validTypes = { slider = true, select = true }
      function getNoNil(a, b) if a == nil then return b end return a end
      TableUtil = { deepCopy = function(t) if type(t) ~= "table" then return t end
        local c = {} for k, v in pairs(t) do c[k] = TableUtil.deepCopy(v) end return c end }
      ''' + "\n".join(found)


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def main():
    lua = lj.LuaRuntime(unpack_returned_tuples=True)
    lua.execute(STUBS)
    for name in ("MP_Config.lua", "MP_Settings.lua", "MP_Doors.lua", "MP_Vehicle.lua", "MP_Use.lua", "MP_Announcements.lua"):
        with open(os.path.join(LUA_DIR, name), encoding="utf-8") as f:
            lua.execute(f.read())
    load_patches(lua)
    g = lua.globals()

    def to_py(t):
        return [dict(e) for e in t.values()]

    def wire(msg_type, data):
        return P.roundtrip(msg_type, data, reliable=True)

    class Relay:
        """The server's relay for train 7, driven by player 5, as mp-server/src/world/relay.rs:
        levels 1 and 2 kept, passed on to who sees that much; more seen: the newly seen levels."""
        def __init__(self):
            self.state, self.interest, self.sent = {}, {}, []

        def player_vehicle(self, player_id, d):
            if player_id != 5 or self.driver is None:
                return
            if d["level"] <= 2:
                for e in d["entries"]:
                    self.state[(e["car"], e["key"])] = (d["level"], e["num"], e["text"])
            needed = 1 if d["level"] == 3 else d["level"]
            for p, lv in sorted(self.interest.items()):
                if p != player_id and lv >= needed:
                    self.sent.append(([p], dict(d, trainId=7)))

        def player_interest(self, player_id, d):
            now = max([min(t["level"], 2) for t in d["trains"] if t["id"] == 7] or [0])
            before = self.interest.get(player_id, 0)
            for level in range(before + 1, now + 1):
                entries = [{"car": c, "key": k, "num": n, "text": t}
                           for (c, k), (lv, n, t) in sorted(self.state.items()) if lv == level]
                if entries and self.driver is not None:
                    self.sent.append(([player_id], {"trainId": 7, "level": level, "entries": entries}))
            self.interest[player_id] = now

        def handed_back(self):
            self.driver = None
            self.state.clear()

    w = Relay()
    w.driver = 5

    def to_player9():
        """What the server sent player 9: through the wire into its client."""
        out = [d for ids, d in w.sent]
        for ids, d in w.sent:
            check(ids == [9], "only to player 9") if ids != [9] else None
        w.sent.clear()
        for d in out:
            msg = wire(P.Msg.TRAIN_VEHICLE, d)
            msg["entries"] = lua.table_from([lua.table_from(e) for e in msg["entries"]])
            g.MP_Vehicle.receive(g.train, lua.table_from(msg), 9)
        return out

    def interest():
        """Player 9's client checks what it sees and tells the server."""
        before = len(g.interestSent)
        g.MP_Vehicle.updateInterest(g.MP_Vehicle, "server")
        if len(g.interestSent) > before:
            data = g.interestSent[len(g.interestSent)]
            w.player_interest(9, wire(P.Msg.INTEREST, {"trains": to_py(data.trains)}))
        return to_player9()

    def step(dt=0.25):
        """The driver reports, the server passes it on, player 9's client applies it."""
        g.clock += dt
        before = len(g.sent)
        g.report()
        for i in range(before + 1, len(g.sent) + 1):
            d = g.sent[i]
            w.player_vehicle(5, wire(P.Msg.PLAYER_VEHICLE, {"trainId": d.trainId, "level": d.level,
                                                             "entries": to_py(d.entries)}))
        got = to_player9()
        g.MP_Vehicle.applyAll(g.MP_Vehicle)
        g.MP_Vehicle.applyAllHorns(g.MP_Vehicle)
        return got

    def same(text, cabs):
        a, b = g.physical(g.A, cabs), g.physical(g.B, cabs)
        check(a == b, text)
        if a != b:
            for x, y in zip(a.split("\n"), b.split("\n")):
                if x != y:
                    print(f"   driver: {x}\n   puppet: {y}")

    print("== interest: nothing seen, nothing sent")
    for v in g.B.vehicles.values():
        v.vehicleBody = None
    interest()
    check(len(g.interestSent) == 1 and len(list(g.interestSent[1].trains)) == 0, "no body: interest in nothing")
    step()
    check(len(w.state) > 0, "the server keeps the driver's values")
    check(g.train.vehicleMirror is None, "player 9 got nothing")

    print("== near: the outside")
    for v in g.B.vehicles.values():
        v.vehicleBody = lua.table()
    got = interest()
    check(g.interestSent[len(g.interestSent)].trains[1].level == 1, "a car has a body: level 1")
    check(got and all(m["level"] == 1 for m in got), "the server sends what is seen outside, no cabs")
    lua.execute('''
      local lm = car(A, 1).components[LightManager]
      lm:setHeadLightState(1, 3, 0.5, 1)                         -- driver: high beam, dimmed, east end
      lm:_setLight(lm.tailLights[2], true, 0.8)                  -- tail light at the west end of car 1
      lm:_setLight(lm.interiorCabLights[1], true, 1)
      car(A, 3).components[LightManager]:_setLight(car(A, 3).components[LightManager].tailLights[2], true, 1)
      for _, v in ipairs(A.vehicles) do v.components[LightManager].interiorLightState = 2 end
      for _, v in ipairs(A.vehicles) do v.components[Berlin_PIS]:setDestination(5, "S9", "Sonderzug") end
      car(A, 2).components[LightManager]:_setLight(car(A, 2).components[LightManager].exteriorLights[1], true, 0.3)
    ''')
    step()
    same("lights, passenger lights and destination as the driver's (mirrored middle car too)", False)
    check(len(list(g.train.vehicleMirror[2])) == 0, "the cabs are not sent: not seen")

    print("== the cab in use and the timetable")
    told = lambda key: (lambda e: None if e is None else (e.num, e.text))(g.MP_Vehicle.told(g.train, key))
    check(told("cab") == (1, "1:kF1") and g.toldCabIs(1, 1), f"the driver's cab, on the puppet the same physical one ({told('cab')})")
    check(told("trip") == (0, "26-12-16_First"), "the timetable their train has")
    for p in (3, 2, 1):
        for east in (1, -1):
            g.activeCab = g.cabOf(g.A, p, east)
            got = step()
            check(g.toldCabIs(p, east) and [e["key"] for m in got for e in m["entries"]] == ["cab"],
                  f"car {p}, {'east' if east > 0 else 'west'} end: that one, sent alone")
    g.activeCab = None
    step()
    check(told("cab") == (1, "") and g.toldCab() is None, "no cab on: none")
    lua.execute("activeCab = driverCab(); driving.mode = 'ai'; A.timetable.id = '26-12-16_Second'")
    step()
    check(told("cab") == (2, "1:kF1") and told("trip") == (0, "26-12-16_Second"), "their local AI drives; the next service")
    lua.execute("driving.mode = nil; plan = A.timetable; A.timetable = nil")
    step()
    check(told("cab") == (1, "1:kF1") and told("trip") == (0, ""), "no service")
    g.A.timetable = g.plan
    step()
    lua.execute("for _, v in ipairs(B.vehicles) do v.components[LightManager]:_updateHeadTailLights(true) end; train.vehicleChanged = nil")
    g.MP_Vehicle.renew(g.train)
    g.MP_Vehicle.applyAll(g.MP_Vehicle, True)
    same("switching a cab on changes the puppet's lights: the driver's again on the next frame", False)

    print("== the AI's light handling does not undo them")
    lua.execute("for _, v in ipairs(B.vehicles) do v.components[LightManager]:_updateHeadTailLights(true) end")
    g.MP_Vehicle.applyAll(g.MP_Vehicle)
    same("set again on the next apply", False)

    print("== close: the cabs")
    g.cameraAt = 440
    got = interest()
    check(got and all(m["level"] == 2 for m in got), "the server sends the cabs once seen")
    g.MP_Vehicle.applyAll(g.MP_Vehicle)
    same("cabs as the driver's", True)
    lua.execute('''
      local cab = driverCab()
      cab.interactables.reverser.positionCurrent = 3
      cab.interactables.hornButton.isButtonDown = true
      cab.interactables.hornButton.lamp = 0.7
      cab.interactables.throttle.valueCurrent = 0.65
      cab.agSpeed._valueLast = 0.42
      cab.modules[1].gauges[1]._valueLast = 0.8
      car(A, 1).components[HK_AudioComponent]:setHornState(true)
      car(A, 1).components[DoorManager].cabDoors[1]:evaluateInteraction()
    ''')
    s0 = g.sounds
    step(0.6)
    same("switch, button, lamp, lever, gauges, horn, cab door", True)
    check(g.sounds == s0, "the cab door steps on the puppet without its 2D sound")
    sw = lua.eval("(function() local v = car(B, 1) for _, cab in ipairs(v.cabs) do if cab.cabOrientation * v.facing > 0 then return cab end end end)()")
    check(sw.interactables.reverser.quiet and sw.interactables.reverser.pose == 3, "switch set without sound and callback, posed")
    sw.agSpeed.updateGauge(sw.agSpeed, 10, 0.1)
    check(abs(sw.agSpeed._valueLast - 0.42) < 1e-6, "the puppet's own gauge update keeps the driver's value")

    print("== sending: only changes, gauges seldom")
    got = step()
    check(not got, "nothing changed: nothing sent")
    lua.execute("driverCab().agSpeed._valueLast = 0.425")
    got = step(0.6)
    check(not got, "a gauge moving less than GAUGE_STEP: not sent")
    lua.execute("driverCab().agSpeed._valueLast = 0.5")
    got = step(0.25)
    got = got + step(0.3)
    check(len(got) == 1 and got[0]["entries"][0]["key"].endswith(":g:agSpeed"), "a gauge that moved: sent, alone")
    lua.execute("car(A, 1).components[HK_AudioComponent]:setHornState(false)")
    step()
    step(0.5)
    same("horn off", True)

    print("== the horn: every press counts")
    lua.execute('''hornLog = {}
      -- a horn as the DT4's: its component notes the press itself, the sound fades on after it
      DT4_AudioComponent = Class("DT4_AudioComponent", AudioManager)
      function DT4_AudioComponent:setHornState(on)
        if on == self.isHornPressed then return end
        self.isHornPressed = on; self.audioHorn[1].isActive = true
      end
      function logHorn(audio)
        audio.setHornState = function(self, on) table.insert(hornLog, { on = on, at = clock }); return getmetatable(self).__index.setHornState(self, on) end
      end
      logHorn(car(B, 1).components[HK_AudioComponent])
      function press(on) car(A, 1).components[HK_AudioComponent]:setHornState(on) end''')

    def frame(*presses, deliver=True):
        """One frame at 60 fps: the driver's horn calls, sent; what arrived is played by player 9."""
        g.clock += 1 / 60
        for on in presses:
            g.press(on)
        before = len(g.sent)
        g.report()
        for i in range(before + 1, len(g.sent) + 1):
            d = g.sent[i]
            w.player_vehicle(5, wire(P.Msg.PLAYER_VEHICLE, {"trainId": d.trainId, "level": d.level, "entries": to_py(d.entries)}))
        got = to_player9() if deliver else []
        g.MP_Vehicle.applyAllHorns(g.MP_Vehicle)
        return [(e["key"], e["num"], e["text"]) for m in got for e in m["entries"] if e["key"] == "horn"]

    def heard():
        """[(length, pause before it)] of the presses player 9 heard, in ms"""
        log = [(h.on, h.at) for h in g.hornLog.values()]
        lua.execute("hornLog = {}")
        check([on for on, _ in log] == [True, False] * (len(log) // 2), "the horn starts and stops in turns")
        out, end = [], None
        for (_, start), (_, stop) in zip(log[::2], log[1::2]):
            out.append((round((stop - start) * 1000), None if end is None else round((start - end) * 1000)))
            end = stop
        return out

    def horn_tests(kind):
        for _ in range(5):
            frame()
        got = frame(True)
        check(got == [("horn", 1, "")] and [h.on for h in g.hornLog.values()] == [True],
              f"{kind}: heard in the frame it is pressed ({got}, {[h.on for h in g.hornLog.values()]})")
        for _ in range(5):
            frame(True)
        got = frame(False)
        check(got == [("horn", 0, "100")], f"{kind}: the release says how long it was ({got})")
        for _ in range(20):
            frame(False)
        check(heard() == [(100, None)], f"{kind}: as long as it was")

        # quick single presses: 50 ms down, 67 ms up
        for _ in range(6):
            for on in (True, True, True, False, False, False, False):
                frame(on)
        for _ in range(20):
            frame()
        h = heard()
        check(len(h) == 6 and all(80 <= length <= 100 for length, _ in h) and all(16 <= pause for _, pause in h[1:]), f"{kind}: six quick presses are six ({h})")

        # the network hangs, all of them arrive at once
        for i in range(4 * 9):
            frame(i % 9 < 3, deliver=False)
        for _ in range(60):
            frame()
        h = heard()
        check(len(h) == 4 and all(length >= 80 for length, _ in h) and all(pause >= 40 for _, pause in h[1:]), f"{kind}: four presses that arrive together are four ({h})")

        # a tap within one frame, and a tap and the next press within one
        frame(True, False)
        for _ in range(20):
            frame()
        frame(True, False, True)
        for _ in range(29):
            frame()
        frame(False)
        for _ in range(20):
            frame()
        h = heard()
        check(len(h) == 3 and h[0][0] >= 80 and h[2][0] >= 400, f"{kind}: a tap shorter than a frame is heard ({h})")

        # held for long
        for _ in range(60):
            frame(True)
        check([h.on for h in g.hornLog.values()] == [True], f"{kind}: held: started once")
        lua.execute("car(B, 1).components[HK_AudioComponent].audioHorn[1].isActive = false; car(B, 1).components[HK_AudioComponent].isHornPressed = car(B, 1).components[HK_AudioComponent].isHornPressed ~= nil and false or nil")
        frame(True)
        check([h.on for h in g.hornLog.values()] == [True, True], f"{kind}: a car whose body is built meanwhile sounds it too")
        frame(False)
        for _ in range(5):
            frame()
        check(g.hornLog[3].on is False and len(g.hornLog) == 3, f"{kind}: off at the release")
        lua.execute("hornLog = {}")

        # too old
        lua.execute("body = car(B, 1).vehicleBody; car(B, 1).vehicleBody = nil")
        for i in range(6):
            frame(i < 3)
        g.clock += 3
        lua.execute("car(B, 1).vehicleBody = body")
        for _ in range(20):
            frame()
        check(len(g.hornLog) == 0, f"{kind}: a press that is long over is not played any more")

    horn_tests("horn")
    lua.execute('''for _, c in ipairs({ A, B }) do
        car(c, 1).components[HK_AudioComponent] = new(DT4_AudioComponent, { isHornPressed = false, audioHorn = { { isActive = false } } })
      end
      logHorn(car(B, 1).components[HK_AudioComponent])''')
    horn_tests("DT4")
    lua.execute('''for _, c in ipairs({ A, B }) do
        car(c, 1).components[HK_AudioComponent] = new(HK_AudioComponent, { audioHorn = { { isActive = false, wasReleased = false } } })
      end''')
    print("== a player who doesn't want to hear other players' horns")
    lua.execute("logHorn(car(B, 1).components[HK_AudioComponent]); hornLog = {}")

    def honk(frames=6):
        frame()     # the driver's client has to know the horn first
        for i in range(frames + 10):
            frame(i < frames)
        return len(heard())

    def setting_tests(kind):
        lua.execute("file = nil")
        lua.execute(SETTINGS)
        lua.execute("startVM(true)")
        check(g.hornSetting() is None and honk() == 1, f"{kind}: heard without the setting")
        for late in ("false", "true"):
            lua.execute(f"startVM(false, {late}); MP_Settings.register()")
            check(lua.eval("g_settingsManager:getIndex(hornSetting(), hornSetting().currentValue)") == 2 and honk() == 1,
                  f"{kind}: on at first: heard ({'added after the game loaded its settings' if late == 'true' else 'added before'})")
        check(g.page() == "language", f"{kind}: singleplayer's System page is as it was ({g.page()})")
        lua.execute("MP_Settings.show(); MP_Settings.show()")
        check(g.page() == "[General] language [Multiplayer] MP_hearHorns", f"{kind}: a section of its own in multiplayer, without the hidden fireworks ({g.page()})")
        lua.execute("choose(1)")
        sent = len(g.sent)
        check(honk() == 0 and len(g.sent) > sent, f"{kind}: off: silent here, the driver's client still sends it")
        check(lua.eval("car(A, 1).components[HK_AudioComponent].audioHorn[1].wasReleased") is True, f"{kind}: the driver's own horn works as before")
        for late in ("false", "true"):
            lua.execute(f"startVM(false, {late})")
            check(lua.eval("hornSetting().currentValue") is False and honk() == 0, f"{kind}: still off after a restart, and shown as off")
        lua.execute("saveSettings(); startVM(); MP_Settings.show()")
        check(lua.eval("hornSetting().currentValue") is False and honk() == 0, f"{kind}: also when the settings were saved in singleplayer")

        # turned off and on while one sounds
        lua.execute("choose(2)")
        check(honk() == 1, f"{kind}: on again: heard")
        for _ in range(5):
            frame(True)
        lua.execute("choose(1)")
        frame(True)
        check([h.on for h in g.hornLog.values()] == [True, False], f"{kind}: turned off while one sounds: silent at once")
        lua.execute("choose(2)")
        frame(True)
        frame(False)
        for _ in range(20):
            frame()
        check([h.on for h in g.hornLog.values()] == [True, False, True, False], f"{kind}: turned on again: heard until the release")
        lua.execute("hornLog = {}; startVM()")
        check(lua.eval("hornSetting().currentValue") is True and honk() == 1, f"{kind}: on is kept too")

    lua.execute(SETTINGS_MODEL)
    setting_tests("model")
    if GAME_LUA:
        lua.execute(game_settings())
        setting_tests("the game's manager")
    else:
        print("SKIP the game's own SettingsManager: MP_GAME_LUA not set")
    lua.execute("g_settingsManager = nil")
    lua.execute('''for _, c in ipairs({ A, B }) do
        car(c, 1).components[HK_AudioComponent] = new(HK_AudioComponent, { audioHorn = { { isActive = false, wasReleased = false } } })
      end''')
    step()
    same("horn off again", True)

    lua.execute("MP_Takeover.driving = nil; press(true); press(false); MP_Takeover.driving = driving")
    check(len(g.car(g.A, 1).components[g.HK_AudioComponent].mpHorn.edges) == 0, "nothing is noted once the train is handed back")

    print("== a change shows on the next frame")
    step()
    lua.execute("driverCab().interactables.throttle.valueCurrent = 0.3")
    g.clock += 0.06
    before = len(g.sent)
    g.report()
    check(len(g.sent) == before + 1 and len(list(g.sent[before + 1].entries)) == 1, "sent within a twentieth of a second, alone")
    d = g.sent[before + 1]
    w.player_vehicle(5, wire(P.Msg.PLAYER_VEHICLE, {"trainId": d.trainId, "level": d.level, "entries": to_py(d.entries)}))
    to_player9()
    applied = g.MP_Vehicle.stats.applied
    g.MP_Vehicle.applyAll(g.MP_Vehicle, True)
    check(g.MP_Vehicle.stats.applied == applied + 1 and g.train.vehicleChanged is None, "only the change is applied")
    same("as the driver's", True)

    print("== announcements (the PIS; all ways and mods: test_announcements.py)")
    lua.execute('car(A, 1).components[Berlin_PIS]:enqueueAnnouncement({ audioPaths = { "/Game/A/Bell", "/Game/A/Next" }, skipBell = true })')
    check(len(g.car(g.A, 1).components[g.Berlin_PIS].played) == 1, "the driver hears it")
    lua.execute('car(B, 1).components[Berlin_PIS]:enqueueAnnouncement({ audioPaths = { "/Game/A/Own" } })')
    check(len(g.car(g.B, 1).components[g.Berlin_PIS].played) == 0, "the puppet's own announcement stays silent")
    step()
    played = g.car(g.B, 1).components[g.Berlin_PIS].played
    check(len(played) == 1 and played[1].paths == "/Game/A/Bell|/Game/A/Next" and played[1].skipBell,
          "the driver's announcement plays on the same car of the puppet")
    lua.execute('car(A, 1).components[Berlin_PIS]:enqueueAnnouncement({ audioPaths = { "Shared/Sounds/MicRecording" } })')
    check(len(g.driving.vehicleEvents or []) == 0, "microphone recordings are not sent")

    print("== further away: no cabs")
    g.cameraAt = None
    interest()
    check(not g.train.vehicleMirror[2] or len(list(g.train.vehicleMirror[2])) == 0, "the cab values are forgotten")
    lua.execute("driverCab().interactables.reverser.positionCurrent = 1")
    got = step()
    check(not got, "a cab change is not sent to player 9")
    g.cameraAt = 440
    got = interest()
    check(any(e["key"].endswith(":i:reverser") and e["num"] == 1 for m in got for e in m["entries"]),
          "closer again: the cab values as they are now")
    g.MP_Vehicle.applyAll(g.MP_Vehicle)
    same("cabs again as the driver's", True)

    print("== hand-back")
    check(told("cab") is not None, "known until then")
    g.train.driverId = None
    check(told("cab") is None and told("trip") is None, "nobody drives: nobody says which cab is on, nor which service it has")
    w.handed_back()
    g.MP_Vehicle.applyAll(g.MP_Vehicle)
    lm = g.car(g.B, 1).components[g.LightManager]
    check(lm.headLights[1].state == 1 and lm.aiUpdates >= 2, "the AI's lights are back")
    check(sw.agSpeed.mpMirror is None, "gauges show the puppet's own values again")
    sw.agSpeed.updateGauge(sw.agSpeed, 10, 0.1)
    check(abs(sw.agSpeed._valueLast - 0.1) < 1e-6, "the puppet's gauge update works as before")
    lua.execute('car(B, 1).components[Berlin_PIS]:enqueueAnnouncement({ audioPaths = { "/Game/A/Own" } })')
    check(len(g.car(g.B, 1).components[g.Berlin_PIS].played) == 2, "its own announcements play again")

    print()
    print("RESULT: " + ("ALL PASS" if not fails else f"{len(fails)} FAILED: " + "; ".join(fails)))
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
