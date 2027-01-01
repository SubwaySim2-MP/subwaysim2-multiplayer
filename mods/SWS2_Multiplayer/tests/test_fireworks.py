"""Test of the New Year's Eve fireworks (Lua/MP_Fireworks.lua).

A LuaJIT state per client with stand-ins of the game. The track: 2 km outdoors along the
x axis (both directions, as the game lists them) and 2 km in a tunnel next to it.

The setting that turns them off, the schedule over the evening, only places beside outdoor track, only the outer side of
parallel tracks, a junction no louder than a line, two clients with different frame timing
fire the same ones, the limit, a failing spawn and leaving the session.

  pip install lupa
  python tests/test_fireworks.py
"""
import sys

from lupa import luajit21 as lj

from codec import LUA_DIR

STUBS = r'''
clock = 0
logs = {}
g_scenario = {}
MP_Net = { now = function() return clock end, log = function(fmt, ...) table.insert(logs, string.format(fmt, ...)) end }
MP_Config = { FIREWORKS = true }
listeners = 0
MP_Gate = { addListener = function() listeners = listeners + 1 end }
MP_Session = { state = "connected" }
wanted = true
MP_Settings = { get = function(name) assert(name == "MP_showFireworks") return wanted end }
active = true
MP_Puppets = { isActive = function() return active end }
world = { day = 0, seconds = 0 }
MP_World = { getTime = function()
	local days = math.floor(world.seconds / 86400)
	return world.day + days, (world.seconds - days * 86400) / 60
end }

Vector2 = { new = function(self, x, y) return { x = x, y = y } end }
Vector3 = { new = function(self, x, y, z) return { x = x, y = y, z = z } end }
Transform = { new = function(self, location, rotation) return { location = location } end }

-- the ground below the track: nothing there unless a test sets it
groundAt, probed = nil, {}
World = { sweepSphereProbe = function(from, to, radius)
	probed = { from = from.z, to = to.z, x = from.x, y = from.y }
	if groundAt ~= nil and groundAt <= from.z and groundAt >= to.z then
		return { x = from.x, y = from.y, z = groundAt }, { x = 0, y = 0, z = 1 }
	end
end }

-- 1/2: outdoors along y = 0 (both directions), 3/4: a tunnel along y = 200
LENGTH = 2000
RailwaySystem = {
	getBounds = function() return { x = 0, y = 0 }, { x = LENGTH, y = 200 } end,
	getSegmentIds = function() return { 4, 2, 1, 3 } end,
	flipSegment = function(id) return id % 2 == 1 and id + 1 or id - 1 end,
	getSegmentLength = function() return LENGTH end,
	getChannelValueInt = function(channel, id) assert(channel == "Tunnel") return id > 2 and 1 or 0 end,
	getLocation = function(id, d) return { x = d, y = id > 2 and 200 or 0, z = 5 }, { x = 1, y = 0, z = 0 } end,
}

spawned, nextId = {}, 0
spawnFails = false
Actor = { spawn = function(blueprint, transform)
	if spawnFails then return nil end
	nextId = nextId + 1
	table.insert(spawned, { blueprint = blueprint, x = transform.location.x, y = transform.location.y,
		z = transform.location.z, at = world.seconds })
	return { id = nextId }
end }

g_cameraLocation = { x = 1000, y = 0, z = 5 }
'''


def client(enabled=True):
    lua = lj.LuaRuntime(unpack_returned_tuples=True)
    lua.execute(STUBS)
    lua.globals().MP_Config.FIREWORKS = enabled
    with open(LUA_DIR + "/MP_Fireworks.lua", encoding="utf-8-sig") as f:
        lua.execute(f.read())
    return lua


def day_of(lua, year, month, day):
    return lua.eval(f"math.floor(os.time({{ year = {year}, month = {month}, day = {day}, hour = 12 }}) / 86400)")


def set_time(lua, hour, minute=0, second=0, date=(2026, 12, 31)):
    g = lua.globals()
    g.world.day = day_of(lua, *date)
    g.world.seconds = hour * 3600 + minute * 60 + second


