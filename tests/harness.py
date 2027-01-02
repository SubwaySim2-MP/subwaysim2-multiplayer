"""Harness for the end-to-end tests: game clients made of the mod's real Lua code, each in a
LuaJIT state (via `lupa`) whose `Network` module is a byte-exact stand-in with real UDP
sockets (random local port, length prefix, little endian, 0-terminated strings, broadcast
to the given port), and the Rust binaries as child processes.

  pip install lupa
"""
import os
import re
import random
import socket
import subprocess
import sys
import threading
import time

from lupa import luajit21 as lj

from paths import DATA_DIR, LUA_DIR, ROOT  # noqa: E402  (also puts the codec on sys.path)
from codec import Reader, WireError, Writer, frame, unframe

RUST_DIR = ROOT
PROFILE = "release" if "--release" in sys.argv else "debug"
EXE = ".exe" if os.name == "nt" else ""

SCRIPTS = ["MP_Config.lua", "MP_Gate.lua", "MP_Texts.lua", "MP_Protocol.lua", "MP_Dlc.lua", "MP_Net.lua", "MP_Doors.lua", "MP_World.lua", "MP_Session.lua", "MP_MenuDialog.lua", "MP_GameMode.lua", "MP_MapCheck.lua", "MP_Identity.lua", "MP_Night.lua", "MP_Puppets.lua", "MP_Signals.lua", "MP_Takeover.lua", "MP_Coupling.lua", "MP_Debriefing.lua", "MP_Vehicle.lua", "MP_Announcements.lua", "MP_Use.lua", "MP_Avatars.lua", "MP_Seats.lua",
           "MP_Activity.lua", "MP_Debug.lua"]
LOSS = {"value": 0.0}

LUA_GLUE = r'''
local native, nodeName = ...
logs = {}
function printf(fmt, ...) local s = string.format(fmt, ...); table.insert(logs, s); native:log(nodeName .. " " .. s) end
function getTimeNoPause() return native:now() end
EWeatherPreset = { ClearSky = 1, PartlyCloudy = 2, Cloudy = 3, Overcast = 4, Foggy = 5, LightRain = 6, HeavyRain = 7, Thunderstorm = 8, LightSnow = 9, HeavySnow = 10, Blizzard = 11, SaharaSand = 12 }
EventManager = { listeners = {} }
function EventManager.addDelayedCall(owner, delay, fn, loop) fn() end   -- runs at once here
function EventManager.addModListener(t) EventManager.listeners[t] = true end
function callUpdate(dt) for t in pairs(EventManager.listeners) do if t.updateNoPause then t:updateNoPause(dt) end end end
Input = { getKey = function() return false end, getKeyDown = function() return false end, getAxis = function() return 0 end,
  getAllPressedKeys = function() return Input.pressed or "" end, getMousePosition = function() return nil end }
local listener = nil
function setNetworkListener(l) listener = l end
function disableNetworkListener(l) if listener == l then listener = nil end end
function deliver(conn) if listener then listener:onPacketReceived(conn) end end
Network = {
  startServer = function(port) return native:start_server(port) end,
  closeSocket = function(s) native:close_socket(s) end,
  sendBuffer = function(c) native:send_buffer(c) end,
  sendBroadcast = function(s) native:send_broadcast(s) end,
  clearBuffers = function() native:clear() end,
  getRemainingBytes = function() return native:remaining() end,
}
for _, k in ipairs({"UInt8", "UInt16", "UInt32", "Int8", "Int16", "Int32", "String"}) do
  Network["write" .. k] = function(v, isHeader) native:write(k, v, isHeader == true) end
  Network["read" .. k] = function() return native:read(k) end
end
'''

