"""Test of sitting down in a train (Lua/MP_Seats.lua, with MP_Avatars.lua for the others).

Two clients with the stand-ins of test_avatars.py: player 5 (A) and player 9 (B) in the
same train of three cars, which B has 8 m further back, from the other end and with the
middle car turned round. Each car has the same seats at the same physical places. Reports
go through the wire and a model of the server's relay, in both directions.

  pip install lupa
  python tests/test_seats.py
"""
import os
import sys

from lupa import luajit21 as lj

import codec as P
from codec import LUA_DIR, load_patches
from test_avatars import STUBS

SEAT_STUBS = r'''
-- seats: physical place in the car (x, y from its middle, z of the socket) and heading
SEATS = {
  { x = 3, y = 1.2, yaw = -90 }, { x = 3.5, y = 1.2, yaw = -90 }, { x = -4, y = -1.0, yaw = 0 },
  { x = 0, y = 0, yaw = 0, isStanding = true },
}
local function rot(v, yaw) return Rotator.transformVector({ z = yaw }, v) end
SkeletalMeshComponent = { getSocketTransform = function(mesh, socket)
  local seat, body = SEATS[socket], mesh.body
  local place = Vector3:new(seat.x * mesh.facing, seat.y * mesh.facing, 1.6)
  return { location = body.loc + rot(place, body.yaw), rotation = Vector3:new(0, 0, body.yaw + seat.yaw + (mesh.facing < 0 and 180 or 0)) }
end }
function makeSeats(v)
  v.seats, v.passengersBySeat, v.reservedSeats = {}, {}, nil
  local mesh = { body = v.vehicleBody, facing = v.vehicleBody.yaw == 0 and 1 or -1 }
  for n, seat in ipairs(SEATS) do
    table.insert(v.seats, { meshId = mesh, socketName = n, seatOffset = Vector3:new(0.1, 0, -0.6), isStanding = seat.isStanding })
  end
end
-- as RailVehicle
function Vehicle:getSeatLocation(seat) return SkeletalMeshComponent.getSocketTransform(seat.meshId, seat.socketName).location end
function Vehicle:isSeatFree(seat) return self.passengersBySeat[seat] == nil and (self.reservedSeats == nil or self.reservedSeats[seat] == nil) end
function Vehicle:reserveSeat(seat, passenger) self.reservedSeats = self.reservedSeats or {}; self.reservedSeats[seat] = passenger end
function Vehicle:releaseSeat(seat, passenger) if self.reservedSeats ~= nil and self.reservedSeats[seat] == passenger then self.reservedSeats[seat] = nil end end
function Vehicle:destroyBody()
  for _, passenger in pairs(self.reservedSeats or {}) do passenger:despawn() end
  self.vehicleBody, self.seats, self.passengersBySeat, self.reservedSeats = nil, nil, {}, nil
end
for _, v in ipairs(train.vehicles) do makeSeats(v) end
-- an AI passenger on a seat
function seatPassenger(v, n)
  local seat = v.seats[n]
  local p = {}
  function p:returnAgent() self.returned = true; v.passengersBySeat[seat] = nil end
  v.passengersBySeat[seat] = p
  return p
end
function moveTrain(dx, dyaw)
  for _, v in ipairs(train.vehicles) do
    if v.vehicleBody then v.vehicleBody.loc = v.vehicleBody.loc + Vector3:new(dx, 0, 0); v.vehicleBody.yaw = v.vehicleBody.yaw + (dyaw or 0) end
  end
  if engineTurns then me.view = me.view + Vector3:new(0, 0, dyaw or 0) end
end

-- the player's character: an actor, the camera 0.7 m above its location
user = { name = "player" }
me = newActor({ loc = Vector3:new(300, 5, 1.87), yaw = 0, mode = 1, collision = true, view = Vector3:new(0, 0, 0), currentUser = user })
me.controller, me.camera = me, { owner = me }
function me:isActive() return self.currentUser ~= nil end
function me:getLocation() return Actor.getLocation(self) end
function me:getRotation() return self.view end
me.zoomTarget, me.zoomCurrent, me.fovZoom = 0, 0, 40
function me:getCurrentUser() return self.currentUser end
-- as PlayerCharacter: possesses the character and shows its camera
function me:setCurrentUser(u)
  self.currentUser = u
  g_cameraHolder:setActive(false)
  if u ~= nil then possess(self); viewTarget = self end
  self.mode, self.collision, self.hiddenInGame = u ~= nil and 1 or 3, u ~= nil, u == nil
end
function me:teleportTo(l, r) Actor.setLocation(self, l); CharacterController.setControlRotation(self, r) end
possessed, viewTarget, possessions = me, me, 0
function possess(pawn) if possessed ~= pawn then possessions = possessions + 1 end; possessed = pawn end
SceneComponent = { getLocation = function(c) return Actor.getLocation(c.owner) + Vector3:new(0, 0, 0.7) end }
Actor.setActorEnableCollision = function(a, c) a.collision = c end
local setLocation = Actor.setLocation
Actor.setLocation = function(a, l) assert(a.parent == nil, "placed while attached"); setLocation(a, l) end
CharacterController = {
  setMovementMode = function(c, m) c.mode = m end,
  getControlRotation = function(c) return c.view end,
  -- as AController::SetControlRotation: very small changes are ignored
  setControlRotation = function(c, r)
    assert(possessed == c, "no controller")
    if math.abs(c.view.y - r.y) > 0.001 or math.abs(c.view.z - r.z) > 0.001 then c.view = r end
  end,
}

-- the free camera (CameraHolder); its update runs after the mods' and flies it to its own location
Actor.setRelativeRotation = function(a, r) a.relYaw, a.pitch = r.z, r.y end
CameraHolder = { update = function(self, dt)
  self.updates = (self.updates or 0) + 1
  if self.isActive then Actor.setWorld(self, self.location, self.rotation) end
end }
CameraHolder.__index = CameraHolder
g_cameraHolder = setmetatable(newActor({ loc = Vector3:new(0, 0, 0), yaw = 0, pitch = 0, isActive = false, isSpecialMode = false,
  location = Vector3:new(0, 0, 0), rotation = Vector3:new(0, 0, 0) }), CameraHolder)
g_cameraHolder.camera = { owner = g_cameraHolder, isHolder = true }
function CameraHolder:setActive(active, special)
  self.isActive, self.isSpecialMode = active, active and special or false
  if active then possess(self); viewTarget = self; self.location, self.rotation = g_cameraLocation, g_cameraRotation end
end
function Actor.setWorld(a, l, r) a.parent = nil; a.loc, a.yaw, a.pitch = l, r.z, r.y end
GameplayStatics = { getViewTarget = function() return viewTarget end, setViewTarget = function(target, camera) assert(camera.owner == target); viewTarget = target end }
CameraComponent = { setFOV = function(c, fov) c.fov = fov end }
axis = {}
GameplaySettings = { sensitivity = 1, zoomSensitivity = 1, fieldOfView = 90 }
Camera = { FOV_UPDATE_THRESHOLD = 0.05 }
function clamp(v, a, b) return math.max(a, math.min(b, v)) end
function clamp01(v) return clamp(v, 0, 1) end
function lerp(a, b, t) return a * (1 - t) + b * t end
-- as PlayerCharacter: walks, and turns the character's direction
walked = 0
function me:updateInput(dt)
  walked = walked + 1
  if not menuOpen then self.view = self.view + Vector3:new(0, axis.Look_UpDown or 0, axis.Look_LeftRight or 0) end
end
function place(x, y, yaw) me.loc, me.view = Vector3:new(x, y, 1.87), Vector3:new(0, 0, yaw) end
Interactable = { checkForCollision = function(from) return true, Vector3:new(from.x, from.y, from.z - 0.87) end }

-- the view, and the game's interaction with what is in the middle of it (InteractableManager,
-- PlayerCharacter.update); HIT: the mesh there, by default a wall without a function
local function look()
  if possessed ~= me or g_cameraHolder.isActive then return end
  g_cameraRotation = me.view
  g_cameraLocation = SceneComponent.getLocation(me)
  local y, p = math.rad(me.view.z), math.rad(me.view.y)
  g_cameraForward = Vector3:new(math.cos(p) * math.cos(y), math.cos(p) * math.sin(y), math.sin(p))
end
SceneComponent.getLocation = function(c) return Actor.getLocation(c.owner or c) + Vector3:new(0, 0, c.isHolder and 0 or 0.7) end
SceneComponent.getRotation = function(c) return Vector3:new(0, c.owner.pitch, Actor.getRotation(c.owner).z) end
SceneComponent.getForwardVector = function(c) return Actor.getForwardVector(c.owner) end
SceneComponent.getUpVector = function(c) return Vector3:new(0, 0, 1) end
SceneComponent.getRightVector = function(c) return Vector3:new(0, 1, 0) end
SceneComponent.setActive = function(c, active) end
HIT, button, buttonDown = "wall", false, false
local registered = {}
g_interactableManager = { label = nil }
function g_interactableManager:registerInteractable(i, mesh, bone) registered[mesh] = registered[mesh] or {}; registered[mesh][bone] = i end
function g_interactableManager:getInteractable(mesh, bone) return registered[mesh] and registered[mesh][bone or "StaticMeshInteractable"] end
function g_interactableManager:onInteraction(mesh, bone, isHovered, isFocused)
  local i = mesh ~= nil and self:getInteractable(mesh, bone) or nil
  if isFocused then
    if i ~= self.interactable and self.interactable ~= nil then self.interactable:onFocused(false) end
    self.interactable = i; return
  end
  if self.interactable == nil then self.label = i and i:getName() or nil end
end
-- PlayerCharacter:update
function interact(dt)
  look()
  if possessed == me and not g_cameraHolder.isActive and me.currentUser ~= nil then
    g_interactableManager:updateInteractables()
    me:updateInput(dt)
  end
end
function g_interactableManager:usesMouseInput() return button or self.interactable ~= nil end
function g_interactableManager:updateInteractables()
  if buttonDown then buttonDown = false; g_interactableManager:onInteraction(HIT, nil, false, true)
  elseif not button then g_interactableManager:onInteraction(nil, nil, false, true) end
  g_interactableManager:onInteraction(HIT, nil, true, false)
  if g_interactableManager.interactable then g_interactableManager.interactable:onFocused(true) end
end
doorButton = { getName = function() return "Door" end, onFocused = function(self, f) self.pressed = self.pressed or f end }
g_interactableManager:registerInteractable(doorButton, "doorButton", "StaticMeshInteractable")

-- keys, texts and messages
pressed = false
g_inputMapper = { keys = {}, lastLoadedKeys = nil }
function g_inputMapper:addKey(group, name, a, b, c)
  assert(self.keys[name] == nil, "already existing"); self.keys[name] = { group = group, keyCodes = { a, b, c } }
end
function g_inputMapper:getKeyDown(name) if pressed and self.keys[name] then pressed = false; return true end return false end
function g_inputMapper:getAxisDt(name, dt) assert(dt > 0); return axis[name] or 0 end
function g_inputMapper:getIcon(name) return "<" .. self.keys[name].keyCodes[1] .. ">" end
function getTime() return clock end
menuOpen = false
g_GUI = { activeScreen = nil, updateToggleMouseCursor = function(self) return menuOpen or self.activeScreen ~= nil end }
MP_GameMode = { isMenuOpen = function() return menuOpen or g_GUI.activeScreen ~= nil end }
-- SSB_PhotoMode: takes the free camera, on exit gives back what was before
function openPhotoMode()
  g_GUI.activeScreen = { _prevPawn = possessed, _prevViewTarget = viewTarget }
  g_cameraHolder:setActive(true, true)
end
function closePhotoMode()
  local s = g_GUI.activeScreen
  g_cameraHolder:setActive(false)
  possess(s._prevPawn)
  if s._prevViewTarget == g_cameraHolder then g_cameraHolder:setActive(true) else viewTarget = s._prevViewTarget end
  g_GUI.activeScreen = nil
end
g_scenario.playerCharacter = me
messages = {}
function g_scenario:canPlayNewMessage() return self.messageHUD == nil end
function g_scenario:playMessage(data)
  self.messageHUD = { text = data[1].transcript, completionTime = clock + 0.5 }
  table.insert(messages, data[1].transcript)
end
function tickMessages() local h = g_scenario.messageHUD; if h and clock >= h.completionTime then g_scenario.messageHUD = nil end end
g_l10n = nil
'''

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def same_yaw(a, b):
    return abs((a - b + 180) % 360 - 180) < 1e-6


