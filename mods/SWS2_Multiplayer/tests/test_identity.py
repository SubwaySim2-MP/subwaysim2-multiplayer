"""Test of MP_Identity.lua: two players' games create the same server train with the same
car types, numbers, course number, driver and km counter; without the server's draws (and
for the game's own trains) the game draws as before.

With MP_GAME_LUA (the folder with the game's Lua scripts, see test_signals.py) the game's
own functions create the cars; without it, stand-ins that draw in the same order.

  pip install lupa
  python tests/test_identity.py
"""
import os
import re
import sys

from lupa import luajit21 as lj
from codec import load_patches

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_DIR = os.path.join(os.path.dirname(HERE), "Lua")

GAME_FUNCTIONS = {
    "Essentials/Utils.lua": ("Utils", ["drawRandom"]),
    "RailVehicle/MultipleUnit.lua": ("MultipleUnit", ["getNumberPools", "getFreeNumberCount", "drawRandomNumber", "setNumberUsed", "new", "getNumber"]),
    "RailVehicle/Components/VehicleNumber.lua": ("VehicleNumber", ["getPoolList", "new", "drawRandomNumber", "setNumberUsed"]),
    "ControlCenter/ControlCenter.lua": ("ControlCenter", ["getCompositionVehicleList"]),
}

STUBS = r'''
logs = {}
MP_Net = { log = function(fmt, ...) table.insert(logs, string.format(fmt, ...)) end }
MP_World = { laterTimetables = {}, running = {}, trainForTimetable = function(self, tt) return self.running[tt] end }
function ifelse(c, a, b) if c then return a end return b end
function getNoNil(a, b) if a == nil then return b end return a end
local function class() local c = {}; c.emptyNew = function() return setmetatable({}, { __index = c }) end; return c end
Utils, MultipleUnit, VehicleNumber, ControlCenter = {}, class(), class(), {}
MultipleUnit.getPersistentId = function(self) return self.id end
SavegameUtil = { initializePersistentInstance = function(o) o.id = #units + 1 end }
TableUtil = {
  deepCopy = function(t) if type(t) ~= "table" then return t end local r = {} for k, v in pairs(t) do r[k] = TableUtil.deepCopy(v) end return r end,
  reverse = function(t) local r = {} for i = #t, 1, -1 do r[#r + 1] = t[i] end return r end,
  copyAndInsert = function(from, to) for _, v in ipairs(from) do table.insert(to, v) end end,
}
g_scenario = { customData = {} }
g_controlCenter = { registerMultipleUnit = function(cc, u) table.insert(units, u) end }
units = {}

-- a pool vehicle of two unit types, and cars with numbers of their own
tables = {
  Mix = { isPoolVehicle = true, vehiclePool = { A3E = 1, A3L = 1 } },
  A3E = { isMultipleUnit = true, contentName = "A3E", numberPool = "Berlin", numberPoolMin = 482, numberPoolMax = 537, numberIncrement = 2,
    vehicles = { { contentName = "S", forward = true }, { contentName = "K", forward = false } } },
  A3L = { isMultipleUnit = true, contentName = "A3L", numberPool = "Berlin", numberPoolMin = 538, numberPoolMax = 639, numberIncrement = 2,
    vehicles = { { contentName = "S", forward = true }, { contentName = "K", forward = false } } },
  S = { vehicleNumber = { useMultipleUnitNumber = true } },
  K = { vehicleNumber = { useMultipleUnitNumber = true, muOffset = 1 } },
  DT5 = { vehicleNumber = { poolName = "HOCHBAHN", poolValueMin = 419, poolValueMax = 463 } },
}
characters = {}
for i = 1, 12 do characters[i] = { contentName = "C" .. i, isDriver = i > 4, data = {} } end
g_contentManager = {
  getDataTable = function(cm, contentType, prefix, name) return contentType == "railVehicle" and tables[name] or compositions[name] end,
  getDataTables = function() return characters end,
}
compositions = {
  Berlin_Mix = { vehicles = { { contentName = "Mix", direction = 1, forward = true }, { contentName = "Mix", direction = 1, forward = true }, { contentName = "Mix", direction = 1, forward = true } } },
  Hamburg = { vehicles = { { contentName = "DT5", forward = true }, { contentName = "DT5", forward = false } } },
}
Player = { getRandomDriverCharacter = function() local c = characters[math.random(5, #characters)]; return c, c.data end }
SSB_KMCounter = { _drawStartKm = function(self) return math.random(1000, 999999) end }
'''

