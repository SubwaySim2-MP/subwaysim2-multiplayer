"""The server console's `takeback`, end to end: the mod's real Lua client code against the
Rust server. A player loses their train to the AI, stays on the server and may not take
one over for a while. The pause counts for the key the player's mod saves: it holds after
joining again and restarting the game. Its rules are unit tests in mp-server/src/moderation.rs.

  cargo build                          (debug build is enough)
  pip install lupa
  python tests/test_takeback.py [-v] [--release]
"""
import os
import shutil
import sys
import tempfile

import harness as H
from test_server import FILE_STUB, client

UDP_PORT = 47886
REFUSAL = "you may not take over a train for now, wait "


def main():
    check = H.check
    server = H.Proc("server", [H.binary("mp-server"), "--port", str(UDP_PORT), "--ws-port", "0", "--data-dir", H.DATA_DIR,
                               "--map", "Berlin", "--date", "2026-12-16", "--time", "07:00", "--timescale", "10"])
    dirs = []

    def game(name, folder=None):
        """A game with its settings folder; the folder of another one: that game started anew."""
        if folder is None:
            folder = tempfile.mkdtemp(prefix="mp_key_")
            dirs.append(folder)
        return client(name, UDP_PORT, before=(FILE_STUB, folder.replace("\\", "/")))

    def saved_key(folder):
        with open(os.path.join(folder, "MP_Key.lua"), encoding="utf-8") as f:
            return f.read()

    try:
        check(H.wait(60, lambda: server.has("Commands: ")) and server.has("takeback <train> [30m, 2h, 7d] [reason]"),
              "server up, the command is in the help")
        a, b = game("Anna"), game("Bert")
        clients = [a, b]

        def join(c):
            c.ex("MP_Session:join()")
            check(H.run(clients, 8, lambda: c.ev("MP_Session.state") == "connected"), f"{c.ev('MP_Config.PLAYER_NAME')} joined")
            c.ex('''MP_Session:setLoading(false)
              -- no map to drive on: only note the grant (update() would drop a `driving` without one)
              MP_Takeover.startDriving = function(self, p) MINE = { trainId = p.trainId } end
              function takenBack()     -- what the mod asks every frame while it drives
                MP_Takeover.driving = MINE
                local taken = MP_Takeover:takenBack()
                MP_Takeover.driving = nil
                return taken
              end
              tfp = { msgs = {}, showMessage = function(fp, t) table.insert(fp.msgs, t) end }
              tcab = { currentUser = "player", setCurrentUser = function(c, u) c.currentUser = u end }''')

        for c in clients:
            join(c)
        key = saved_key(dirs[1])
        check(len(key.split('"')[1]) == 32 and key != saved_key(dirs[0]), "each game saves a key of its own")
        check(H.run(clients, 10, lambda: (b.ev("MP_World.trainCount") or 0) > 10), "trains arrive")

        def standing_train():
            return b.ev("(function() for id, t in pairs(MP_World.trains) do "
                        "if t.doors == 'open' and not t.hidden and t.driverId == nil then return id end end end)()")

        def take_over(c, train):
            c.ex(f"MINE = nil; tfp.msgs = {{}}; MP_Takeover:request({train}, tfp, tcab)")
            H.run(clients, 3, lambda: c.ev("MINE ~= nil or #tfp.msgs > 0"))
            return c.ev("MINE ~= nil")

        def said(text):
            server_line = H.wait(3, lambda: server.has(text), clients)
            if not server_line:
                print("  server said: " + " | ".join(server.lines[-5:]))
            return server_line

        print("== success")
        train = None
        for _ in range(5):
            tid = standing_train()
            if tid is not None and take_over(b, tid):
                train = tid
                break
            H.run(clients, 2)
        check(train is not None, f"Bert drives train {train}")
        check(H.run(clients, 3, lambda: b.ev("takenBack()") is False and b.ev("MINE.confirmed")),
              "the server names Bert as its driver")
        server.command(f"takeback {train} blocks the line")
        check(said(f"Train {train} taken back from Bert, who can't take over a train for 10 min"), "the console says so")
        check(H.run(clients, 3, lambda: b.ev("takenBack()")), "Bert's mod sees that the train is gone")
        check(H.run(clients, 3, lambda: a.ev(f"MP_World.trains[{train}].driverId") is None), "Anna sees the AI has it")
        text = "The server has taken your train back: blocks the line. You can take over a train again in 10 min"
        check(H.run(clients, 3, lambda: any(text in l for l in b.logs())), "Bert is told why and for how long")
        check(b.ev("MP_Session.state") == "connected", "and stays on the server")

        print("== pause")
        other = standing_train()
        check(other is not None and not take_over(b, other), f"Bert may not take over train {other}")
        reason = b.ev("tfp.msgs[1]") or ""
        check(REFUSAL in reason and "held up" not in reason, f"refused with its own text ({reason})")
        check(take_over(a, other), "Anna, another player, may")
        # without a reason, with a duration
        server.command(f"takeback {other} 2h")
        check(said(f"Train {other} taken back from Anna, who can't take over a train for 2 h"), "a duration, as with ban")
        text = "The server has taken your train back. You can take over a train again in 2 h"
        check(H.run(clients, 3, lambda: any(text in l for l in a.logs())), "no reason, no colon")

        print("== the pause stays with the player")
        def refused(c, what):
            tid = standing_train()
            ok = tid is not None and not take_over(c, tid) and REFUSAL in (c.ev("tfp.msgs[1]") or "")
            check(ok, f"{what} ({c.ev('tfp.msgs[1]')})")

        def leave(c):
            c.ex("MP_Session:stop('test')")
            check(H.wait(5, lambda: server.count("Bert left.") > left, clients), "Bert left")

        left = server.count("Bert left.")
        leave(b)
        join(b)
        refused(b, "refused after joining again")
        left = server.count("Bert left.")
        leave(b)
        clients.remove(b)
        b = game("Bert", dirs[1])      # the same PC, the game started anew
        b.ex("MP_Session.playerName = 'Someone else'")
        clients.append(b)
        join(b)
        check(said("Someone else joined"), "back under another name")
        refused(b, "refused after restarting the game and changing the name")
        check(saved_key(dirs[1]) == key, "the key stayed")
        # another player behind the same address (and with the same name)
        c = game("Bert")
        clients.append(c)
        join(c)
        H.run(clients, 3, lambda: (c.ev("MP_World.trainCount") or 0) > 10)
        tid = standing_train()
        check(tid is not None and take_over(c, tid), "another PC with the same name may")

        print("== no way around the key")
        old = game("Olga")
        old.ex("MP_Config.MOD_VERSION = '0.9.34'; MP_Session:join()")
        H.run(clients + [old], 8, lambda: old.ev("MP_Session.role") is None)
        check("is too old" in (old.ev("MP_Session.lastStopReason") or ""), "a mod from before the key can't join")
        keyless = game("Nokey")
        keyless.ex("MP_Session.playerKey = function() return nil end")
        clients.append(keyless)
        join(keyless)
        H.run(clients, 3, lambda: (keyless.ev("MP_World.trainCount") or 0) > 10)
        tid = standing_train()
        check(tid is not None and not take_over(keyless, tid) and "sent no player key" in (keyless.ev("tfp.msgs[1]") or ""),
              "without a key no take-over")

        print("== ban by the key")
        def tags(name):
            return {l.rsplit("#", 1)[1].strip() for l in server.lines if f"{name} is player #" in l}

        check(len(tags("Someone else")) == 1 and tags("Someone else") <= tags("Bert"), "the log shows it is the same player")
        server.command("ban Anna 1h griefing")
        check(H.run(clients, 5, lambda: a.ev("MP_Session.role") is None), "Anna is banned, though her address is local")
        a.ex("MP_Session.playerName = 'Annabel'; MP_Session:join()")
        H.run(clients, 8, lambda: said("Annabel joined") and a.ev("MP_Session.role") is None)
        check("You are banned" in (a.ev("MP_Session.lastStopReason") or "") and a.ev("MP_Session.role") is None,
              "a new name doesn't help")
        check(c.ev("MP_Session.state") == "connected", "the others at that address stay")
        server.command("unban Anna")
        check(said("Anna may join again"), "unban by name")
        a.ex("MP_Session:join()")
        check(H.run(clients, 10, lambda: a.ev("MP_Session.state") == "connected"), "and she is back")

        print("== nothing to take")
        unknown = 65000
        server.command(f"takeback {unknown}")
        check(said(f"No train {unknown} on the map (see trains)"), "unknown train")
        server.command(f"takeback {train}")
        check(said(f"Nobody drives train {train}, the AI has it already"), "AI train")
        server.command("takeback Bert")
        check(said("takeback <train id> [30m, 2h, 7d] [reason] (see trains)"), "not a train id")
    finally:
        server.stop()
        for folder in dirs:
            shutil.rmtree(folder, ignore_errors=True)

    return H.result()


if __name__ == "__main__":
    sys.exit(main())