# Stand-ins for the game classes MP_GameMode uses (main menu: g_scenario is nil).
GAME_STUBS = r'''
function Class(name, base, parent)
  base = base or {}
  base._mt = { __index = base }
  base.class = function() return base end
  base.emptyNew = base.emptyNew or function(class) return setmetatable({}, class._mt) end
  if parent then setmetatable(base, { __index = parent }); base.parentClass = function() return parent end end
  return base
end
Utils = { getMidnightTime = function(t) local d = os.date("*t", t); d.hour, d.min, d.sec = 0, 0, 0; return os.time(d) end }
ESSB_SandboxStartMode = { Walk = 1, QuickStart = 2 }
SSB_BaseScenario = Class("SSB_BaseScenario")
function SSB_BaseScenario:onScenarioStarted() self.baseStarted = true end
SSB_ScenarioSandboxMode = Class("SSB_ScenarioSandboxMode", nil, SSB_BaseScenario)
function SSB_ScenarioSandboxMode:startLoading() self.isLoading = true; self.hasGameStarted = false
  self.controlCenter = { _spawnTrainForTimetableAsync = function() return "spawned" end } end
function SSB_ScenarioSandboxMode:update(dt) end
SSB_FreePlayController = Class("SSB_FreePlayController")
function SSB_FreePlayController:new(scenario) return setmetatable({ scenario = scenario }, SSB_FreePlayController._mt) end
function SSB_FreePlayController:onScenarioStarted() end
function SSB_FreePlayController:spawnPlayerAtStation(station, platform) self.scenario.spawnedAt = station.nameShort end
-- the game's sandbox menu actions (titles as in SSB_FreePlayController.getMenuActions)
function SSB_FreePlayController:getMenuActions()
  local t = {}
  for _, k in ipairs({ "PlaceTrain", "SelectService", "HandOverService", "WorldControl", "Teleport", "AuxCableTake" }) do
    table.insert(t, { title = (k == "WorldControl") and "$SSB_FreePlay_WorldControlTitle" or ("$SSB_FreePlay_Menu_" .. k) })
  end
  return t
end
function SSB_FreePlayController:showMessage(text) self.lastMessage = text end
function SSB_FreePlayController:_showPopup(text, buttons) self.popupText = text; self.popupButtons = buttons end
function SSB_FreePlayController:openWorldControl() self.worldControlOpened = true end
TestMap = Class("TestMap")
function TestMap:registerTimetables(cc, date) self.registeredFor = date; self.registeredCC = cc end
function TestMap:new() return setmetatable({ stations = {
  Zoo = { nameShort = "Zoo", platforms = { ["1"] = {} } },
  Alex = { nameShort = "Alex", platforms = { ["1"] = {} } },
  Depot = { nameShort = "Depot", platforms = {} } } }, TestMap._mt) end
g_contentManager = { getDataTable = function(self, kind, prefix, name)
  if kind == "map" and name == "Testmap" then return { contentName = "Testmap", title = "Test map", class = TestMap } end
end }
FakeEnvironment = Class("FakeEnvironment")
local presets = { [6] = "LightRain", [8] = "Thunderstorm" }
function FakeEnvironment:new() return setmetatable({ time = 0 }, FakeEnvironment._mt) end
function FakeEnvironment:getOSTime() return self.time end
function FakeEnvironment:setTime(t) self.time = t end
function FakeEnvironment:getWeatherSituationNameByPreset(p) return presets[p] end
function FakeEnvironment:setWeather(name, duration, transition) self.situation, self.duration, self.transition = name, duration, transition end
function FakeEnvironment:initializeGroundConditions() self.ground = true end
GameplayStatics = { paused = false }
function GameplayStatics.setIsPaused(p) GameplayStatics.paused = p end
function GameplayStatics.getIsPaused() return GameplayStatics.paused end
'''


class NativeNetwork:
    """Stand-in for the game's native Network module, byte-exact, with real UDP."""
    KINDS = {"UInt8": "u8", "UInt16": "u16", "UInt32": "u32", "Int8": "i8", "Int16": "i16", "Int32": "i32", "String": "str"}

    def __init__(self, name):
        self.name = name
        self.sock = None
        self.target_port = None
        self.broadcast_lost = False       # as with a VPN or an inactive network adapter in first place
        self.writer, self.has_header = Writer(), False
        self.reader = None
        self.conns, self.addrs = {}, {}   # conn id -> addr, addr -> conn id

    def log(self, text):
        if VERBOSE:
            print(f"  {text}", flush=True)

    def now(self):
        return time.monotonic()

    def start_server(self, port):
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
        if hasattr(socket, "SIO_UDP_CONNRESET"):
            self.sock.ioctl(socket.SIO_UDP_CONNRESET, False)
        self.sock.bind(("0.0.0.0", 0))        # like the game: random local port
        self.sock.setblocking(False)
        self.target_port = int(port)
        return 0

    def close_socket(self, _):
        if self.sock:
            self.sock.close()
        self.sock = None

    def write(self, kind, value, is_header):
        if is_header:
            if self.writer.buf:
                raise RuntimeError("Invalid operation: There is already some data in the buffer")
            self.has_header = True
        elif not self.has_header:
            raise RuntimeError("Invalid operation: No header was yet added")
        k = self.KINDS[kind]
        getattr(self.writer, k)(value if k == "str" else int(value))

    def _take(self):
        body = self.writer.bytes()
        self.writer, self.has_header = Writer(), False
        return frame(body)

    def clear(self):
        self.writer, self.has_header = Writer(), False

    def _sendto(self, data, addr):
        if self.sock is None or random.random() < LOSS["value"]:
            return
        self.sock.sendto(data, addr)

    def send_buffer(self, conn):
        self._sendto(self._take(), self.conns[conn])

    def send_broadcast(self, _):
        data = self._take()
        if not self.broadcast_lost:
            self._sendto(data, ("255.255.255.255", self.target_port))

    def read(self, kind):
        return getattr(self.reader, self.KINDS[kind])()

    def remaining(self):
        return self.reader.remaining() if self.reader else 0

    def poll(self, lua):
        while self.sock is not None:
            try:
                data, addr = self.sock.recvfrom(65535)
            except (BlockingIOError, ConnectionResetError, OSError):
                return
            if random.random() < LOSS["value"]:
                continue
            try:
                body = unframe(data)
            except WireError:
                continue                       # the game drops unframed datagrams
            conn = self.addrs.get(addr)
            if conn is None:
                conn = len(self.conns) + 1
                self.conns[conn], self.addrs[addr] = addr, conn
            self.reader = Reader(body)
            lua.globals().deliver(conn)