def run(lua, seconds, step=0.1):
    """Frames of `step` seconds: the world clock and the own one go on together."""
    lua.execute(f"""
        local left = {seconds}
        while left > 1e-9 do
            local d = math.min({step}, left)
            left = left - d
            world.seconds = world.seconds + d
            clock = clock + d
            MP_Fireworks:updateNoPause(d)
            assert(not MP_Fireworks.failed, logs[#logs])
        end
    """)


def spawned(lua):
    return [dict(s.items()) for s in lua.globals().spawned.values()]


def many_lines(lua):
    """Six double tracks 200 m apart instead of the one."""
    lua.execute("""
        local ids = {}
        for id = 1, 12 do ids[id] = id end
        RailwaySystem.getSegmentIds = function() return ids end
        RailwaySystem.getChannelValueInt = function() return 0 end
        RailwaySystem.getLocation = function(id, d)
            return { x = d, y = 200 * math.floor((id - 1) / 2), z = 5 }, { x = 1, y = 0, z = 0 }
        end
    """)


def count_in(lua, hour, minute=0, seconds=600, date=(2026, 12, 31)):
    set_time(lua, hour, minute, date=date)
    lua.execute("spawned = {}")
    run(lua, seconds, 0.5)
    return len(spawned(lua))


failures = []


def check(name, ok, detail=""):
    print(("ok   " if ok else "FAIL ") + name + (f"  ({detail})" if detail else ""))
    if not ok:
        failures.append(name)


lua = client()
check("nothing before 18:00", count_in(lua, 16) == 0)
check("nothing on another day", count_in(lua, 23, date=(2026, 12, 30)) == 0)
check("nothing after 02:00", count_in(lua, 2, date=(2027, 1, 1)) == 0)

# 2 km of track has about 12 cells within range: the schedule's numbers apply
evening = count_in(lua, 19, seconds=3600)
late = count_in(lua, 23, 40)
peak = count_in(lua, 0, 5, date=(2027, 1, 1))
after = count_in(lua, 0, 50, date=(2027, 1, 1))
check("one every minute or two in the evening", 15 <= evening <= 55, f"{evening} in an hour")
check("more before midnight", 18 <= late <= 55, f"{late} in 10 min")
check("about one a second after midnight", 350 <= peak <= 850, f"{peak} in 10 min")
check("dying down", after < peak / 4, f"{after} in 10 min")
last = count_in(lua, 1, 45, date=(2027, 1, 1))
check("a few stragglers until 02:00", 0 < last < after, f"{last} in 10 min")

count_in(lua, 0, 1, date=(2027, 1, 1))
places = spawned(lua)
check("only rockets", all("Rocket" in s["blueprint"] for s in places))
check("30-120 m from the outdoor track", all(30 <= abs(s["y"]) <= 120 for s in places))
check("on both sides of it", any(s["y"] > 0 for s in places) and any(s["y"] < 0 for s in places))
check("within range of the camera", all(abs(s["x"] - 1000) <= 700 for s in places))


def station(offsets):
    """Parallel outdoor tracks at these y (m), one direction listed each."""
    c = client()
    c.execute("""
        local at = { %s }
        local ids = {}
        for i = 1, #at do ids[#ids + 1] = 2 * i - 1 end
        RailwaySystem.getSegmentIds = function() return ids end
        RailwaySystem.getChannelValueInt = function() return 0 end
        RailwaySystem.getLocation = function(id, d)
            return { x = d, y = at[(id + 1) / 2], z = 5 }, { x = 1, y = 0, z = 0 }
        end
    """ % ", ".join(map(str, offsets)))
    count_in(c, 0, 1, date=(2027, 1, 1))
    return [s["y"] for s in spawned(c)]


ys = station([-12, -8, 0, 4, 16])
check("a station of five tracks: only outside all of them",
      len(ys) > 100 and all(y <= -12 - 30 or y >= 16 + 30 for y in ys) and min(ys) < 0 < max(ys), f"{len(ys)} rockets")
ys = station([0, 40])
check("two lines 40 m apart: nothing between them", all(y <= -30 or y >= 70 for y in ys), f"{len(ys)} rockets")
ys = station([0, 200])
check("two lines 200 m apart: between them 25 m or more from either",
      any(0 < y < 200 for y in ys) and all(min(abs(y), abs(y - 200)) >= 25 for y in ys))

