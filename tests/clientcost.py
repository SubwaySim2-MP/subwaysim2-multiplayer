"""What the mod's Lua costs a player's game, per message, per train and per avatar, in
microseconds: the real scripts on the stand-ins of the mod's own tests, with LuaJIT's compiler
and without it. What the engine does for them (characters, train bodies, the network module) is
not in it: only the game can show that. No test that passes or fails.

The game moves the trains near the player every frame, of those without bodies only one per
frame, in turn (ControlCenter._updateInternal). So do the 40 puppets here, 6 of them near.

  pip install lupa
  python tests/clientcost.py
"""
import sys

from paths import ROOT  # noqa: F401  (puts the codec on sys.path)

sys.path.insert(0, str(ROOT) + "/mods/SWS2_Multiplayer/tests")
import test_avatars as avatars  # noqa: E402
import test_sync as sync  # noqa: E402

TIMER = r'''
-- the best of five rounds: other programs only make it slower
function cost(n, f)
  local best = math.huge
  for round = 1, 5 do
    local start = os.clock()
    for i = 1, n do f(i) end
    best = math.min(best, os.clock() - start)
  end
  return best / n * 1e6
end
'''

READ = r'''
-- a datagram's fields one after the other, as the game's network module hands them out
local fields, at = {}, 0
local function read() at = at + 1; return fields[at] end
Network = { readUInt8 = read, readUInt16 = read, readUInt32 = read, readInt32 = read, readString = read }
local function put(schema, data, out)
  for _, f in ipairs(schema) do
    if f[2] == "list" then
      out[#out + 1] = #data[f[1]]
      for _, d in ipairs(data[f[1]]) do put(f[3], d, out) end
    else
      out[#out + 1] = data[f[1]] or (f[2] == "str" and "" or 0)
    end
  end
  return out
end
function reader(t, data)
  local schema, list = MP_Protocol.SCHEMA[t], put(MP_Protocol.SCHEMA[t], data, {})
  return function() fields, at = list, 0; return MP_Protocol.readFields(schema) end
end
'''


