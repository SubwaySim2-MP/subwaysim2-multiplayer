"""The mod stays inactive unless the MP launcher started the game (Lua MP_Gate.lua): no
listeners, no debug keys, no socket. Each case loads MP_Config and MP_Gate into a fresh
LuaJIT state, like the game's Lua VM that restarts with every map, with stand-ins for
File (the files in My Games), the menu and EventManager.

  pip install lupa

  python tests/test_gate.py
"""
import os
import sys
import time
from codec import load_patches

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_DIR = os.path.join(os.path.dirname(HERE), "Lua")

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


LUA_STUBS = r'''
files = {}                                       -- My Games: name -> table
File = { loadSettings = function(name) return files[name] end,
         saveSettings = function(name, text) files[name] = loadstring(text)() end }
registered = {}                                  -- what the game got
EventManager = { addModListener = function(t) table.insert(registered, t) end }
logs = {}
function printf(fmt, ...) table.insert(logs, string.format(fmt, ...)) end
g_scenario = nil
g_GUI = { activeScreen = {} }                    -- the main menu is shown
-- a module of the mod, registered like the real ones
Listener = { name = "listener" }
'''


def load(lj, files=None, forced=False):
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(LUA_STUBS)
    for name, text in (files or {}).items():
        L.execute(f"files[{name!r}] = {text}")
    if forced:
        L.execute("MP_Gate = { forced = true }")
    for script in ("MP_Config.lua", "MP_Gate.lua"):
        with open(os.path.join(LUA_DIR, script), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
    L.execute("MP_Gate.addListener(Listener)")
    return L


def has(L, name):
    return bool(L.eval(f"(function() for _, t in ipairs(registered) do if t == {name} then return true end end return false end)()"))


def launch(age=0, mode="join", id="abc"):
    return f'{{ mode = "{mode}", id = "{id}", port = 47830, name = "P", time = {int(time.time()) - age} }}'


def menu_frames(L, seconds, dt=0.5):
    for _ in range(int(seconds / dt)):
        for t in list(L.eval("registered").values()):
            if t.updateNoPause:
                t.updateNoPause(t, dt)


def lua_part():
    try:
        import lupa.luajit21 as lj
    except ImportError:
        try:
            import lupa as lj
        except ImportError:
            print("SKIP: lupa not installed")
            return

    print("== started without the launcher")
    L = load(lj)
    check(not L.eval("MP_Gate.active") and not has(L, "Listener") and has(L, "MP_Gate"),
          "inactive: only the gate's own menu check is registered")
    check(L.eval("MP_Config.DEBUG_KEYS") is False, "debug keys off")
    check(L.eval("#logs") == 0, "nothing in the log")
    menu_frames(L, 6)
    check(not L.eval("MP_Gate.active"), "stays inactive in the menu without a join request")

    print("== started by the launcher")
    L = load(lj, {"MP_Launch": launch(age=30)})
    check(L.eval("MP_Gate.active") and L.eval("MP_Gate.reason") == "started by the MP launcher" and has(L, "Listener"),
          "a fresh join request: active, the mod's listeners registered")
    check(not has(L, "MP_Gate") and L.eval("MP_Config.DEBUG_KEYS") is False, "no menu check, debug keys still off")
    L = load(lj, {"MP_Launch": launch(age=30), "MP_State": '{ launchDone = "abc" }'})
    check(L.eval("MP_Gate.active"), "a used but fresh request (the VM after a map): still active")

    print("== left-over requests")
    L = load(lj, {"MP_Launch": launch(age=3600)})
    check(not L.eval("MP_Gate.active"), "a request an hour old (crashed launcher): inactive")
    L = load(lj, {"MP_Launch": '{ mode = "join", id = "abc", port = 47830 }'})
    check(not L.eval("MP_Gate.active"), "a request without a time: inactive")
    L = load(lj, {"MP_Launch": launch(mode="none")})
    check(not L.eval("MP_Gate.active"), "mode none (launcher stopped): inactive")
    L = load(lj, {"MP_Launch": launch(mode="export")})
    check(not L.eval("MP_Gate.active"), "mode export (the export mod's request): inactive")

    print("== Play while the game runs")
    L = load(lj, {"MP_Launch": launch(age=3600, id="old")})
    L.execute(f'files["MP_Launch"] = {launch(id="new")}')
    L.execute("g_scenario = {}")
    menu_frames(L, 6)
    check(not L.eval("MP_Gate.active"), "not while a scenario runs")
    L.execute("g_scenario = nil; g_GUI.activeScreen = nil")
    menu_frames(L, 6)
    check(not L.eval("MP_Gate.active"), "not during the intro")
    L.execute("g_GUI.activeScreen = {}")
    menu_frames(L, 3)
    check(L.eval("MP_Gate.active") and has(L, "Listener"), "in the main menu: wakes up, listeners registered")
    check(any("active" in v for v in L.eval("logs").values()), "and says so in the log")
    L.execute("Late = {}; MP_Gate.addListener(Late)")
    check(has(L, "Late"), "a listener added after waking up is registered at once")
    L = load(lj, {"MP_Launch": launch(age=3600, id="old")})
    L.execute(f'files["MP_Launch"] = {launch(id="used")}; files["MP_State"] = {{ launchDone = "used" }}')
    menu_frames(L, 6)
    check(not L.eval("MP_Gate.active"), "a request the session already used does not wake it")

    print("== reconnect (pause menu)")
    L = load(lj)
    L.execute('MP_Gate.setLaunchDone("abc")')
    check(L.eval('MP_Gate.writeReconnect(47831, "Anna")') is True and L.eval("files.MP_State.reconnect.port") == 47831
          and L.eval("files.MP_State.reconnect.name") == "Anna" and abs(L.eval("files.MP_State.reconnect.time") - time.time()) < 5,
          "the marker holds the launcher's port, the name and the time")
    check(L.eval("files.MP_State.launchDone") == "abc", "in the game's state file, next to the used join request")
    marker = "{ launchDone = \"abc\", reconnect = { time = %d, port = 47831, name = \"Anna\" } }"
    L = load(lj, {"MP_State": marker % (int(time.time()) - 10)})
    check(L.eval("MP_Gate.active") and L.eval("MP_Gate.reason") == "reconnecting to the server" and has(L, "Listener"),
          "the VM after leaving the scenario: active on a fresh marker")
    L.execute("MP_Gate.writeReconnect(nil)")
    check(L.eval("MP_Gate.freshReconnect()") is None and L.eval("MP_Gate.launchDoneId()") == "abc",
          "used once: cleared, the used join request kept")
    L = load(lj, {"MP_State": marker % (int(time.time()) - 600)})
    check(not L.eval("MP_Gate.active"), "an old marker does not wake the mod")
    L = load(lj, {"MP_State": "{ reconnect = { time = 0 } }"})
    check(not L.eval("MP_Gate.active"), "a cleared marker does not wake the mod")

    print("== the mod's texts")
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    with open(os.path.join(LUA_DIR, "MP_Texts.lua"), encoding="utf-8") as f:
        L.execute(f.read())
    en, de = dict(L.eval("MP_Texts.en").items()), dict(L.eval("MP_Texts.de").items())
    check(set(en) == set(de), f"German has every English text ({sorted(set(en) ^ set(de))})")
    check(all(en[k].count("%") == de.get(k, "").count("%") for k in en), "same placeholders in both languages")
    check(L.eval('MP_Texts.get("$MP_Takeover_Denied", "full")') == "The server refused: full",
          "without the game's text system: English")
    L.execute('added = {}; g_l10n = { addText = function(self, lang, k, t) added[#added + 1] = lang end, '
              'get = function(self, t) return "<" .. t .. ">" end }; MP_Texts.install(); MP_Texts.install()')
    check(L.eval("#added") == len(en) + len(de) and L.eval('MP_Texts.get("$MP_Menu_Players")') == "<$MP_Menu_Players>",
          "installed once into the game's text system, then read from it")

    print("== the mod's settings")
    for script in ("Config", "Texts", "Settings"):
        with open(os.path.join(LUA_DIR, f"MP_{script}.lua"), encoding="utf-8") as f:
            L.execute("EventManager = { addModListener = function() end }\n" + f.read())
    texts = [f"ui_Settings_system_{n}" for n in (L.eval("MP_Settings.GROUP"), L.eval("MP_Settings.GAME_GROUP"))]
    for entry in L.eval("MP_Settings.LIST").values():
        texts += [f"ui_Settings_system_{entry.name}_{part}" for part in ("title", "desc")]
        check(entry.default in [v.value for v in entry["values"].values()] and L.eval(f"MP_Settings.get('{entry.name}')") == entry.default,
              f"{entry.name}: its default is one of its values, and counts without the game's settings")
    check(all(t in en for t in texts), f"each has its texts ({[t for t in texts if t not in en]})")

    print("== developers and tests")
    L = load(lj, {"MP_Dev": "{ debugKeys = true }"})
    check(L.eval("MP_Gate.active") and L.eval("MP_Config.DEBUG_KEYS") is True and has(L, "Listener"),
          "MP_Dev.lua: active with debug keys")
    L = load(lj, {"MP_Dev": "{ debugKeys = false }"})
    check(L.eval("MP_Gate.active") and L.eval("MP_Config.DEBUG_KEYS") is False, "MP_Dev.lua with debugKeys = false: keys off")
    L = load(lj, forced=True)
    check(L.eval("MP_Gate.active") and L.eval("MP_Gate.reason") == "forced", "forced by a test")
    L = lj.LuaRuntime(unpack_returned_tuples=True)
    L.execute(LUA_STUBS + "File = nil")
    for script in ("MP_Config.lua", "MP_Gate.lua"):
        with open(os.path.join(LUA_DIR, script), encoding="utf-8") as f:
            L.execute(f.read())
    load_patches(L)
    check(not L.eval("MP_Gate.active"), "no File module: inactive, no error")


if __name__ == "__main__":
    lua_part()
    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    sys.exit(1 if fails else 0)