def mod_patches():
    """The files of Lua/Patches, as mod.lua loads them after the modules."""
    with open(os.path.join(LUA_DIR, "mod.lua"), encoding="utf-8") as f:
        return re.findall(r'"(Patches/[^"]+\.lua)"', f.read())


class Client:
    def __init__(self, name, port=None, gate=False, before=None):
        """gate: the mod decides itself whether it is active (MP_Gate.lua), as in the game;
        else it is forced on. before: (code, *args) run before the mod's scripts load."""
        self.native = NativeNetwork(name)
        self.L = lj.LuaRuntime(unpack_returned_tuples=True)
        self.L.execute(LUA_GLUE, self.native, name)
        self.L.execute(GAME_STUBS)
        if before is not None:
            self.L.execute(*before)
        if not gate:
            self.L.execute("MP_Gate = { forced = true }")
        for script in SCRIPTS + mod_patches():
            with open(os.path.join(LUA_DIR, script), encoding="utf-8") as f:
                self.L.execute(f.read())
        self.L.execute(f'MP_Config.PLAYER_NAME = "{name}"')
        if port is not None:
            self.L.execute(f"MP_Config.PORT = {port}")
        self.frozen = False

    def tick(self, dt):
        if self.frozen:
            return
        self.native.poll(self.L)
        self.L.globals().callUpdate(dt)

    def ev(self, code):
        return self.L.eval(code)

    def ex(self, code):
        self.L.execute(code)

    def logs(self):
        return list(self.L.globals().logs.values())


VERBOSE = "-v" in sys.argv
fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def run(clients, seconds, until=None):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        for c in clients:
            c.tick(0.02)
        if until is not None and until():
            return True
        time.sleep(0.02)
    return until() if until else True


def chats(client, prefix):
    out = []
    for line in client.logs():
        if ": " in line and line.split(": ", 1)[1].startswith(prefix):
            out.append(line.split(": ", 1)[1])
    return out


def binary(name):
    """A Rust binary; CARGO_TARGET_DIR: a build elsewhere (e.g. while a running server locks target/)."""
    target = os.environ.get("CARGO_TARGET_DIR") or os.path.join(RUST_DIR, "target")
    path = os.path.join(target, PROFILE, name + EXE)
    if not os.path.exists(path):
        sys.exit(f"{path} missing: cargo build{' --release' if PROFILE == 'release' else ''} in {RUST_DIR}")
    return path


class Proc:
    """A child process whose output lines are collected."""

    def __init__(self, tag, args, env=None):
        self.tag = tag
        self.lines = []
        self.p = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                  text=True, encoding="utf-8", errors="replace", bufsize=1, env=env)
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.p.stdout:
            line = line.rstrip()
            self.lines.append(line)
            if VERBOSE:
                print(f"  [{self.tag}] {line}", flush=True)

    def has(self, text):
        return any(text in l for l in self.lines)

    def count(self, text):
        return sum(1 for l in self.lines if text in l)

    def command(self, text):
        self.p.stdin.write(text + "\n")
        self.p.stdin.flush()

    def stop(self):
        if self.p.poll() is None:
            self.p.kill()
        self.p.wait(5)


def wait(seconds, until, clients=()):
    if clients:
        return run(list(clients), seconds, until)
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if until():
            return True
        time.sleep(0.05)
    return until()


def result():
    print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAILED: {fails}")
    return 1 if fails else 0