def measure(jit):
    L = sync.client()
    if not jit:
        L.execute("jit.off(); jit.flush()")
    L.execute(TIMER + READ)
    out = L.eval(r'''(function()
      local r = {}
      clock = 100
      MP_Session.clock = { offset = 5000 }
      for id = 100, 159 do
        MP_World:onReliableMessage(MP_Msg.TRAIN_SPAWN, { trainId = id, line = "U2", service = "x", composition = "C", length = 60,
          hidden = 0, load = 0, tripKey = "", tripDay = 0, stopIndex = 1, baseComposition = "", cars = "", course = 0 })
        MP_World:onReliableMessage(MP_Msg.TRAIN_CONTROL, { trainId = id, playerId = 9 })
      end
      local trains = {}
      for i = 1, 40 do trains[i] = { id = 99 + i, segment = 1, distance = 100000, speed = 10000, rearLeads = 0, accel = 0, age = 0 } end
      local read = reader(MP_Msg.TRAIN_STATES, { serverTime = 1000, trains = trains })
      r.states = cost(4000, function(i) local d = read(); d.serverTime = i * 200; MP_World:onMessage(MP_Msg.TRAIN_STATES, d) end)
      read = reader(MP_Msg.TRAIN_MOTION, { trainId = 100, time = 1, segment = 1, distance = 1000, speed = 10, accel = 0 })
      r.motion = cost(50000, function(i) local d = read(); d.time = i; MP_World:onMessage(MP_Msg.TRAIN_MOTION, d) end)
      local cars = {}
      for i = 1, 6 do cars[i] = { unlocked = 1, left = 7, right = 0 } end
      read = reader(MP_Msg.TRAIN_DOORS, { trainId = 100, seq = 0, segment = 1, distance = 1000, cars = cars })
      r.doors = cost(20000, function(i) local d = read(); d.seq = i % 65536; MP_World:onMessage(MP_Msg.TRAIN_DOORS, d) end)
      -- the puppets of 40 trains under way, one train in four another player's; the server's states 5 times a second
      MP_World.trains = {}
      for id = 100, 139 do
        MP_World:onReliableMessage(MP_Msg.TRAIN_SPAWN, { trainId = id, line = "U2", service = "x", composition = "C", length = 60,
          hidden = 0, load = 0, tripKey = "", tripDay = 0, stopIndex = 1, baseComposition = "", cars = "", course = 0 })
        if id % 4 == 0 then MP_World:onReliableMessage(MP_Msg.TRAIN_CONTROL, { trainId = id, playerId = 9 }) end
      end
      local t, frames = 0, 0
      local skipped, turn = {}, 0
      local function round()
        frames = frames + 1
        t = t + 1 / 60
        clock = clock + 1 / 60
        MP_Session.server.lastRecv = clock
        if frames % 12 == 1 then
          for i, s in ipairs(trains) do s.distance, s.speed, s.age = 100 + 200 * i + 10 * t, 10, 0 end
          MP_World:onMessage(MP_Msg.TRAIN_STATES, { serverTime = MP_Session:serverNow(), trains = trains })
        end
        MP_Puppets:updateNoPause(1 / 60)
        turn = turn % 34 + 1
        for id = 100, 139 do
          local p = MP_Puppets.puppets[id]
          if p ~= nil then
            local dt = (skipped[id] or 0) + 1 / 60
            if id < 106 or id - 105 == turn then p.composition:step(dt); dt = 0 end
            skipped[id] = dt
          end
        end
      end
      for i = 1, 600 do round() end
      r.frame = cost(1200, round)
      r.puppets, r.off = 0, 0
      for id, p in pairs(MP_Puppets.puppets) do
        r.puppets = r.puppets + 1
        r.off = math.max(r.off, math.abs(p.composition.x - MP_World.trains[id].distance))
      end
      return r
    end)()''')
    result = {k: out[k] for k in ("states", "motion", "doors", "puppets", "off", "frame")}

    A = avatars.client("B")
    if not jit:
        A.execute("jit.off(); jit.flush()")
    A.execute(TIMER + READ)
    A.execute("fails = nil; for id = 20, 60 do table.insert(MP_Session.players, { id = id, name = 'P' .. id }) end")
    out = A.eval(r'''(function()
      local r = {}
      local function report(i, id, state)
        local x = 300 + (id * 7) % 90 + 0.2 * math.sin(i / 10)
        return { id = id, seq = i % 65536, state = state, x = x, y = 5, z = 1, yaw = i % 360, speed = 1.4, trainId = 0, car = 0, segment = 0, distance = 0,
                 carX = 0, carY = 0, carZ = 0 }
      end
      sequence = 1
      local list = {}
      for id = 20, 35 do list[#list + 1] = report(1, id, 1) end
      local read = reader(MP_Msg.AVATARS, { avatars = list })
      r.avatars = cost(3000, function(i)
        clock = clock + 0.1
        local d = read()
        for _, a in ipairs(d.avatars) do sequence = sequence + 1; a.seq = sequence % 65536; a.x = a.x + 0.14 * (i % 10) end
        MP_Avatars:receive(d)
      end) / 16
      local n = 0
      for _ in pairs(MP_Avatars.remotes) do n = n + 1 end
      r.count = n
      local i = 0
      r.render = cost(3000, function()
        i = i + 1
        clock = clock + 1 / 60
        if i % 6 == 0 then
          sequence = sequence + 1
          for _, a in ipairs(list) do a.seq = sequence % 65536; a.x = a.x + 0.01 end
          MP_Avatars:receive({ avatars = list })
        end
        MP_Avatars:updateNoPause(1 / 60)
      end) / n
      r.shown = 0
      for _, m in pairs(MP_Avatars.remotes) do if m.actor ~= nil and not m.hidden then r.shown = r.shown + 1 end end
      return r
    end)()''')
    result.update({k: out[k] for k in ("avatars", "count", "shown", "render")})
    return result


def main():
    on, off = measure(True), measure(False)
    print(f"microseconds                                       JIT    without   ({on['puppets']:.0f} puppets, at most {on['off']:.1f} m off; {on['shown']:.0f} of {on['count']:.0f} avatars shown)")
    for key, name in (("states", "TRAIN_STATES of 40 trains, read and applied"), ("motion", "TRAIN_MOTION"), ("doors", "TRAIN_DOORS of 6 cars"),
                      ("avatars", "AVATARS, per avatar"), ("render", "an avatar, per frame"), ("frame", "40 puppets, 6 of them near, per frame")):
        print(f"{name:46} {on[key]:8.2f} {off[key]:8.2f}")


if __name__ == "__main__":
    main()
