"""What one player can cost the others, end to end: the mod's real Lua client code against the
Rust server. A driver whose doors change all the time reaches the others at a bearable rate, and
the last state arrives; who never confirms what the server sends is removed, while a game that
stands still as it loads the map stays. Takes about a minute.

  cargo build                          (debug build is enough)
  pip install lupa
  python tests/test_limits.py [-v] [--release]
"""
import os
import shutil
import sys
import tempfile

import harness as H
from test_server import FILE_STUB, client

UDP_PORT = 47882


def main():
    check = H.check
    folder = tempfile.mkdtemp(prefix="mp_limits_")
    config = os.path.join(folder, "server.toml")
    with open(config, "w", encoding="utf-8") as f:
        f.write("check_map = false\n")      # the stand-in game has no timetables to compare
    server = H.Proc("server", [H.binary("mp-server"), "--config", config, "--port", str(UDP_PORT), "--ws-port", "0", "--data-dir",
                               H.DATA_DIR, "--map", "Berlin", "--date", "2026-12-16", "--time", "07:00"])
    try:
        check(H.wait(60, lambda: server.has("Commands: ")), "server up")
        clients = []
        for name in ("Anna", "Bert", "Carl", "Dora"):
            keys = os.path.join(folder, name)
            os.makedirs(keys)
            clients.append(client(name, UDP_PORT, before=(FILE_STUB, keys.replace("\\", "/"))))
        a, b, c, d = clients
        for x in clients:
            x.ex("MP_Session:join()")
            check(H.run(clients, 15, lambda: x.ev("MP_Session.state") == "connected"), f"{x.ev('MP_Config.PLAYER_NAME')} joined")
        for x in (a, b, c):
            x.ex('''MP_Session:setLoading(false)
              MP_Takeover.startDriving = function(self, p) MINE = p.trainId end
              tfp = { msgs = {}, showMessage = function(fp, t) table.insert(fp.msgs, t) end }
              tcab = { currentUser = "player", setCurrentUser = function(c, u) c.currentUser = u end }''')
        check(H.run(clients, 10, lambda: (b.ev("MP_World.trainCount") or 0) > 10), "trains arrive")

        # Dora's game stands still while it loads the map; Carl's goes on, but confirms nothing
        d.ex("MP_Session:setLoading(true)")
        H.run(clients, 1)
        d.frozen = True
        c.ex('''local send = MP_Net.send
          function MP_Net:send(connection, t, data) if t ~= MP_Msg.ACK then return send(self, connection, t, data) end; return true end''')

        train = None
        for _ in range(8):
            train = b.ev("(function() for id, t in pairs(MP_World.trains) do if t.doors == 'open' and not t.hidden "
                         "and t.driverId == nil and t.segment ~= nil then return id end end end)()")
            if train is not None:
                b.ex(f"MINE = nil; tfp.msgs = {{}}; MP_Takeover:request({train}, tfp, tcab)")
                H.run(clients, 3, lambda: b.ev("MINE ~= nil or #tfp.msgs > 0"))
                if b.ev("MINE ~= nil"):
                    break
            H.run(clients, 1)
        check(b.ev("MINE ~= nil"), f"Bert drives train {train}")

        print("== doors that change all the time")
        a.ex(f'''DOORS, LAST = 0, nil
          local receive = MP_Net.handler.onReliableMessage
          local other = MP_Net.handler.onMessage
          local function look(t, data)
            if t == MP_Msg.TRAIN_DOORS and data.trainId == {train} then DOORS = DOORS + 1; LAST = data.cars[1].right end
          end
          MP_Net.handler.onReliableMessage = function(self, con, t, data) look(t, data); return receive(self, con, t, data) end
          MP_Net.handler.onMessage = function(self, con, t, data) look(t, data); return other(self, con, t, data) end''')
        b.ex(f'''SEQ = 0
          function flood()
            for i = 1, 5 do
              SEQ = SEQ + 1
              MP_Net:sendReliable(MP_Session.server.connection, MP_Msg.PLAYER_DOORS, {{ trainId = {train}, seq = SEQ, segment = 1,
                distance = 0, cars = {{ {{ unlocked = 2, left = 0, right = SEQ }} }} }})
            end
          end''')

        def flooding():
            b.ex("flood()")
            return False

        H.run(clients, 8, flooding)
        H.run(clients, 4)
        sent, got = b.ev("SEQ"), a.ev("DOORS")
        check(sent > 500 and 50 <= got <= 130, f"Bert sent {sent}, Anna got {got}")
        check(a.ev("LAST") == sent, "the last state arrived")
        check(b.ev("MP_Session.state") == "connected", "Bert stays")

        print("== who confirms nothing")
        check(H.run(clients, 40, lambda: server.has("Carl removed: ")), "Carl is removed")
        H.run(clients, 1)
        check("doesn't confirm" in (c.ev("MP_Session.lastStopReason") or ""), f"told why ({c.ev('MP_Session.lastStopReason')})")
        H.run(clients, 5)
        d.frozen = False
        d.ex("MP_Session:setLoading(false)")
        H.run(clients, 5)
        check(d.ev("MP_Session.state") == "connected" and not server.has("Dora removed"), "Dora, whose game stood still, is there")
        check(a.ev("MP_Session.state") == "connected" and b.ev("MP_Session.state") == "connected", "Anna and Bert too")
        check(server.count(" removed: ") == 1, "nobody else is removed")
    finally:
        server.stop()
        shutil.rmtree(folder, ignore_errors=True)

    return H.result()


if __name__ == "__main__":
    sys.exit(main())
