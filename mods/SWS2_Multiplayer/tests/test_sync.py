"""How exactly does a player's train run on the other players' screens?

A driver's train (accelerating, coasting, braking hard, stopping, setting off again) is
reported as MP_Takeover does, passed on as the server does (TRAIN_MOTION at once,
TRAIN_STATES 5 times a second) over a network with delay, jitter and loss, and shown by the
real client code (MP_Session's clock, MP_World, MP_Puppets) on test_puppets.py's track. The
puppet is compared with where the driver's train is at the same moment. The observer's clock
starts at another time than the server's: it has to find it out by its pings.

  pip install lupa
  python tests/test_sync.py
"""
import heapq
import os
import random
import sys

from lupa import luajit21 as lj

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import test_puppets as base  # noqa: E402
from codec import load_patches

fails = []
DT = 1 / 60


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def client():
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(base.STUBS)
    # the real store and clock instead of the stubs
    for script in ("MP_Texts", "MP_Dlc", "MP_Config", "MP_Protocol", "MP_Doors", "MP_World", "MP_Session", "MP_Identity", "MP_Puppets", "MP_Vehicle"):
        with open(os.path.join(base.LUA_DIR, script + ".lua"), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
    L.execute('''MP_Texts.install(); MP_World:reset()
      MP_Net.setPing = function() end
      TRACK = 100000
      MP_Session.role, MP_Session.state = "client", "connected"
      MP_Session.server = { playerId = 3, connection = 1, lastRecv = 0, rtt = 0 }
      MP_Session.pings, MP_Session.pingSeq, MP_Session.pingTimer = {}, 0, 0
      pingsOut = {}
      function MP_Net:send(conn, t, data) if t == MP_Msg.PING then table.insert(pingsOut, data) end end
      MP_World:onReliableMessage(MP_Msg.TRAIN_SPAWN, { trainId = 5, line = "U2", service = "x", composition = "C", length = 60,
        hidden = 0, load = 0, tripKey = "", tripDay = 0, stopIndex = 1, baseComposition = "", cars = "", course = 0 })
      MP_World:onReliableMessage(MP_Msg.TRAIN_CONTROL, { trainId = 5, playerId = 9 })
      function pong(seq, clientTime, serverTime)
        MP_Session:onMessage(1, MP_Msg.PONG, { seq = seq, clientTime = clientTime, serverTime = serverTime })
      end
      function states(serverTime, d, v, a, age)
        MP_Session:onMessage(1, MP_Msg.TRAIN_STATES, { serverTime = serverTime, trains = { { id = 5, segment = 1, distance = d, speed = v, accel = a, age = age, rearLeads = 0 } } })
      end
      function motion(time, d, v, a)
        MP_Session:onMessage(1, MP_Msg.TRAIN_MOTION, { trainId = 5, time = time, segment = 1, distance = d, speed = v, accel = a })
      end
      -- puppetDt: 0 in a frame the game leaves the train out (one without bodies)
      function frame(dt, puppetDt)
        MP_Session:update(dt)
        MP_Puppets:updateNoPause(dt)
        local p = puppet()
        if p ~= nil then
          if puppetDt > 0 then p:step(puppetDt) end
          return p.x, p.currentSpeed
        end
      end''')
    return L


def wanted_accel(t, v):
    """The driver's hand on the lever: a 60 s cycle."""
    c = t % 60
    if c < 14:
        return 1.1
    if c < 22:
        return -0.05
    if c < 26:
        return 0.6
    if c < 34:
        return -0.05
    if c < 36:
        return -0.6
    return -1.25 if v > 0 else 0.0


def run(delay, jitter, loss, seconds=130, near=True, seed=1, far=False):
    """(errors in m of every frame after the first 5 s, the puppet's accelerations)

    far: the server sends the train once a second and when it starts or stops (world/states.rs),
    and the game moves it every 40th frame only."""
    rng = random.Random(seed)
    L = client()
    g = L.globals()
    offset = 4321.7          # the observer's clock runs ahead of the server's
    g.clock = offset
    L.execute("MP_Session.server.lastRecv = clock")
    queue, n = [], 0

    def post(at, what, *args):
        nonlocal n
        if rng.random() < loss:
            return
        n += 1
        heapq.heappush(queue, (at + delay + rng.random() * jitter, n, what, args))

    x, v, a = 200.0, 0.0, 0.0
    last_report, last_v, sent_a = -1.0, 0.0, 0.0
    motion = None
    next_state = 0.2
    stood, frames = True, 0
    errors, accels, speeds = [], [], []
    driver_clock = 0.004     # s the driver is wrong about the server's clock
    t = 0.0
    while t < seconds:
        t += DT
        a += max(-1.5 * DT, min(1.5 * DT, wanted_accel(t, v) - a))      # brakes and motors take their time
        nv = max(v + a * DT, 0.0)
        x += (v + nv) / 2 * DT
        v = nv
        if t - last_report >= (0.05 if v > 0.01 else 0.1) - 1e-6 or (v > 0.01) != (last_v > 0.01):
            raw = (v - last_v) / (t - last_report) if last_report > 0 and v > 0 else 0.0
            sent_a = (max(-4, min(4, raw)) + sent_a) / 2 if v > 0 else 0.0
            last_report, last_v = t, v
            post(t, "report", int((t + driver_clock) * 1000), x, v, sent_a)
        while queue and queue[0][0] <= t:
            at, _, what, args = heapq.heappop(queue)
            if what == "report":             # at the server: passed on at once
                time, d, sv, sa = args
                time = min(time, int(at * 1000))
                if motion is None or time >= motion[0]:
                    motion = (time, d, sv, sa)
                    if near:
                        post(at, "motion", *motion)
            elif what == "ping":
                post(at, "pong", args[0], args[1], int(at * 1000))
            else:
                g.clock = t + offset
                g[what](*args)
        news = far and motion is not None and (motion[2] < 0.05) != stood
        if motion is not None and (t >= next_state or news):
            stood = motion[2] < 0.05
            if t >= next_state:
                next_state += 1.0 if far else 0.2
            now = int(t * 1000)
            post(t, "states", now, motion[1], motion[2], motion[3], now - motion[0])
        g.clock = t + offset
        frames += 1
        shown = g.frame(DT, DT if not far else 40 * DT if frames % 40 == 0 else 0)
        for p in L.eval("(function() local o = pingsOut; pingsOut = {}; return o end)()").values():
            post(t, "ping", p.seq, p.clientTime)
        if shown is not None and t > 5:
            errors.append(shown[0] - x)
            speeds.append(shown[1])
            if len(speeds) > 12:             # over 0.2 s: single frames differ by less than a millimetre
                accels.append((speeds[-1] - speeds[-13]) / (12 * DT))
    respawned = L.eval("MP_Puppets.stats.respawned")
    clock_error = (L.eval("MP_Session:serverNow()") / 1000 - t) * 1000
    return errors, accels, respawned, clock_error


def names():
    """The service a train runs, in the player list and the server info, also after its next trip began."""
    L = client()
    L.execute('''
      SSB_BaseScenario, SSB_ScenarioSandboxMode = {}, {}
      for _, tt in ipairs(timetableList) do tt.line = "U2" end
      timetableList[3].line = "U1"
      SSB_FreePlayController.getServiceName = function(tt) return tt.line .. " (" .. tt.id .. ")" end''')
    for script in ("MP_Takeover", "MP_GameMode"):
        with open(os.path.join(base.LUA_DIR, script + ".lua"), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
    L.execute('''
      MP_Session.players = { { id = 3, name = "Ann", rtt = 20 }, { id = 9, name = "Bob", rtt = 30 } }
      MP_Session.server.serverName = "Test"
      DAY = math.floor(os.time({ year = 2026, month = 12, day = 16, hour = 12 }) / 86400)
      function trip(key, doors) MP_World:onReliableMessage(MP_Msg.TRAIN_STOP, { trainId = 5, load = 0, doors = doors or 1, tripKey = key, tripDay = DAY, stopIndex = 1 }) end
      function service() return MP_World.trains[5].service end
      function bob() return MP_GameMode.getPlayerListText():match("Bob[^\\n]*") end
      MP_World:onReliableMessage(MP_Msg.TRAIN_REMOVE, { trainId = 5 })
      MP_World:onReliableMessage(MP_Msg.TRAIN_SPAWN, { trainId = 5, line = "U2", service = "U2 07:30 Zo->MB", composition = "C", length = 60,
        hidden = 0, load = 0, tripKey = "Zo:0450_MB:0470", tripDay = DAY, stopIndex = 1, baseComposition = "", cars = "", course = 0 })
      MP_World:onReliableMessage(MP_Msg.TRAIN_CONTROL, { trainId = 5, playerId = 9 })''')
    print("== the name of a player's service")
    check(L.eval("bob()") == "Bob, 30 ms: drives U2 (26-12-16_Zo:0450_MB:0470)", "the player list has the sandbox's name of the service")
    L.execute('trip("Zo:0450_MB:0470")')
    check(L.eval("service()") == "U2 07:30 Zo->MB", "another stop of the same trip: the server's name stays")
    L.execute('trip("MB:0480_Zo:0500")')
    check(L.eval("bob()") == "Bob, 30 ms: drives U1 (26-12-16_MB:0480_Zo:0500)", "the next trip: the player list has its name")
    check(L.eval("service()") == "U1 08:00 MB->Zo", "so has the log, with the new line")
    L.execute('trip("S_BO:1451_CS_BT:1466_SR")')
    check(L.eval("bob()") == "Bob, 30 ms: drives U1 00:11 S_BO->CS_BT", "a trip without a timetable here: named after its id")
    L.execute('MP_World:onReliableMessage(MP_Msg.TRAIN_CONTROL, { trainId = 5, playerId = 3 }); '
              'MP_Takeover.driving = { trainId = 5, composition = { timetable = timetableList[2] } }')
    check("You: player 3, driving U2 (26-12-16_Zo:0450_MB:0470)" in L.eval("MP_GameMode.getServerInfoText()"),
          "one's own train: the service in the cab, in the server info")


def main():
    names()
    print("== a player's train on other screens")
    cases = [
        # ms one way, jitter, loss, near; allowed error: typical (95 %), worst
        ("LAN", 0.002, 0.002, 0.0, True, 0.15, 0.4),
        ("internet, 25 ms", 0.025, 0.010, 0.01, True, 0.25, 0.6),
        ("far, 80 ms, 3 % lost", 0.080, 0.030, 0.03, True, 0.5, 1.2),
        ("internet, not near", 0.025, 0.010, 0.01, False, 0.4, 1.2),
    ]
    for name, delay, jitter, loss, near, typical, worst in cases:
        errors, accels, respawned, clock_error = run(delay, jitter, loss, near=near)
        e = sorted(abs(x) for x in errors)
        p95, top = e[int(len(e) * 0.95)], e[-1]
        rough = sorted(abs(a) for a in accels)[-1]
        print(f"   {name}: mean {sum(e) / len(e):.2f} m, 95 % within {p95:.2f} m, worst {top:.2f} m; "
              f"puppet accelerates {rough:.1f} m/s2 at most; clock off by {clock_error:.1f} ms")
        check(p95 < typical and top < worst and respawned == 0, f"{name}: within {typical} m, never off by more than {worst} m")
        check(rough <= 2.0, f"{name}: runs smoothly")
        check(abs(clock_error) < 1000 * jitter + 12, f"{name}: the server's clock is known")
    print("== a player's train far away: a state a second, and the game moves it every 40th frame")
    errors, _, respawned, _ = run(0.025, 0.010, 0.01, near=False, far=True)
    e = sorted(abs(x) for x in errors)
    print(f"   mean {sum(e) / len(e):.1f} m, worst {e[-1]:.1f} m")
    check(respawned == 0 and e[-1] < 25, "it follows, without being set down anew")
    if fails:
        print(f"\nRESULT: {len(fails)} FAILED: {fails}")
        sys.exit(1)
    print("\nRESULT: ALL PASS")


if __name__ == "__main__":
    main()
