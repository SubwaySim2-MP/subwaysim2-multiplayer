"""Test of the door sync of player trains (Lua/MP_Doors.lua).

One physical train of three cars stands on a straight track (x along segment 1; segment 2
runs the other way). The driver's game has it as composition A, spawned from the east
end; another player's puppet B was spawned from the west end (as after a reversal), so
its cars come in the other order and every car faces the other way in it, and it lags
8 m behind. Doors and door managers model the game's (DoorManager.lua, VehicleDoor.lua):
sides are the vehicle's own, DoorManager methods take the composition's side, a door
opens only when its side is unlocked. Whatever the driver does, the same physical
doors must end up unlocked and open on B. Also: the newest state wins (seq), the driver
sends on change and once a second, a car that gets its body late catches up, and a
door a local passenger opens on B is left alone.

  pip install lupa
  python tests/test_doors.py
"""
import os
import sys

from lupa import luajit21 as lj

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_DIR = os.path.join(os.path.dirname(HERE), "Lua")
import codec as P  # noqa: E402

STUBS = r'''
clock = 0
MP_Net = { now = function() return clock end, log = function() end }

Vector3 = {}
Vector3.__index = Vector3
Vector3.__sub = function(a, b) return Vector3.new(a.x - b.x, a.y - b.y, a.z - b.z) end
function Vector3.new(x, y, z) return setmetatable({ x = x, y = y, z = z }, Vector3) end
function Vector3.dotProduct(a, b) return a.x * b.x + a.y * b.y + a.z * b.z end
function Vector3.distanceTo(a, b) local d = a - b return math.sqrt(Vector3.dotProduct(d, d)) end

TRACK = 2000
RailwaySystem = {
  getLocation = function(s, d)
    if s == 1 then return Vector3.new(d, 0, 0) elseif s == 2 then return Vector3.new(TRACK - d, 0, 0) end
  end,
}

DoorManager = {}

-- a door: side is the vehicle's own; it opens only when unlocked (VehicleDoor.openDoor)
Door = {}
Door.__index = Door
function Door:openDoor(stayOpen) if not self.isUnlocked then self.hasRequest = true return end self.animTimeTarget = 1 end
function Door:closeDoor() self.animTimeTarget = 0 end
function Door:getExteriorLocation()
  local car = self.car
  return Vector3.new(car.composition.shift + car.center + car.facing * self.lx, self.side * car.facing * 1.8, 0)
end

-- DoorManager: doorsUnlocked by the vehicle's sides, methods take the composition's side
DM = {}
DM.__index = DM
function DM:unlockDoors(side)
  side = side * self.vehicle:getOrientation()
  self.doorsUnlocked[side] = true
  for _, d in ipairs(self.passengerDoors) do if d.side == side then d.isUnlocked = true end end
end
function DM:lockDoors(side)
  side = side * self.vehicle:getOrientation()
  self.doorsUnlocked[side] = false
  self.doorsToUnlock[side] = nil
  for _, d in ipairs(self.passengerDoors) do if d.side == side then d.isUnlocked = false; d.animTimeTarget = 0 end end
end

Vehicle = {}
Vehicle.__index = Vehicle
function Vehicle:getComponent(class) if class == DoorManager then return self.dm end end
function Vehicle:getOrientation() return self.orientation end

-- physical cars: centre x, facing (+1 east); three doors a side at -6, 0, 6 m
PHYSICAL = { { center = 450, facing = 1 }, { center = 430, facing = -1 }, { center = 410, facing = 1 } }

function makeDoors(car)
  local doors = {}
  for i = 1, 6 do
    doors[i] = setmetatable({ car = car, side = i <= 3 and -1 or 1, lx = ({ -6, 0, 6 })[(i - 1) % 3 + 1],
                              animTimeTarget = 0, isUnlocked = false, index = i }, Door)
    -- DoorManager.onBodyCreated: doors of a side that is unlocked come unlocked
    if car.dm ~= nil and car.dm.doorsUnlocked[doors[i].side] then doors[i].isUnlocked = true end
  end
  return doors
end

Composition = {}
Composition.__index = Composition
-- dir 1: the front is the east end (vehicles east to west), -1: the west end
function makeComposition(dir, shift)
  local c = setmetatable({ dir = dir, shift = shift, vehicles = {} }, Composition)
  local order = dir == 1 and { 1, 2, 3 } or { 3, 2, 1 }
  for _, p in ipairs(order) do
    local car = setmetatable({ composition = c, physical = p, center = PHYSICAL[p].center, facing = PHYSICAL[p].facing,
                               orientation = PHYSICAL[p].facing * dir }, Vehicle)
    car.dm = setmetatable({ vehicle = car, doorsUnlocked = { [-1] = false, [1] = false }, doorsToUnlock = {} }, DM)
    car.dm.passengerDoors = makeDoors(car)
    table.insert(c.vehicles, car)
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

A = makeComposition(1, 0)       -- the driver's
B = makeComposition(-1, -8)     -- another player's puppet: from the other end, 8 m behind
puppet = { trainComposition = B }

function car(c, p) for _, v in ipairs(c.vehicles) do if v.physical == p then return v end end end

-- physical door states of a composition: "p.i=unlocked/open" by physical car and door
function physical(c)
  local out = {}
  for p = 1, 3 do
    local v = car(c, p)
    for i, d in ipairs(v.dm.passengerDoors) do
      -- the same physical door: car p, side and place in the world
      local wside = d.side * v.facing
      local wx = v.facing * d.lx
      table.insert(out, string.format("%d%s%+d=%s%s", p, wside < 0 and "S" or "N", wx,
        d.isUnlocked and "u" or "-", d.animTimeTarget > 0.5 and "O" or "c"))
    end
  end
  table.sort(out)
  return table.concat(out, " ")
end

sent = {}
driving = { trainId = 7, composition = A }
function report() MP_Doors.report(driving, function(d) table.insert(sent, d) end) end
function deliver()
  local d = sent[#sent]
  return d
end
'''

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def main():
    lua = lj.LuaRuntime(unpack_returned_tuples=True)
    lua.execute(STUBS)
    with open(os.path.join(LUA_DIR, "MP_Doors.lua"), encoding="utf-8") as f:
        lua.execute(f.read())
    g = lua.globals()

    def roundtrip(d):
        """The state through the wire (the server decodes it, relays it as it is)."""
        data = {"trainId": d["trainId"], "seq": d["seq"], "segment": d["segment"], "distance": d["distance"],
                "cars": [dict(c) for c in d["cars"].values()]}
        for c in data["cars"]:
            for k in ("unlocked", "left", "right"):
                c[k] = int(c[k])
        return P.roundtrip(P.Msg.PLAYER_DOORS, data)

    train = lua.eval("{ driverId = 5 }")

    def step(text):
        """The driver reports; the state goes through the wire to the other client's puppet."""
        g.clock += 0.1
        before = len(g.sent)
        g.report()
        if len(g.sent) > before:
            msg = roundtrip(g.sent[len(g.sent)])
            msg["cars"] = lua.table_from([lua.table_from(c) for c in msg["cars"]])
            g.MP_Doors.receive(train, lua.table_from(msg), 9)
        lua.eval("function(t) return MP_Doors.apply(puppet, t.doorMirror) end")(train)
        a, b = g.physical(g.A), g.physical(g.B)
        check(a == b, text)
        if a != b:
            print("   driver: " + a)
            print("   puppet: " + b)

    print("== a puppet spawned from the other end mirrors the driver's doors")
    step("all closed and locked")
    lua.execute("for _, v in ipairs(A.vehicles) do v.dm:unlockDoors(1) end")
    step("driver unlocks the right side (composition side): the same physical side unlocks")
    lua.execute('''for _, v in ipairs(A.vehicles) do
        local first, last
        for _, d in ipairs(v.dm.passengerDoors) do if d.isUnlocked then first = first or d; last = d end end
        first:openDoor(true); last:openDoor(true)
      end''')
    step("passengers open two doors per car: the same physical doors open")
    opened = lua.eval("(function() local n = 0 for _, v in ipairs(B.vehicles) do for _, d in ipairs(v.dm.passengerDoors) do "
                      "if d.animTimeTarget > 0.5 then n = n + 1 end end end return n end)()")
    check(opened == 6, f"6 doors open on the puppet ({opened})")
    lua.execute("car(A, 2).dm.passengerDoors[ (function() for i, d in ipairs(car(A, 2).dm.passengerDoors) do "
                "if d.animTimeTarget > 0.5 then return i end end end)() ]:closeDoor()")
    step("one door closes by itself: it closes on the puppet")

    print("== local passengers, late bodies")
    local_door = lua.eval('''(function() for _, d in ipairs(car(B, 3).dm.passengerDoors) do
        if d.isUnlocked and d.animTimeTarget < 0.5 then d:openDoor(false); return d end end end)()''')
    check(local_door is not None and local_door.animTimeTarget == 1, "a passenger on the puppet's side opens another door")
    g.clock += 1.5
    g.report()                                   # a repeat, nothing changed
    lua.eval("function(t) return MP_Doors.apply(puppet, t.doorMirror) end")(train)
    check(local_door.animTimeTarget == 1, "the repeated state leaves that door alone")
    local_door.animTimeTarget = 0                # it closes again by itself
    lua.execute("car(B, 1).dm.passengerDoors = {}")    # far away: no body
    lua.execute("car(A, 1).dm.passengerDoors[ (function() for i, d in ipairs(car(A, 1).dm.passengerDoors) do "
                "if d.isUnlocked and d.animTimeTarget < 0.5 then return i end end end)() ]:openDoor(true)")
    g.clock += 0.1
    g.report()
    msg = roundtrip(g.sent[len(g.sent)])
    msg["cars"] = lua.table_from([lua.table_from(c) for c in msg["cars"]])
    g.MP_Doors.receive(train, lua.table_from(msg), 9)
    lua.eval("function(t) return MP_Doors.apply(puppet, t.doorMirror) end")(train)
    lua.execute("local v = car(B, 1); v.dm.passengerDoors = makeDoors(v)")   # the body comes
    step("a car without a body gets the doors when its body comes")

    print("== locking")
    lua.execute("for _, v in ipairs(A.vehicles) do v.dm:lockDoors(1) end")
    step("driver locks: everything closed and locked on the puppet")
    lua.execute("car(A, 2).dm:unlockDoors(-1); car(A, 2).dm.passengerDoors[1]:openDoor(true)")
    step("other side of one car only")

    print("== opened from the cab: open for everybody, whatever happened to the doors before")
    lua.execute("for _, v in ipairs(A.vehicles) do v.dm:lockDoors(-1); v.dm:unlockDoors(1); for _, d in ipairs(v.dm.passengerDoors) do "
                "if d.isUnlocked then d:openDoor(true) end end end")
    step("the driver opens all doors of a side")
    lua.execute("for _, v in ipairs(B.vehicles) do for _, d in ipairs(v.dm.passengerDoors) do d:closeDoor() end end")
    step("doors that closed on this side only open again (the driver's are open)")
    # handed back to the server's AI, which shuts the doors; then somebody drives again
    lua.execute("for _, c in ipairs({ A, B }) do for _, v in ipairs(c.vehicles) do v.dm:lockDoors(1) end end")
    lua.execute("for _, v in ipairs(A.vehicles) do v.dm:unlockDoors(1); for _, d in ipairs(v.dm.passengerDoors) do "
                "if d.isUnlocked then d:openDoor(true) end end end")
    step("the next driver opens all doors")

    print("== sending and ordering")
    n0 = len(g.sent)
    for _ in range(5):
        g.clock += 0.1
        g.report()
    check(len(g.sent) == n0, "no change: nothing sent within a second")
    g.clock += 1.0
    g.report()
    check(len(g.sent) == n0 + 1, "once a second anyway")
    seq = train.doorMirror.seq
    old = lua.table_from({"seq": (seq - 1) % 65536, "segment": 1, "distance": 0, "cars": lua.table_from([])})
    g.MP_Doors.receive(train, old, 9)
    check(train.doorMirror.seq == seq, "an older state is dropped")
    train.doorMirror.seq = 65535
    new = lua.table_from({"seq": 0, "segment": 1, "distance": 0, "cars": lua.table_from([])})
    g.MP_Doors.receive(train, new, 9)
    check(train.doorMirror.seq == 0, "sequence numbers wrap")
    mine = lua.eval("{ driverId = 9 }")
    g.MP_Doors.receive(mine, new, 9)
    check(mine.doorMirror is None, "my own train's doors are not mirrored")

    print()
    print("RESULT: " + ("ALL PASS" if not fails else f"{len(fails)} FAILED: " + "; ".join(fails)))
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
