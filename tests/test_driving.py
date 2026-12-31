"""Reckless driving, end to end: the mod's real Lua client code against the Rust server. A
player who drives from the cab at the rear is warned, collects offences, is removed and can't
join for a while; one who sits at the front isn't bothered. What counts as an offence is unit
tested in mp-server/src/world/traffic/driving.rs.

  cargo build                          (debug build is enough)
  pip install lupa
  python tests/test_driving.py [-v] [--release]
"""
import os
import shutil
import sys
import tempfile

import harness as H
from test_server import FILE_STUB, client

UDP_PORT = 47884
# any speed is fine: the wrong cab is quick to show at 40 m/s; the stand-in game has no timetables to compare
CONFIG = "speed_tolerance = 0\nkick_pause = 5\ncheck_map = false\n"


def main():
    check = H.check
    folder = tempfile.mkdtemp(prefix="mp_driving_")
    config = os.path.join(folder, "server.toml")
    with open(config, "w", encoding="utf-8") as f:
        f.write(CONFIG)
    server = H.Proc("server", [H.binary("mp-server"), "--config", config, "--port", str(UDP_PORT), "--ws-port", "0", "--data-dir",
                               H.DATA_DIR, "--map", "Berlin", "--date", "2026-12-16", "--time", "07:00"])

    def game(name):
        keys = os.path.join(folder, name)
        os.makedirs(keys)
        return client(name, UDP_PORT, before=(FILE_STUB, keys.replace("\\", "/")))

    try:
        check(H.wait(60, lambda: server.has("Commands: ")), "server up")
        check(server.has("Reckless driving (any speed is fine, red signals, wrong cab): removed at 3 offences in half an hour, "
                         "can join again after 5 min"), "the log has the rule")
        a, b = game("Anna"), game("Bert")
        clients = [a, b]

        def join(c):
            c.ex("MP_Session:join()")
            return H.run(clients, 8, lambda: c.ev("MP_Session.state") == "connected")

        for c in clients:
            check(join(c), "joined")
            c.ex('''MP_Session:setLoading(false)
              MP_Takeover.startDriving = function(self, p) MINE = p.trainId end
              tfp = { msgs = {}, showMessage = function(fp, t) table.insert(fp.msgs, t) end }
              tcab = { currentUser = "player", setCurrentUser = function(c, u) c.currentUser = u end }''')
        check(H.run(clients, 10, lambda: (b.ev("MP_World.trainCount") or 0) > 10), "trains arrive")

        def take_over(c):
            for _ in range(8):
                tid = c.ev("(function() for id, t in pairs(MP_World.trains) do if t.doors == 'open' and not t.hidden "
                           "and t.driverId == nil and t.segment ~= nil then return id end end end)()")
                if tid is not None:
                    c.ex(f"MINE = nil; tfp.msgs = {{}}; MP_Takeover:request({tid}, tfp, tcab)")
                    H.run(clients, 3, lambda: c.ev("MINE ~= nil or #tfp.msgs > 0"))
                    if c.ev("MINE ~= nil"):
                        return tid
                H.run(clients, 1)
            return None

        # what the mod sends of a train that goes the way the cars are counted from
        def sit(c, train, cab):
            c.ex(f'''local t = MP_World.trains[{train}]
              AT = {{ segment = t.segment, distance = t.distance }}
              local to = MP_Session.server.connection
              MP_Net:sendReliable(to, MP_Msg.PLAYER_DOORS, {{ trainId = {train}, seq = 1, segment = AT.segment, distance = AT.distance,
                cars = {{ {{ unlocked = 0, left = 0, right = 0 }} }} }})
              MP_Net:sendReliable(to, MP_Msg.PLAYER_VEHICLE, {{ trainId = {train}, level = 1,
                entries = {{ {{ car = 1, key = "cab", num = 1, text = "{cab}" }} }} }})''')

        def drive(c, train):
            c.ex(f'''if MP_Session.server ~= nil then MP_Net:send(MP_Session.server.connection, MP_Msg.PLAYER_TRAIN,
              {{ trainId = {train}, segment = AT.segment, distance = AT.distance, speed = 40, doors = 0,
                 time = MP_Session:serverNow(), accel = 0 }}) end''')

        good, bad = take_over(a), take_over(b)
        check(good is not None and bad is not None, f"Anna drives train {good}, Bert train {bad}")
        sit(a, good, "1:kF1")
        sit(b, bad, "4:kR1")

        def driving(until, seconds):
            def tick():
                drive(a, good)
                drive(b, bad)
                return until()
            return H.run(clients, seconds, tick)

        def told(c, text):
            return any(text in line for line in c.logs())

        print("== warned, then removed")
        check(driving(lambda: told(b, "You are driving from the wrong cab"), 8), "Bert is warned")
        check(not told(b, "Offence"), "that is no offence yet")
        check(driving(lambda: told(b, "Offence 1 of 3: you drove from the wrong cab"), 10), "goes on: the first offence")
        check(driving(lambda: told(b, "Offence 2 of 3"), 15), "the second")
        check(driving(lambda: server.has("Bert removed: "), 15), "the third: removed")
        H.run(clients, 1)
        reason = b.ev("MP_Session.lastStopReason") or ""
        check("Removed for reckless driving, last: you drove from the wrong cab" in reason and "5 min" in reason, f"told why and for how long ({reason})")
        check(b.ev("MP_Session.server") is None, "and off the server")
        check(H.run(clients, 3, lambda: a.ev(f"MP_World.trains[{bad}] == nil or MP_World.trains[{bad}].driverId == nil")), "the AI has the train")
        check(a.ev("MP_Session.state") == "connected" and not told(a, "wrong cab") and not server.has(f"Anna (train"), "Anna, at the front, isn't bothered")

        print("== can't come back at once")
        check(not join(b) or H.run(clients, 3, lambda: b.ev("MP_Session.server") is None), "Bert can't join")
        check("You are banned from this server for another" in (b.ev("MP_Session.lastStopReason") or ""), f"told why ({b.ev('MP_Session.lastStopReason')})")
        server.command("unban Bert")
        check(H.wait(3, lambda: server.has("Bert may join again"), clients), "the host can lift it")
        check(join(b) and not H.run(clients, 2, lambda: b.ev("MP_Session.server") is None), "Bert is back")
    finally:
        server.stop()
        shutil.rmtree(folder, ignore_errors=True)

    return H.result()


if __name__ == "__main__":
    sys.exit(main())