# without the game's scripts: the same draws in the same order
STANDINS = r'''
Utils.drawRandom = function(tbl)
  local names = {} for name in pairs(tbl) do table.insert(names, name) end
  return names[math.random(#names)]
end
MultipleUnit.getFreeNumberCount = function(dt) return 1 end
MultipleUnit.drawRandomNumber = function(dt) return tostring(dt.numberPoolMin + 2 * math.random(0, (dt.numberPoolMax - dt.numberPoolMin - 1) / 2)) end
MultipleUnit.setNumberUsed = function() end
MultipleUnit.getNumber = function(self) return self.number end
MultipleUnit.new = function(self, dt)
  self = MultipleUnit:emptyNew(); self.number = self.drawRandomNumber(dt); table.insert(units, self); self.id = #units; return self
end
VehicleNumber.drawRandomNumber = function(self, name, numbers) return tostring(numbers[math.random(#numbers)]) end
VehicleNumber.new = function(self, vehicle)
  self = VehicleNumber:emptyNew()
  local n = vehicle.dataTable.vehicleNumber
  if n.useMultipleUnitNumber then
    self.vehicleNumber = string.format("%03d", tonumber(vehicle:getMultipleUnit():getNumber()) + (n.muOffset or 0))
  else
    local numbers = {} for i = n.poolValueMin, n.poolValueMax do table.insert(numbers, i) end
    self.vehicleNumber = self:drawRandomNumber(n.poolName, numbers)
  end
  return self
end
ControlCenter.getCompositionVehicleList = function(self, name)
  local out = {}
  for _, v in ipairs(compositions[name].vehicles) do
    local dt = tables[v.contentName]
    if dt.isPoolVehicle then
      local options = {}
      for option, weight in pairs(dt.vehiclePool) do if MultipleUnit.getFreeNumberCount(tables[option]) > 0 then options[option] = weight end end
      dt = tables[Utils.drawRandom(options)]
    end
    if dt.isMultipleUnit then
      local unit = MultipleUnit:new(dt)
      for _, c in ipairs(dt.vehicles) do table.insert(out, { contentName = c.contentName, multipleUnitId = unit.id }) end
    else table.insert(out, { contentName = v.contentName }) end
  end
  return out
end
'''

SPAWN = r'''
-- as ControlCenter:_spawn_spawnTrainCompositionInternal: the vehicle list, then the vehicles
g_controlCenter.spawnTrainComposition = function(cc, name)
  if compositions[name] == nil then error("Invalid train composition") end
  local c = { vehicles = {}, name = name, extra = math.random(1, 1000000) }
  for _, v in ipairs(ControlCenter.getCompositionVehicleList(cc, name, 1)) do
    local vehicle = { dataTable = tables[v.contentName], getMultipleUnit = function() return units[v.multipleUnitId] end,
      getTrainComposition = function() return c end }
    vehicle.getVehicleNumber = function() return vehicle.number end
    vehicle.number = VehicleNumber:new(vehicle).vehicleNumber
    table.insert(c.vehicles, vehicle)
  end
  c.cabs = { [1] = {}, [-1] = {} }
  for _, cab in pairs(c.cabs) do cab.updateCharacterVisibility = function(self) self.driver = Player:getRandomDriverCharacter().contentName end end
  c.getCabForDirection = function(self, direction) return self.cabs[direction] end
  c.resetCourseNumber = function(self) self.courseNumber = nil end
  return c
end
function spawn(train)
  local ok, c = MP_Identity.create(train, g_controlCenter.spawnTrainComposition, g_controlCenter, train.composition)
  if not ok then return nil, c end
  c.mpTrainId = train.id
  MP_Identity.apply(train, c)
  return c
end
function numbers(c) local r = {} for _, v in ipairs(c.vehicles) do table.insert(r, v.number) end return table.concat(r, " ") end
function drivers(c) for _, d in ipairs({ 1, -1 }) do c.cabs[d]:updateCharacterVisibility() end return c.cabs[1].driver .. " " .. c.cabs[-1].driver end
function km(c) return SSB_KMCounter._drawStartKm({ vehicle = c.vehicles[1] }) end
'''

FAILED = []


def check(cond, what):
    print(("  ok   " if cond else "  FAIL ") + what)
    if not cond:
        FAILED.append(what)


def game_functions():
    """The Lua source of GAME_FUNCTIONS, or None without MP_GAME_LUA."""
    root = os.environ.get("MP_GAME_LUA", "")
    if not os.path.isdir(root):
        return None
    out = []
    for path, (cls, names) in GAME_FUNCTIONS.items():
        with open(os.path.join(root, *path.split("/")), encoding="utf-8") as f:
            text = f.read()
        for name in names:
            start = text.index(f"\n{cls}.{name} = function")
            out.append(text[start:text.index("\nend\n", start) + 5])
    return re.sub(r"return nil, *\n", "return nil, nil\n", "\n".join(out))


def game(code, seed):
    """One player's game, with its own chance."""
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(STUBS)
    L.execute(code)
    L.execute(SPAWN)
    with open(os.path.join(LUA_DIR, "MP_Identity.lua"), encoding="utf-8") as f:
        L.execute(f.read())
    load_patches(L)
    L.execute(f"math.randomseed({seed}); for _ = 1, 10 do math.random() end")
    return L