def client(side):
    lua = lj.LuaRuntime(unpack_returned_tuples=True)
    lua.execute(STUBS, side)
    lua.execute(SEAT_STUBS)
    for name in ("MP_Texts.lua", "MP_Protocol.lua", "MP_Avatars.lua", "MP_Seats.lua"):
        with open(os.path.join(LUA_DIR, name), encoding="utf-8") as f:
            lua.execute(f.read())
    load_patches(lua)
    lua.execute("MP_Seats.registerKey()")
    return lua


def main():
    a, b = client("A"), client("B")
    last = {}

    def to_dict(t):
        return {k: (to_dict(v) if lj.lua_type(v) == "table" else v) for k, v in t.items()}

    left = set()                                                    # players who left: the server relays nothing of them

    def relay(src, dst, player):
        out = src.globals().outbox
        for i in range(1, len(out) + 1):
            if out[i].t == P.Msg.PLAYER_AVATAR and player not in left:
                rep = P.roundtrip(P.Msg.PLAYER_AVATAR, to_dict(out[i].data))
                last[player] = rep
                msg = P.roundtrip(P.Msg.AVATARS, {"avatars": [dict(rep, id=player)]})
                msg["avatars"] = dst.table_from([dst.table_from(x) for x in msg["avatars"]])
                dst.globals().MP_Avatars.receive(dst.globals().MP_Avatars, dst.table_from(msg))
        src.execute("outbox = {}")

    def step(n=1, dt=1 / 60):
        for _ in range(n):
            for c in (a, b):
                c.execute(f"clock = clock + {dt}; tickMessages(); interact({dt}); MP_Seats:updateNoPause({dt}); MP_Avatars:updateNoPause({dt}); g_cameraHolder:update({dt})")
            relay(a, b, 5)
            relay(b, a, 9)

    def press(c):
        c.execute("pressed = true")
        step()
        c.execute("pressed = false")
        step(30)

    def click(c):
        c.execute("button, buttonDown = true, true")
        step(3)
        c.execute("button = false")
        step(2)

    def at(c, expr="me"):
        loc = c.eval(f"Actor.getLocation({expr})")
        return round(loc.x, 3), round(loc.y, 3), round(loc.z, 3)

    print("== the key")
    check(a.eval("g_inputMapper.keys.MP_SitDown.group") == "Ingame" and a.eval("g_inputMapper.keys.MP_SitDown.keyCodes[1]") == "F", "F, in the game's settings")
    a.execute("MP_Seats.registerKey()")
    a.execute('g_inputMapper.keys = {}; g_inputMapper.lastLoadedKeys = { MP_SitDown = { keyCodes = { "G" } } }; MP_Seats.registerKey()')
    check(a.eval("g_inputMapper.keys.MP_SitDown.keyCodes[1]") == "G", "the player's own key is kept")

    print("== not in a train")
    step(30)
    press(a)
    check(a.eval("MP_Seats.seated") is None and len(a.globals().messages) == 0, "nothing happens on the platform")

    print("== in the train: looking at a seat")
    b.execute("AI = seatPassenger(car(train, 2), 1)")                # where A is going to sit
    a.execute("place(433, -0.4, 90)")                               # car 2 (physical), before the seats 1 and 2
    step(10)
    check(a.eval("g_interactableManager.label") is None, "looking over the seats: no label")
    a.execute("me.view = Vector3:new(0, -35, 90)")
    step(10)
    check(a.eval("g_interactableManager.label") == "$SSB_ia_CabSeat", "looking at a seat: the game's label of the driver's seat")
    a.execute("SEAT = car(train, 2).seats[1]; AI2 = seatPassenger(car(train, 2), 1); seatPassenger(car(train, 2), 2)")
    step(10)
    check(a.eval("g_interactableManager.label") is None, "  not with passengers on them")
    a.execute("car(train, 2).passengersBySeat = {}; HIT = 'doorButton'")
    step(10)
    check(a.eval("g_interactableManager.label") == "Door", "the game's own interactables go first")
    click(a)
    check(a.eval("doorButton.pressed") is True and a.eval("MP_Seats.seated") is None, "  a click is theirs")
    a.execute("HIT = 'wall'; me.view = Vector3:new(0, 0, 90)")
    step(10)
    click(a)
    check(a.eval("MP_Seats.seated") is None, "a click beside a seat: nothing")
    a.execute("me.view = Vector3:new(0, -35, 90)")
    step(10)
    click(a)
    check(a.eval("MP_Seats.seated.seat == SEAT") is True, "a click on the seat: sits down")
    check(a.eval("g_interactableManager.label") is None, "  no label while sitting")
    check(a.eval("messages[#messages]") == "<G> Stand up", "  how to get up")
    click(a)
    check(a.eval("MP_Seats.seated") is not None, "  a click doesn't get up")
    step(30)
    press(a)
    check(a.eval("MP_Seats.seated") is None and at(a) == (433.0, -0.4, 1.87), "  the key does")
    a.execute("place(433, 0.4, 90)")
    a.execute("menuOpen = true")
    step(10)
    check(a.eval("MP_Seats.aimed") is None, "menu open: no seat in view")
    press(a)
    check(a.eval("MP_Seats.seated") is None, "not while a menu is open")
    a.execute("menuOpen = false")

    print("== sitting down with the key")
    press(a)
    check(a.eval("MP_Seats.seated.seat == car(train, 2).seats[1]") is True, "the seat before the player")
    # the seat at x = 430 + 3, socket 1.6 m up, passenger 0.1 m before and 0.6 m below it: (433, 1.1, 1.0)
    cam = "g_cameraHolder"
    check(at(a, cam) == (433.0, 1.1, 2.25) and a.eval("viewTarget == g_cameraHolder") is True, f"the camera 1.25 m above the passenger's place ({at(a, cam)})")
    check(at(a) == (433.0, 1.1, 1.87), f"the character on the seat ({at(a)})")
    check(a.eval("me.mode") == 0 and a.eval("me.collision") is False and a.eval("me.hiddenInGame") is True, "no walking, no collision, not in the view")
    check(same_yaw(a.eval("Actor.getRotation(g_cameraHolder).z"), -90), "looks where the seat faces")
    check(a.eval("possessed == me and possessions == 0 and not g_cameraHolder.isActive") is True, "only the picture changes: the character stays the player's")
    check(a.eval("car(train, 2):isSeatFree(car(train, 2).seats[1])") is False, "the seat is taken")

    print("== the other player sees it")
    step(30)
    r = last[5]
    check(r["state"] == 4 and r["trainId"] == 7 and r["car"] == 2, f"A reports a seat in car 2 ({r['state']}, {r['car']})")
    fig = "MP_Avatars.remotes[5].actor"
    check(at(b, fig) == (425.0, 1.1, 1.0), f"the figure on the same seat of B's train ({at(b, fig)})")
    check(abs((b.eval(f"Actor.getRotation({fig}).z") + 90 + 180) % 360 - 180) < 1e-3 and b.eval(f"{fig}.anim") == 5, "facing the same way, sitting")
    check(b.eval("AI.returned") is True and b.eval("car(train, 2):isSeatFree(car(train, 2).seats[1])") is False,
          "B's AI passenger is gone from that seat, no other takes it")

    print("== riding: with the train, turning with it")
    a.execute("axis.Look_LeftRight, axis.Look_UpDown = 2, -1")       # looks around
    step(10)
    a.execute("axis = {}")
    check(same_yaw(a.eval("Actor.getRotation(g_cameraHolder).z"), -70) and a.eval("g_cameraHolder.pitch") == -10, "looks around")
    for _ in range(60):
        a.execute("moveTrain(0.2)")
        b.execute("moveTrain(0.2)")
        step()
    check(at(a, cam) == (445.0, 1.1, 2.25) and at(b, fig) == (437.0, 1.1, 1.0), f"12 m on ({at(a, cam)}, {at(b, fig)})")
    # the car moves after the scripts of a frame ran: the view has to go along without them
    in_car = """(function() local b = car(train, 2).vehicleBody; local x, y, z, yaw = MP_Avatars.toCar(b, 1, Actor.getLocation(g_cameraHolder),
        Actor.getRotation(g_cameraHolder).z); return string.format("%.4f %.4f %.4f %.4f", x, y, z, yaw) end)()"""
    before, attached = a.eval(in_car), a.eval("g_cameraHolder.attaches")
    held = True
    for n in range(30):
        a.execute(f"moveTrain(0.3, {1 if n % 2 else -1})")
        held = held and a.eval(in_car) == before
        step()
        held = held and a.eval(in_car) == before
    check(held, f"the car rocks: the view stays fixed to it, between the scripts' updates too ({before})")
    check(a.eval("g_cameraHolder.attaches") == attached, "  attached once, not every frame")
    a.execute("moveTrain(-9)")
    for engine in ("false", "true"):
        a.execute(f"engineTurns = {engine}")
        for turn, frames in ((0.0008, 1500), (0.3, 100)):
            held = True
            for way in (1, -1):
                for _ in range(frames):
                    a.execute(f"moveTrain(0, {way * turn})")
                    step()
                    held = held and a.eval(in_car) == before
            check(held, f"curves, {turn} degrees a frame{', the engine turns the character too' if engine == 'true' else ''}: the view stays fixed to the car")
    a.execute("engineTurns = false; axis.Look_LeftRight = 1")
    for _ in range(10):
        a.execute("moveTrain(0, 0.3)")
        step()
    a.execute("axis.Look_LeftRight = -1")
    for _ in range(10):
        a.execute("moveTrain(0, -0.3)")
        step()
    a.execute("axis = {}")
    check(a.eval(in_car) == before, "  looking around in a curve: there and back")
    a.execute("GameplaySettings.sensitivity, GameplaySettings.invertAxisInputX = 0.5, true; axis.Look_LeftRight = -4")
    step(5)
    a.execute("GameplaySettings.sensitivity, GameplaySettings.invertAxisInputX = 1, nil; axis.Look_LeftRight = -1")
    step(10)
    a.execute("axis = {}")
    check(a.eval(in_car) == before, "  the game's settings for the mouse count")
    a.execute("axis.Look_UpDown = 20")
    step(10)
    check(a.eval("g_cameraHolder.pitch") == 80, "  up to 80 degrees")
    a.execute("axis.Look_UpDown = -90")
    step()
    a.execute("axis = {}; button = true; axis.Look_LeftRight = 5")
    step(3)
    a.execute("axis = {}; button = false")
    check(a.eval("g_cameraHolder.pitch") == -10 and a.eval(in_car) == before, "  not while a button is held with the mouse")
    a.execute("walked = 0")
    step(5)
    check(a.eval("walked") == 0, "  the character gets no input")
    a.execute("interact(1 / 60)")
    known = a.eval("g_cameraLocation")
    check((round(known.x, 3), round(known.y, 3), round(known.z, 3)) == at(a, cam) and same_yaw(a.eval("g_cameraRotation.z"), a.eval("Actor.getRotation(g_cameraHolder).z")),
          "  the game knows the camera's place")
    a.execute("axis.Walk_Zoom = 10")
    step(30)
    check(a.eval("g_cameraHolder.camera.fov") < 41, "zoom")
    a.execute("axis.Walk_Zoom = -10")
    step(30)
    a.execute("axis = {}")
    check(a.eval("g_cameraHolder.camera.fov") > 89.9, "  and back")

    print("== menus and the photo mode")
    a.execute("menuOpen = true; axis.Look_LeftRight = 5")
    step(5)
    check(a.eval(in_car) == before, "a menu is open: the mouse doesn't turn the view")
    a.execute("menuOpen = false; axis = {}")
    a.execute("openPhotoMode()")
    step()
    a.execute("g_cameraHolder.location = Vector3:new(500, 9, 9)")
    step(3)
    check(at(a, cam) == (500.0, 9.0, 9.0) and a.eval("MP_Seats.seated") is not None, "the photo mode moves the camera")
    a.execute("closePhotoMode()")
    step(2)
    check(a.eval(in_car) == before and a.eval("MP_Seats.seated") is not None, "after it: back on the seat")
    check(a.eval("possessed == me and not g_cameraHolder.isActive") is True, "  the character is the player's again")
    a.execute("possessions = 0")
    a.execute("me:setCurrentUser(user, true)")                       # as after a menu or photo mode
    step()
    check(a.eval("me.mode") == 0 and a.eval("me.collision") is False and a.eval(in_car) == before and a.eval("MP_Seats.seated") is not None, "still seated when the game gives the character back")
    a.execute("for _, p in pairs(car(train, 2).reservedSeats) do p:returnAgent() end")
    step()
    check(a.eval("MP_Seats.seated") is not None, "all passengers off: the player stays")

    print("== the same seat at once: the higher id gets up")
    b.execute("local v = car(train, 2); place(437, 0.4, 90); MP_Seats.releaseRemote(MP_Avatars.remotes[5]);"
              "MP_Seats:sitDown(me, v, v.seats[1], MP_Seats.placeOf(v, v.seats[1]))")
    check(b.eval("MP_Seats.seated") is not None, "B sits down there too")
    step(30)
    check(b.eval("MP_Seats.seated") is None and a.eval("MP_Seats.seated") is not None, "B is up again, A sits")
    check(b.eval("messages[#messages]") == "Another player has taken this seat.", "B is told why")
    check(at(b) == (437.0, 0.4, 1.87) and b.eval("me.mode") == 1, "  where it stood before")
    press(b)
    check(b.eval("MP_Seats.seated.seat == car(train, 2).seats[2]") is True, "B takes the seat next to it")
    step(30)
    check(a.eval("car(train, 2):isSeatFree(car(train, 2).seats[2])") is False, "taken at A's too")
    press(b)
    step(30)
    check(a.eval("car(train, 2):isSeatFree(car(train, 2).seats[2])") is True, "and free again when B gets up")

    print("== getting up")
    press(a)
    check(a.eval("MP_Seats.seated") is None and at(a) == (445.0, 0.4, 1.87), f"where it stood in the car ({at(a)})")
    check(a.eval("me.mode") == 1 and a.eval("me.collision") is True and a.eval("me.parent") is None and a.eval("me.hiddenInGame") is False, "walking again")
    check(a.eval("viewTarget == me and possessed == me and possessions == 0 and not g_cameraHolder.isActive and g_cameraHolder.parent == nil") is True, "the character's own view again")
    check(same_yaw(a.eval("me.view.z"), -70) and a.eval("me.view.y") == -10, "  in the same direction")
    a.execute("walked = 0")
    step(5)
    check(a.eval("walked") == 5, "  the character gets the input again")
    check(a.eval("car(train, 2):isSeatFree(car(train, 2).seats[1])") is True, "the seat is free")
    step(30)
    check(last[5]["state"] == 2 and b.eval(f"{fig}.anim") == 1, "B sees A standing in the car")
    check(b.eval("car(train, 2):isSeatFree(car(train, 2).seats[1])") is True, "  the seat is free there too")

    print("== one press, in a moving train")
    a.execute("moveTrain(0.3)")
    a.execute("me.loc = me.loc + Vector3:new(0.3, 0, 0); pressed = true")
    step()
    check(a.eval("MP_Seats.seated") is not None, "sits down")
    step(2)
    check(a.eval("MP_Seats.seated") is not None, "  and doesn't get up by the same press")
    a.execute("pressed = true")
    step()
    check(a.eval("MP_Seats.seated") is None, "  the next one counts at once: up")
    a.execute("pressed = true")
    step()
    check(a.eval("MP_Seats.seated") is not None, "  and down again")
    a.execute("pressed = false")
    for _ in range(40):
        a.execute("moveTrain(0.3)")
        step()
    press(a)
    check(a.eval("MP_Seats.seated") is None and at(a) == (457.3, 0.4, 1.87), f"up in the car where it is now ({at(a)})")
    check(not any("Got up at" in m for m in a.globals().logs.values()), "  nothing in the log")
    press(a)
    a.execute("pressed = true")
    step()
    a.execute("pressed = false; moveTrain(50)")                     # the train leaves without the player
    step(60)
    check(sum("Got up at" in m for m in a.globals().logs.values()) == 1, "left behind: that is in the log")
    a.execute("moveTrain(-62.3); place(445, 0.4, 90)")
    step(30)

    print("== no free seat")
    a.execute("for n = 1, 3 do seatPassenger(car(train, 2), n) end")
    press(a)
    check(a.eval("MP_Seats.seated") is None and a.eval("messages[#messages]") == "There is no free seat here.", "told so; standing places are no seats")
    a.execute("car(train, 2).passengersBySeat = {}")

    print("== teleport, cab, train gone")
    press(a)
    check(a.eval("MP_Seats.seated") is not None, "seated again")
    a.execute("me:teleportTo(Vector3:new(300, 5, 1.87), Vector3:new(0, 0, 0))")
    step(2)
    check(a.eval("MP_Seats.seated") is None and at(a) == (300.0, 5.0, 1.87) and a.eval("me.mode") == 1
          and a.eval("viewTarget == me and me.view.z == 0") is True, "teleported: up, and there")
    a.execute("place(445, 0.4, 90)")
    press(a)
    a.execute("me:setCurrentUser(nil); localCab = cabAt(train, 1, 1)")
    check(a.eval("MP_Seats.seated") is None and a.eval("me.parent") is None and a.eval("me.collision") is False
          and a.eval("g_cameraHolder.parent") is None and a.eval("not g_cameraHolder.isActive") is True, "into a cab: up, the game hides the character")
    step(2)
    check(a.eval("me.mode") == 3, "  nothing touches it there")
    a.execute("pressed = true")
    step()
    check(a.eval("pressed") is True and a.eval("MP_Seats.seated") is None, "  the key press is left to the cab")
    a.execute("pressed = false")
    a.execute("me:setCurrentUser(user); localCab = nil; place(445, 0.4, 90)")
    press(a)
    a.execute("seat = MP_Seats.seated.seat; car(train, 2):destroyBody()")
    check(a.eval("MP_Seats.seated") is None and at(a) == (445.0, 0.4, 1.87) and a.eval("me.mode") == 1
          and a.eval("viewTarget == me") is True, "the car's body goes: up, where it stood")
    step(30)

    print("== a player who leaves")
    b.execute("place(437, 0.4, 90)")
    a.execute("local v = train.vehicles[2]; v.vehicleBody = newActor({ loc = Vector3:new(442, 0, 0), yaw = 180 }); makeSeats(v)")
    press(b)
    step(30)
    check(a.eval("car(train, 2):isSeatFree(car(train, 2).seats[1])") is False, "a new body: B's seat is taken again")
    left.add(9)
    a.execute("MP_Session.players = { { id = 5, name = 'Anna' } }")
    step(10)
    check(a.eval("car(train, 2):isSeatFree(car(train, 2).seats[1])") is True, "B left: free")

    print("== the train goes while the photo mode is open")
    b.execute("openPhotoMode()")
    step(2)
    b.execute("car(train, 2):destroyBody()")
    step(2)
    check(b.eval("MP_Seats.seated") is None and b.eval("viewTarget == g_cameraHolder") is True, "up, the photo mode goes on")
    b.execute("closePhotoMode()")
    step(2)
    check(b.eval("viewTarget == me and possessed == me and not g_cameraHolder.isActive") is True, "after it: the character's view, not the free camera")

    errors = [m for g in (a.globals(), b.globals()) for m in g.logs.values() if "Cannot" in m or "rror" in m]
    check(not errors, f"no errors logged {errors}")

    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
