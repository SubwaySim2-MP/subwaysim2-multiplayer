"""Test of the player avatars (Lua/MP_Avatars.lua).

Two clients, each a LuaJIT state with MP_Avatars and stand-ins of the game: player 5 (A)
walks, rides and drives; player 9 (B) sees it. Reports go through the wire (the codec
reads the schemas from MP_Protocol.lua) and a model of the server's relay (the Rust
server's own is tested in mp-server/src/avatars.rs and tests/test_server.py).

One physical train of three cars along the x axis, as in test_doors/test_vehicle: A's
puppet spawned from the east end, B's from the west end 8 m behind (it follows the server
with some lag), its middle car turned the other way round. An avatar in a car must sit
at the same place of the same physical car on B, facing the same way, however the car
and the puppet are turned.

Also: interpolation (smooth, a little behind, no slow start after standing still),
teleports snap, getting on and off a train, the cab (the cab's driver figure shows the
player's character instead of the figure), the character from PLAYER_LOOK (also when it
comes late), timeouts, players leaving, name tags (also without the widget).

  pip install lupa
  python tests/test_avatars.py
"""
import math
import os
import sys

from lupa import luajit21 as lj

import codec as P
from codec import LUA_DIR, load_patches

STUBS = r'''
local side = ...
clock = 0
outbox = {}
logs = {}
MP_Net = { now = function() return clock end, log = function(fmt, ...) table.insert(logs, string.format(fmt, ...)) end }
function MP_Net:send(connection, t, data) table.insert(outbox, { t = t, data = data, reliable = false }) end
function MP_Net:sendReliable(connection, t, data) table.insert(outbox, { t = t, data = data, reliable = true }) end
MP_Msg = { PLAYER_AVATAR = 58, PLAYER_LOOK = 59, AVATARS = 43 }
MP_Session = { state = "connected", server = { playerId = side == "A" and 5 or 9, connection = "server" },
               players = { { id = 5, name = "Anna" }, { id = 9, name = "Bert" } } }
function MP_Session:getPlayerNameById(id) for _, p in ipairs(self.players) do if p.id == id then return p.name end end return "?" end
MP_Gate = { addListener = function() end }

Vector3 = {}
Vector3.__index = Vector3
function Vector3:new(x, y, z) return setmetatable({ x = x, y = y, z = z }, Vector3) end
Vector3.__add = function(a, b) return Vector3:new(a.x + b.x, a.y + b.y, a.z + b.z) end
Vector3.__sub = function(a, b) return Vector3:new(a.x - b.x, a.y - b.y, a.z - b.z) end
Vector2 = { new = function(self, x, y) return { x = x, y = y } end }

-- yaw-only rotations (degrees about z)
local function rot(v, yaw)
  local c, s = math.cos(math.rad(yaw)), math.sin(math.rad(yaw))
  return Vector3:new(v.x * c - v.y * s, v.x * s + v.y * c, v.z)
end
Rotator = {
  transformVector = function(r, v) return rot(v, r.z) end,
  inverseTransformVector = function(r, v) return rot(v, -r.z) end,
}

TRACK = 2000
RailwaySystem = {
  getLocation = function(s, d)
    if s == 1 then return Vector3:new(d, 0, 0) elseif s == 2 then return Vector3:new(TRACK - d, 0, 0) end
  end,
}

-- actors: { loc, yaw }, attached ones { parent, rel, relYaw }
Object = { isValid = function(id) return id ~= nil and not destroyed[id] end, destroy = function(id) destroyed[id] = true end }
destroyed = {}
local nextId = 100
function newActor(t) nextId = nextId + 1; t.id = nextId; return t end
local function worldOf(a)
  if a.parent ~= nil then
    local p = a.parent.owner
    local off = rot(a.rel, p.yaw)
    return Vector3:new(p.loc.x + off.x, p.loc.y + off.y, p.loc.z + off.z), (p.yaw + a.relYaw)
  end
  return a.loc, a.yaw
end
worldOf_ = worldOf
Actor = {
  getLocation = function(a) local l = worldOf(a) return Vector3:new(l.x, l.y, l.z) end,
  getRotation = function(a) local _, y = worldOf(a) return Vector3:new(0, 0, y) end,
  getForwardVector = function(a) local _, y = worldOf(a) return Vector3:new(math.cos(math.rad(y)), math.sin(math.rad(y)), 0) end,
  setLocation = function(a, l) a.loc = l end,
  setRotation = function(a, r) a.yaw = r.z end,
  getRootComponent = function(a) a.root = a.root or { owner = a } return a.root end,
  attachToComponent = function(a, c) a.parent = c; a.attaches = (a.attaches or 0) + 1; a.rel = Vector3:new(0, 0, 0); a.relYaw = 0 end,
  detachFromActor = function(a) local l, y = worldOf(a); a.parent = nil; a.loc = l; a.yaw = y end,
  setRelativeLocation = function(a, l) a.rel = l end,
  setRelativeRotation = function(a, r) a.relYaw = r.z end,
  setHiddenInGame = function(a, h) a.hiddenInGame = h end,
}

ENPC_Animation = { IDLE = 1, WALKING = 2, FAST_WALKING = 3, RUNNING = 4, SITTING = 5 }
NPCAgent = { movementConfigs = { [1] = { animationSpeedCoeff = 1 }, [2] = { animationSpeedCoeff = 1 },
  [3] = { animationSpeedCoeff = 1.3 }, [4] = { animationSpeedCoeff = 1 } } }
CHARACTERS = {
  { contentName = "MH_Thomas", isDriver = true }, { contentName = "MH_Sarah", isDriver = true },
  { contentName = "MH_Amelia", isDriver = false },
}
g_contentManager = {
  getDataTables = function(self, kind) return CHARACTERS end,
  getDataTable = function(self, kind, prefix, name) for _, c in ipairs(CHARACTERS) do if c.contentName == name then return c end end end,
}
spawned = {}
SSB_Companion = {
  spawn = function(character, location, forward)
    local a = newActor({ loc = location, yaw = math.deg(math.atan2(forward.y, forward.x)), character = character, speedCoeff = 1 })
    a.setAnimation = function(self, anim) self.anim = anim; self.rate = self.speedCoeff * NPCAgent.movementConfigs[anim].animationSpeedCoeff end
    a.remove = function(self) destroyed[self.id] = true end
    table.insert(spawned, a)
    return a
  end,
  getPlayerFeet = function() return playerFeet end,
}

-- the cab's driver figure (BaseCab.updateCharacterVisibility, as far as the patch needs it)
-- all trains here are the AI's for the game: a driver is seen in the cab in use
SceneComponent = SceneComponent or {}
SceneComponent.setVisibility = function(component, visible) component.visible = visible end
BaseCab = {}
BaseCab.__index = BaseCab
function BaseCab:updateCharacterVisibility()
  self.visibilityUpdates = (self.visibilityUpdates or 0) + 1
  if self.driverActor == nil then
    self._driverDataTable = { contentName = "random" }
    self:createDriverActor(self._driverDataTable, "Berlin")
  end
  local shown = self.vehicle.composition.activeCab == self
  Actor.setHiddenInGame(self.driverActor, not shown)
  SceneComponent.setVisibility(self.driverCharacter, shown)
end
-- the character whose figure is seen in the cab, "" without one
function BaseCab:seen()
  if self.driverActor == nil or self.driverActor.hiddenInGame or not self.driverCharacter.visible then return "" end
  return self.driverActor.data.contentName
end
-- the figures in all cabs of a train: "car+end:character", physically
function cabFigures(c)
  local out = {}
  for p = 1, 3 do for _, east in ipairs({ 1, -1 }) do
    local who = cabAt(c, p, east):seen()
    if who ~= "" then table.insert(out, p .. (east > 0 and "E" or "W") .. ":" .. who) end
  end end
  return table.concat(out, " ")
end
-- what the game (a cab goes on or off) and MP_PuppetController.mirrorCab do on a puppet
function cabInUse(c, cab, hidesDriver)
  c.activeCab, c.aiController = cab, { hidesDriver = hidesDriver }
  for _, v in ipairs(c.vehicles) do for _, each in ipairs(v.cabs) do each:updateCharacterVisibility() end end
end
function BaseCab:createDriverActor(data, clothing)
  self.driverActor = newActor({ loc = self:getTransform().location, yaw = 0, data = data, clothing = clothing })
end
function BaseCab:despawnDriverActor() self.driverActor = nil end
function BaseCab:getTransform()
  local off = rot(Vector3:new(self.x, 0, 1.5), self.body.yaw)
  return { location = Vector3:new(self.body.loc.x + off.x, self.body.loc.y + off.y, self.body.loc.z + off.z) }
end
function BaseCab:getVehicle() return self.vehicle end

-- physical cars: centre x, facing (+1 east)
PHYSICAL = { { center = 450, facing = 1 }, { center = 430, facing = -1 }, { center = 410, facing = 1 } }
Vehicle = {}
Vehicle.__index = Vehicle
function Vehicle:getLength() return 20 end
function Vehicle:getTrainComposition() return self.composition end
Composition = {}
Composition.__index = Composition
function makeComposition(dir, shift, mirrored)
  local c = setmetatable({ dir = dir, shift = shift, vehicles = {}, mpTrainId = 7 }, Composition)
  local order = dir == 1 and { 1, 2, 3 } or { 3, 2, 1 }
  for _, p in ipairs(order) do
    local facing = PHYSICAL[p].facing * ((mirrored or {})[p] and -1 or 1)
    local body = newActor({ loc = Vector3:new(PHYSICAL[p].center + shift, 0, 0), yaw = facing > 0 and 0 or 180 })
    local v = setmetatable({ composition = c, physical = p, vehicleBody = body, cabs = {} }, Vehicle)
    for _, x in ipairs({ 9, -9 }) do
      table.insert(v.cabs, setmetatable({ x = x, body = body, vehicle = v, driverCharacter = {} }, BaseCab))
    end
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
function car(c, p) for _, v in ipairs(c.vehicles) do if v.physical == p then return v end end end
-- the cab at the physical east (+1) or west (-1) end of a car
function cabAt(c, p, e) local v = car(c, p) for _, cab in ipairs(v.cabs) do if cab:getTransform().location.x * e > v.vehicleBody.loc.x * e then return cab end end end

if side == "A" then
  train = makeComposition(1, 0)
else
  train = makeComposition(-1, -8, { [2] = true })
end
active = true
MP_Puppets = { puppets = { [7] = { composition = train } }, isActive = function() return active end }

playerFeet = Vector3:new(300, 5, 1)
playerYaw = 0
localCab = nil
g_scenario = {
  mapName = "Berlin", hudVisibility = true,
  player = { characterData = { contentName = "MH_Sarah" } },
  -- as in the game: the location is the middle of the capsule, 0.87 m above the floor;
  -- getPlayerFeet (getCurrentFloor) answers 0.77 m too high, so it must not be used
  playerCharacter = { getLocation = function() return playerFeet + Vector3:new(0, 0, 0.87) end, getRotation = function() return Vector3:new(0, 0, playerYaw) end },
  getLocalPlayerCab = function() return localCab end,
}
SSB_Companion.getPlayerFeet = function() return playerFeet + Vector3:new(0, 0, 0.77) end
-- the floor straight below the player (traces ignoring the player hit it)
traces = 0
Interactable = { checkForCollision = function(from, to, _, ignore)
  traces = traces + 1
  if floorMissing or ignore == nil or ignore[1] ~= g_scenario.playerCharacter then return false end
  return true, Vector3:new(from.x, from.y, playerFeet.z)
end }
g_cameraLocation = Vector3:new(300, 0, 2)

-- name tags (Widget.createWidgetInWorld makes the Lua object of the widget, as the engine does)
ESlateVisibility = { HitTestInvisible = 4, Hidden = 3 }
widgetMissing = false
tags = {}
function Class(name, existing, parent)
  local c = existing or {}
  c.__index = c
  c.emptyNew = function(self, id) return setmetatable({ id = id }, c) end
  return c
end
BaseWidget = {}
TextBlock = { setText = function(id, text) texts[id] = text end }
texts = {}
Widget = {
  createWidgetInWorld = function(path, name, z)
    if widgetMissing then return nil end
    local id = newActor({}).id
    roots[id] = true
    local w = MP_NameTag.new(MP_NameTag, id)
    tags[name] = w
    return w
  end,
  getChild = function(id, name) return id * 10 + (name == "Tag" and 1 or 0) end,
  projectLocation = function(loc)
    projected = loc
    local d = loc - g_cameraLocation
    if d.x < 0 then return Vector2:new(-1, -1), false end
    return Vector2:new(960 + d.y * 100, 540 - d.z * 100), true
  end,
  getDPIScale = function() return 1 end,
  -- as in the game: a widget in the viewport itself has no panel slot to place
  setDesiredPosition = function(id, p)
    if roots[id] then error("The given widget does not have a panel slot.") end
    positions[id] = p
  end,
  setRenderOpacity = function(id, o) end,
  setVisibility = function(id, v) visibility[id] = v end,
}
positions, visibility, roots = {}, {}, {}
'''

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def client(side):
    lua = lj.LuaRuntime(unpack_returned_tuples=True)
    lua.execute(STUBS, side)
    lua.execute("function remotes5() return MP_Avatars.remotes[5] end")
    for name in ("MP_Protocol.lua", "MP_Avatars.lua"):
        with open(os.path.join(LUA_DIR, name), encoding="utf-8") as f:
            lua.execute(f.read())
    load_patches(lua)
    return lua