def run(code):
    a, b = game(code, 1), game(code, 2)
    train = ('train = { id = 5, composition = "Berlin_Mix", course = 7, '
             'cars = "pick=A3L\\nunit=600\\npick=A3E\\nunit=490\\npick=A3L\\nunit=538" }')
    for L in (a, b):
        L.execute(train + "; c = spawn(train)")
    print("== a train with cars of the server's choice")
    check(a.eval("numbers(c)") == "600 601 490 491 538 539", f"types and numbers as sent ({a.eval('numbers(c)')})")
    check(a.eval("numbers(c)") == b.eval("numbers(c)"), "the same for the other player")
    check(a.eval("c.extra") == b.eval("c.extra"), "other draws while it is created: the same")
    check(a.eval("math.random()") != b.eval("math.random()"), "after that each game has its own chance again")
    check(a.eval("MP_Identity.stats.own") == 0 and a.eval("#logs") == 0, "nothing left to the game")

    print("== course number, driver, km counter")
    check(a.eval("c.courseNumber") == 7, "course number")
    a.execute("c:resetCourseNumber()")
    check(a.eval("c.courseNumber") == 7, "it stays when a player takes the train over")
    da, db = a.eval("drivers(c)"), b.eval("drivers(c)")
    check(da == db and da.split()[0] == da.split()[1], f"the same driver in both cabs, for both players ({da})")
    check(int(da.split()[0][1:]) > 4, "a driver's figure")
    b.execute("local r = {} for i = #characters, 1, -1 do table.insert(r, characters[i]) end characters = r")
    check(b.eval("drivers(c)") == da, "in whatever order the figures are listed")
    check(a.eval("km(c)") == b.eval("km(c)"), "km counter")
    many = a.eval("(function() local seen, n = {}, 0 for id = 1, 400 do MP_Identity.driverOf = id; "
                  "local d = Player:getRandomDriverCharacter().contentName; if not seen[d] then seen[d] = true; n = n + 1 end end "
                  "MP_Identity.driverOf = nil; return n end)()")
    check(many == 8, f"all figures drive ({many} of 8 on 400 trains)")
    a.execute("t1, t2, t3 = {}, {}, {}; MP_World.running[t1] = train; MP_World.laterTimetables[t2] = train")
    check(a.eval("MP_Identity.courseOf(t1)") == 7 and a.eval("MP_Identity.courseOf(t2)") == 7 and a.eval("MP_Identity.courseOf(t3)") is None,
          "of its timetables, now and later")

    print("== created anew (left and came back)")
    a.execute("c2 = spawn(train)")
    check(a.eval("numbers(c2)") == a.eval("numbers(c)") and a.eval("c2.extra") == a.eval("c.extra") and a.eval("drivers(c2)") == da, "the same train")

    print("== a car type whose numbers seem used up here")
    a.execute('for i = 482, 537 do MultipleUnit.setNumberUsed("Berlin", tostring(i), true) end; c2 = spawn(train)')
    check(a.eval("numbers(c2)") == a.eval("numbers(c)"), "still the server's choice")

    print("== cars with numbers of their own")
    a.execute('c = spawn({ id = 6, composition = "Hamburg", cars = "car:HOCHBAHN=430\\ncar:HOCHBAHN=419", course = 0 })')
    check(a.eval("numbers(c)") == "430 419" and a.eval("c.courseNumber") is None, "numbers as sent, no course number sent")

    print("== without fitting draws")
    a.execute('c = spawn({ id = 7, composition = "Hamburg", cars = "car:HOCHBAHN=999" })')
    check(all(419 <= int(n) <= 463 for n in a.eval("numbers(c)").split()) and a.eval("#logs") == 1, "the game draws, one log line")
    a.execute('c = spawn({ id = 8, composition = "Berlin_Mix", cars = "" })')
    b.execute('c = spawn({ id = 8, composition = "Berlin_Mix", cars = "" })')
    check(len(a.eval("numbers(c)").split()) == 6, "no draws (older map export): the train still comes")
    a.execute('local random = math.random; ok = spawn({ id = 9, composition = "Missing", cars = "unit=600" }); restored = math.random == random')
    check(a.eval("ok") is None and a.eval("restored") and a.eval("MP_Identity.queues") is None, "a failed creation leaves nothing behind")
    a.execute('own = {}; for i = 1, 8 do own[i] = numbers(g_controlCenter:spawnTrainComposition("Hamburg")) end')
    check(len({a.eval(f"own[{i}]") for i in range(1, 9)}) > 1, "the game's own trains draw as before")


def main():
    print("# stand-ins")
    run(STANDINS)
    code = game_functions()
    if code is None:
        print("SKIPPED the game's own functions: MP_GAME_LUA not set")
    else:
        print("# the game's own functions")
        run(code)
    print(f"\n{len(FAILED)} check(s) failed" if FAILED else "\nAll checks passed.")
    return 1 if FAILED else 0


if __name__ == "__main__":
    sys.exit(main())
