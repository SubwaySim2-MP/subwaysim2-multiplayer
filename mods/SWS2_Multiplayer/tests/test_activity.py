"""Test of Lua/MP_Activity.lua with stand-ins for the game: what counts as input, and how
often the server hears of it.

  pip install lupa
  python tests/test_activity.py
"""
import os
import sys

from lupa import luajit21 as lj

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_DIR = os.path.join(os.path.dirname(HERE), "Lua")

STUBS = r'''
NOW, SENT, LOGS, AXES, KEYS, MOUSE, THROTTLE = 0, 0, {}, {}, "", nil, 0
MP_Net = { now = function() return NOW end, log = function(fmt, ...) table.insert(LOGS, string.format(fmt, ...)) end }
MP_Gate = { addListener = function() end }
MP_Session = { state = "connected", sendActive = function() SENT = SENT + 1 end }
Input = { getAllPressedKeys = function() return KEYS end, getAxis = function(name) return AXES[name] or 0 end,
  getMousePosition = function() return MOUSE end }
g_inputMapper = { getAxis = function(self, name) return THROTTLE, false, false end }
-- plays for some seconds: how many reports?
function play(seconds)
  local before = SENT
  for _ = 1, seconds * 10 do NOW = NOW + 0.1; MP_Activity:updateNoPause(0.1) end
  return SENT - before
end
'''

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text)
    if not cond:
        fails.append(text)


def main():
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(STUBS)
    with open(os.path.join(LUA_DIR, "MP_Activity.lua"), encoding="utf-8") as f:
        L.execute(f.read())
    ev, ex = L.eval, L.execute

    check(ev("play(60)") == 0, "nobody there: no report")
    for what, code in [("a key", 'KEYS = "W"'), ("the key let go", 'KEYS = ""'), ("the mouse", "AXES.MouseX = 0.3"),
                       ("the mouse wheel", "AXES.MouseWheel = 1"), ("a stick", "AXES.Gamepad_RightX = 0.6"),
                       ("a hardware throttle", "THROTTLE = 0.4")]:
        ex(code)
        check(ev("play(0.2)") == 1, f"{what}: reported at once")
        ex("AXES.MouseX, AXES.MouseWheel = 0, 0")
        check(ev("play(60)") == 0, f"{what}: nothing more afterwards")
    ex("MOUSE = { x = 5, y = 5 }")
    check(ev("play(1)") == 0, "a menu opens: the pointer is just there")
    ex("MOUSE = { x = 5, y = 9 }")
    check(ev("play(60)") == 1, "the pointer moves")
    ex('KEYS = "Gamepad_LeftX Gamepad_Right2D Gamepad_LeftTriggerAxis MouseX"')
    check(ev("play(60)") == 0, "axes listed with the keys don't count as keys")
    ex('KEYS = "JoystickButton4"')
    check(ev("play(600)") == 1, "a switch that stays on counts once")
    ex("AXES.MouseX = 1")
    check(5 <= ev("play(100)") <= 6, "steady input: a report every 20 s")

    ex('MP_Session.loading = true')
    check(ev("play(60)") == 0, "none while the map loads")
    ex('MP_Session.loading = false; MP_Session.state = "joining"')
    check(ev("play(60)") == 0, "none without a server")
    ex('MP_Session.state = "connected"; AXES.MouseX = 0; Input.getAllPressedKeys = nil')
    check(ev("play(60)") >= 3 and ev("#LOGS") == 1, "input can't be read: counts as there, logged once")

    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