def main():
    a, b = client("A"), client("B")
    ga, gb = a.globals(), b.globals()
    sent_to_b = []

    def to_dict(t):
        return {k: (to_dict(v) if lj.lua_type(v) == "table" else v) for k, v in t.items()}

    def server():
        """The relay (mp-server/src/avatars.rs): A's newest report to B, its look to B."""
        out = ga.outbox
        for i in range(1, len(out) + 1):
            m = out[i]
            data = to_dict(m.data)
            if m.t == P.Msg.PLAYER_AVATAR:
                rep = P.roundtrip(P.Msg.PLAYER_AVATAR, data)
                msg = P.roundtrip(P.Msg.AVATARS, {"avatars": [dict(rep, id=5)]})
                sent_to_b.append(msg["avatars"][0])
                msg["avatars"] = b.table_from([b.table_from(x) for x in msg["avatars"]])
                gb.MP_Avatars.receive(gb.MP_Avatars, b.table_from(msg))
            elif m.t == P.Msg.PLAYER_LOOK:
                check(m.reliable, "the look goes reliably")
                msg = P.roundtrip(P.Msg.PLAYER_LOOK, data, reliable=True)
                msg["playerId"] = 5
                gb.MP_Avatars.receiveLook(gb.MP_Avatars, b.table_from(msg))
        a.execute("outbox = {}")

    def step(dt=1 / 60, n=1):
        for _ in range(n):
            a.execute(f"clock = clock + {dt}")
            b.execute(f"clock = clock + {dt}")
            ga.MP_Avatars.updateNoPause(ga.MP_Avatars, dt)
            server()
            gb.MP_Avatars.updateNoPause(gb.MP_Avatars, dt)

    def figure():
        r = gb.MP_Avatars.remotes[5]
        return r.actor if r is not None else None

    def world(actor):
        loc, yaw = gb.worldOf_(actor)
        return loc.x, loc.y, loc.z, yaw

    def walk_to(x, y, yaw=None, seconds=1.0, z=1.0):
        """A walks in a straight line to x, y in `seconds` (60 frames per second)."""
        frames = int(seconds * 60)
        x0, y0 = ga.playerFeet.x, ga.playerFeet.y
        for i in range(1, frames + 1):
            k = i / frames
            a.execute(f"playerFeet = Vector3:new({x0 + (x - x0) * k}, {y0 + (y - y0) * k}, {z})")
            if yaw is not None:
                a.execute(f"playerYaw = {yaw}")
            step()

    print("== on foot: reports, the look, the figure")
    step(n=12)
    check(len(sent_to_b) >= 1 and sent_to_b[0]["state"] == 1, "A reports itself on foot")
    check(gb.MP_Avatars.looks[5] == "MH_Sarah", "B knows A's character (career persona)")
    n_before = len(sent_to_b)
    step(n=60)
    check(len(sent_to_b) - n_before in (1, 2), f"standing still: about 1 report a second ({len(sent_to_b) - n_before})")
    f = figure()
    check(f is not None and f.character == "MH_Sarah", "B shows A as MH_Sarah")
    x, y, z, yaw = world(f)
    check(abs(x - 300) < 1e-6 and abs(y - 5) < 1e-6 and abs(z - 1) < 1e-6, f"at A's feet ({x:.2f}, {y:.2f}, {z:.2f})")
    check(f.anim == gb.ENPC_Animation.IDLE and not f.hiddenInGame, "standing, visible")

    print("== walking: smooth, a little behind, walking animation")
    n_before = len(sent_to_b)
    xs = []
    a_xs = []
    for i in range(1, 121):
        a.execute(f"playerFeet = Vector3:new({300 + 1.4 * i / 60}, 5, 1)")
        step()
        xs.append(world(figure())[0])
        a_xs.append(ga.playerFeet.x)
    rate = (len(sent_to_b) - n_before) / 2
    check(9 <= rate <= 11, f"10 reports a second while moving ({rate})")
    steps = [xs[i + 1] - xs[i] for i in range(30, len(xs) - 1)]
    check(min(steps) >= 0 and max(steps) < 0.06, f"B's figure moves smoothly ({min(steps):.4f}..{max(steps):.4f} m a frame)")
    lag = a_xs[-1] - xs[-1]
    check(0.1 < lag < 0.5, f"about INTERP_DELAY + one report behind ({lag:.2f} m at 1.4 m/s)")
    check(figure().anim == gb.ENPC_Animation.WALKING, "walking animation")
    step(n=60)
    check(abs(world(figure())[0] - ga.playerFeet.x) < 0.01 and figure().anim == gb.ENPC_Animation.IDLE,
          "stops where A stopped, standing")

    print("== after standing still the move starts at once")
    step(n=120)
    start = world(figure())[0]
    for i in range(1, 31):
        a.execute(f"playerFeet = Vector3:new({ga.playerFeet.x + 3 / 60}, 5, 1)")
        step()
    moved = world(figure())[0] - start
    check(moved > 0.8, f"0.5 s of running: B's figure moved {moved:.2f} m (not spread over the idle second)")
    check(figure().anim in (gb.ENPC_Animation.FAST_WALKING, gb.ENPC_Animation.RUNNING), "faster animation at 3 m/s")
    step(n=60)

    print("== turning")
    a.execute("playerYaw = 90")
    step(n=30)
    check(abs(world(figure())[3] - 90) < 1e-6, "turned with A")

    print("== teleport: snapped")
    snapped = gb.MP_Avatars.stats.snapped
    a.execute("playerFeet = Vector3:new(800, 0, 1)")
    step(n=20)
    check(abs(world(figure())[0] - 800) < 1e-6 and gb.MP_Avatars.stats.snapped == snapped + 1, "jumped, not slid 500 m")

    print("== getting on the train: car 2 (B's puppet: other end, 8 m behind, that car turned)")
    a.execute("playerFeet = Vector3:new(445, 1.0, 1.1); playerYaw = 180")
    step(n=20)
    check(sent_to_b[-1]["state"] == 2 and sent_to_b[-1]["trainId"] == 7 and sent_to_b[-1]["car"] == 1,
          f"A reports riding in train 7, car 1 ({sent_to_b[-1]['state']}, {sent_to_b[-1]['car']})")
    walk_to(433, 0.7, yaw=90, seconds=1.0, z=1.2)
    step(n=30)
    r = sent_to_b[-1]
    check(r["state"] == 2 and r["car"] == 2, "now in car 2")
    f = figure()
    check(b.eval("remotes5().actor.parent ~= nil and remotes5().actor.parent.owner == car(train, 2).vehicleBody"),
          "attached to B's middle car")
    attaches = f.attaches
    x, y, z, yaw = world(f)
    check(abs(x - (433 - 8)) < 1e-3 and abs(y - 0.7) < 1e-3 and abs(z - 1.2) < 1e-3,
          f"same place of the same physical car ({x:.2f}, {y:.2f}, {z:.2f}; want 425, 0.70, 1.20)")
    check(abs(((yaw - 90) + 180) % 360 - 180) < 1e-3, f"facing the same way ({yaw:.1f}, want 90)")

    check(a.eval("MP_Avatars:isAboard(7)") is True and b.eval("MP_Avatars:isAboard(7)") is True
          and b.eval("MP_Avatars:isAboard(8)") is False, "both know a player is aboard train 7")

    print("== the train moves: A's player stands still in the car, B's figure rides along")
    for i in range(1, 121):
        a.execute(f"for _, v in ipairs(train.vehicles) do v.vehicleBody.loc = v.vehicleBody.loc + Vector3:new({12 / 60}, 0, 0) end;"
                  f"playerFeet = playerFeet + Vector3:new({12 / 60}, 0, 0)")
        b.execute(f"for _, v in ipairs(train.vehicles) do v.vehicleBody.loc = v.vehicleBody.loc + Vector3:new({12 / 60}, 0, 0) end")
        step()
    x, y, z, yaw = world(figure())
    check(abs(x - (433 + 24 - 8)) < 1e-3 and abs(y - 0.7) < 1e-3, f"rode along 24 m without moving in the car ({x:.2f})")
    check(figure().anim == gb.ENPC_Animation.IDLE, "standing (the speed is the one in the car)")
    check(abs(sent_to_b[-1]["speed"]) < 0.05, "reported speed: in the car, not the train's")
    check(figure().attaches == attaches, "not attached again while riding")

    print("== off the train")
    walk_to(ga.playerFeet.x, 3.5, seconds=0.5, z=1.0)
    step(n=30)
    f = figure()
    check(sent_to_b[-1]["state"] == 1 and f.parent is None, "on the platform: on foot, detached")
    x, y, z, yaw = world(f)
    check(abs(x - ga.playerFeet.x) < 1e-3 and abs(y - 3.5) < 1e-3, "at A's place in the world")

    check(a.eval("MP_Avatars:isAboard(7)") is False and b.eval("MP_Avatars:isAboard(7)") is False, "and nobody aboard")

    print("== the cab: the cab's driver figure shows A's character")
    a.execute("localCab = cabAt(train, 1, 1)")      # the east cab of physical car 1
    step(n=20)
    r = sent_to_b[-1]
    check(r["state"] == 3 and r["car"] == 1, "A reports the cab of car 1")
    east = gb.cabAt(gb.train, 1, 1)
    west = gb.cabAt(gb.train, 1, -1)
    check(east.mpDriverCharacter is not None and east.mpDriverCharacter.contentName == "MH_Sarah",
          "B: that cab (physical east end) is A's")
    check(west.mpDriverCharacter is None, "  not the other end of that car")
    check(east.driverActor is not None and east.driverActor.data.contentName == "MH_Sarah"
          and east.driverActor.clothing == "Berlin", "  its driver figure is MH_Sarah in the map's uniform")
    check(figure().hiddenInGame is True, "  the walking figure is hidden")
    a.execute("localCab = nil; playerFeet = Vector3:new(470, 3.5, 1)")
    step(n=20)
    check(east.mpDriverCharacter is None and not figure().hiddenInGame, "left the cab: figure back")

    print("== a driver is seen where they are: figure and name tag in the same cab")
    figures = lambda: b.eval("cabFigures(train)")
    b.execute("cabInUse(train, cabAt(train, 1, 1), false)")
    check(figures().startswith("1E:"), f"an AI train: the game's driver in the cab in use ({figures()})")

    def sits(car, east):
        a.execute("localCab = " + ("nil" if car is None else f"cabAt(train, {car}, {east})"))
        step(n=20)

    def tag_near(car, east):
        """the tag's head is above the seat of that cab"""
        p = gb.cabAt(gb.train, car, east).getTransform(gb.cabAt(gb.train, car, east)).location
        h = gb.projected
        return h is not None and abs(h.x - p.x) < 2 and abs(h.y - p.y) < 2

    b.execute("camera = g_cameraLocation; g_cameraLocation = Vector3:new(440, 0, 2)")
    a.execute("playerFeet = Vector3:new(469, 0, 1)")
    sits(1, 1)
    b.execute("cabInUse(train, cabAt(train, 1, 1), true)")
    check(figures() == "1E:MH_Sarah" and tag_near(1, 1), f"A drives from the cab in use: figure and tag there ({figures()})")
    sits(3, -1)
    check(figures() == "3W:MH_Sarah" and tag_near(3, -1),
          f"A sits at the other end, that cab isn't in use: figure and tag there, nobody in the one in use ({figures()})")
    b.execute("cabInUse(train, cabAt(train, 3, -1), true)")
    check(figures() == "3W:MH_Sarah", "A switches it on: still the only one")
    b.execute("cabInUse(train, nil, true)")
    check(figures() == "3W:MH_Sarah", "A switches it off and stays seated: still there")
    b.execute("cabInUse(train, cabAt(train, 1, 1), true)")
    sits(None, None)
    check(figures() == "", f"A walks through the train, a cab is on: nobody in any cab ({figures()})")
    b.execute("cabInUse(train, cabAt(train, 1, 1), false)")
    check(figures().startswith("1E:") and "Sarah" not in figures(), "A's local AI, or the server's, drives: the game's driver in the cab in use")
    b.execute("cabInUse(train, nil, nil); g_cameraLocation = camera")

    print("== feet height: the floor below the player, not getPlayerFeet")
    a.execute("playerFeet = Vector3:new(310, 0, 1.25)")
    check(abs(a.eval("MP_Avatars.capture().z") - 1.25) < 1e-6, "on the floor traced below the player")
    a.execute("floorMissing = true")
    check(abs(a.eval("MP_Avatars.capture().z") - 1.25) < 1e-6, "  no floor hit: 0.87 m below the location")
    a.execute("floorMissing = false; playerFeet = Vector3:new(310, 0, 1)")

    print("== name tags")
    a.execute("playerFeet = Vector3:new(310, 0, 1)")
    step(n=20)
    tag = gb.tags["MP_NameTag_5"]
    check(tag is not None and gb.texts[tag.tbName] == "Anna", "a tag with A's name")
    p = gb.positions[tag.box]
    check(p is not None and abs(p.x - 960) < 1 and abs(p.y - (540 - 105)) < 1,
          f"the tag in the canvas, above the head ({p.x:.0f}, {p.y:.0f})" if p is not None else "the tag in the canvas is placed")
    check(gb.visibility[tag.id] == gb.ESlateVisibility.HitTestInvisible, "shown")
    check(not any("Name tag error" in l for l in gb.logs.values()),"  no name tag errors")
    a.execute("playerFeet = Vector3:new(420, 0, 1)")
    step(n=20)
    check(gb.visibility[tag.id] == gb.ESlateVisibility.Hidden, "hidden beyond NAME_RANGE")
    a.execute("playerFeet = Vector3:new(310, 0, 1)")
    step(n=20)
    b.execute("g_cameraLocation = Vector3:new(320, 0, 2)")     # A is behind the camera
    step(n=2)
    check(gb.visibility[tag.id] == gb.ESlateVisibility.Hidden, "hidden behind the camera")
    b.execute("g_cameraLocation = Vector3:new(300, 0, 2)")

    print("== a late look: the figure changes")
    gb.MP_Avatars.receiveLook(gb.MP_Avatars, b.table_from({"playerId": 5, "character": "MH_Thomas"}))
    step(n=3)
    check(figure() is not None and figure().character == "MH_Thomas" and len(gb.spawned) == 2, "respawned as MH_Thomas")

    print("== silence, loading, leaving")
    a.execute("active = false")
    step(n=20)
    check(sent_to_b[-1]["state"] == 0 and figure().hiddenInGame is True, "A loads a map: hidden")
    a.execute("active = true")
    step(n=20)
    check(not figure().hiddenInGame, "back")
    for _ in range(4 * 60):
        b.execute(f"clock = clock + {1 / 60}")
        gb.MP_Avatars.updateNoPause(gb.MP_Avatars, 1 / 60)
    check(figure().hiddenInGame is True, "no reports for TIMEOUT: hidden")
    b.execute("MP_Session.players = { { id = 9, name = 'Bert' } }")
    step(n=8)
    check(gb.MP_Avatars.remotes[5] is None and gb.destroyed[gb.spawned[2].id] is True and gb.destroyed[tag.id] is True,
          "A left: figure and tag removed")

    print("== without the widget (loose Lua, no pak): no tags, no errors")
    c = client("B")
    gc = c.globals()
    c.execute("widgetMissing = true")
    rep = P.roundtrip(P.Msg.AVATARS, {"avatars": [{"id": 5, "seq": 1, "state": 1, "x": 305, "y": 0, "z": 1}]})
    rep["avatars"] = c.table_from([c.table_from(x) for x in rep["avatars"]])
    gc.MP_Avatars.receive(gc.MP_Avatars, c.table_from(rep))
    for _ in range(30):
        c.execute(f"clock = clock + {1 / 60}")
        gc.MP_Avatars.updateNoPause(gc.MP_Avatars, 1 / 60)
    check(gc.MP_Avatars.remotes[5].actor is not None and gc.MP_Avatars.noTags is True, "figure shown, tags off")
    check(sum(1 for l in gc.logs.values() if "No name tags" in l) == 1, "logged once")

    print("== a train this client has not spawned: hidden, not misplaced")
    rep = P.roundtrip(P.Msg.AVATARS, {"avatars": [{"id": 5, "seq": 2, "state": 2, "x": 1000, "y": 0, "z": 1, "trainId": 99, "car": 1}]})
    rep["avatars"] = c.table_from([c.table_from(x) for x in rep["avatars"]])
    gc.MP_Avatars.receive(gc.MP_Avatars, c.table_from(rep))
    for _ in range(30):
        c.execute(f"clock = clock + {1 / 60}")
        gc.MP_Avatars.updateNoPause(gc.MP_Avatars, 1 / 60)
    check(gc.MP_Avatars.remotes[5].actor.hiddenInGame is True, "hidden")

    errors = [l for g in (ga, gb, gc) for l in g.logs.values() if "Cannot" in l or "error" in l]
    check(not errors, f"no errors logged {errors}")

    print()
    print("RESULT: " + ("ALL PASS" if not fails else f"{len(fails)} FAILED: " + "; ".join(fails)))
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