junction = client()
many_lines(junction)
crowded = count_in(junction, 0, 5, date=(2027, 1, 1))
check("many lines are no louder than one", 0.6 < crowded / peak < 1.6, f"{crowded} / {peak}")

# the same for every player, whatever the frame rate
a, b = client(), client()
for c, step in ((a, 0.016), (b, 0.23)):
    set_time(c, 0, 5, date=(2027, 1, 1))
    run(c, 120, step)
key = lambda c: sorted((s["blueprint"], round(s["x"], 3), round(s["y"], 3)) for s in spawned(c) if 5 < s["at"] % 3600 - 300 < 115)
check("two players see the same ones", len(key(a)) > 20 and key(a) == key(b), f"{len(key(a))} / {len(key(b))}")

# the height: on the ground below the track (it is at 5 m), else under the track
def heights(prepare):
    c = client()
    c.execute(prepare)
    count_in(c, 0, 1, date=(2027, 1, 1))
    return c, {s["z"] for s in spawned(c)}


c, zs = heights("groundAt = -7.5")
check("on the ground below a bridge", zs == {-7.5}, str(zs))
probe = c.globals().probed
check("probed downwards where the rocket goes", probe["from"] == 7 and probe["to"] == -75 and abs(probe["y"]) >= 30)
c, zs = heights("")
check("no ground found: 10 m below the track", zs == {-5}, str(zs))
check("nothing logged while all works", len(c.globals().logs) == 0, f"{len(c.globals().logs)} lines")
c, zs = heights('World.sweepSphereProbe = function() error("not here") end')
messages = [m for m in c.globals().logs.values() if "can't probe" in m]
check("no probe in the game: still rockets, under the track, logged once", zs == {-5} and len(messages) == 1, str(zs))
check("log lines carry [Fireworks]", all(m.startswith("[Fireworks] ") for m in c.globals().logs.values()))

# removal, the limit, leaving the session
lua = client()
set_time(lua, 0, 0, date=(2027, 1, 1))
run(lua, 70)
g = lua.globals()
alive = lua.eval("#MP_Fireworks.alive")
check("old ones forgotten", alive < len(g.spawned), f"{alive} of {len(g.spawned)} counted")
check("never more than the limit", alive <= g.MP_Fireworks.MAX_ALIVE)
g.MP_Session.state = None
run(lua, 1)
check("runs only with MP_Config.FIREWORKS", client().globals().listeners == 1 and client(False).globals().listeners == 0)
check("session over: nothing kept", lua.eval("#MP_Fireworks.alive == 0 and MP_Fireworks.cells == nil"))
lua.execute('MP_Session.state = "connected" spawned = {}')
run(lua, 30)
check("works again in the next one", len(g.spawned) > 0)

# turned off in the settings
lua = client()
g = lua.globals()
g.wanted = False
check("turned off: nothing", count_in(lua, 0, 1, date=(2027, 1, 1)) == 0)
g.wanted = True
run(lua, 0.1)
check("on again: nothing caught up", len(g.spawned) <= 2, f"{len(g.spawned)}")
run(lua, 30)
check("and then they go on", len(g.spawned) > 10, f"{len(g.spawned)}")

# a game that can't spawn them: one try
lua = client()
lua.globals().spawnFails = True
set_time(lua, 0, 0, date=(2027, 1, 1))
run(lua, 60)
messages = [m for m in lua.globals().logs.values() if "can't spawn" in m]
check("a failing spawn is tried once", len(messages) == 1, f"{len(messages)} messages")

# a game whose track can't be read
lua = client()
lua.execute('RailwaySystem.getSegmentIds = function() error("no track") end')
set_time(lua, 0, 0, date=(2027, 1, 1))
run(lua, 60)
messages = [m for m in lua.globals().logs.values() if "after an error" in m]
check("an error reading the track is logged once", len(messages) == 1, f"{len(messages)} messages")

print(f"\n{len(failures)} failed" if failures else "\nall ok")
sys.exit(1 if failures else 0)
