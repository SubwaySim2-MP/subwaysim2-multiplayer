"""Departure boards with late trains (Lua/Patches/Boards.lua, MP_World:lateness), with the
game's own timetable, departure list, Berlin and Hamburg screens and delay announcement. Only
what they draw with and the engine are stand-ins.

  pip install lupa

  MP_GAME_LUA=<project>/Lua/SubwaySim2/Content/Lua python tests/test_boards.py
"""
import os
import re
import sys

from codec import LUA_DIR

GAME_LUA = os.environ.get("MP_GAME_LUA")

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


PLUGINS = "../../Plugins/SubwaySim_Content/"
BERLIN = PLUGINS + "SubwaySim_Berlin/Content/Lua/DataTables/Infrastructure/PlatformInfoScreens/Berlin_PlatformInfoScreen.lua"
# the script, and the functions taken from it (None: all of it). Some of the decompiled
# scripts don't compile as a whole.
GAME_SCRIPTS = [
    ("Essentials/TableUtil.lua", None),
    ("ControlCenter/Timetable.lua", None),
    ("ControlCenter/Station.lua", None),
    ("ControlCenter/ControlCenter.lua", "getNextDepartures hasTrainDeparted"),
    (PLUGINS + "SubwaySim2_Core/Content/Lua/DataTables/Infrastructure/PlatformAnnouncements.lua", "_evaluate"),
    (BERLIN, "isDelayedDeparture buildDepartureEntries getFollowupAtSamePlatform renderEntries renderSmallInlineRow "
             "renderSmallNormalRow getSmallInlineMessage _hasShortTrainColumn"),
    (PLUGINS + "SubwaySim_Hamburg/Content/Lua/DataTables/Infrastructure/HHA_PlatformInfoScreen.lua",
     "update showPassengerService capitalizeTitle setDisplayData showOtherPlatformDeparture showDoNotEnter showGoodNight"),
]


def game_code(path, functions):
    with open(os.path.join(GAME_LUA, path), encoding="utf-8") as f:
        source = f.read()
    if functions is None:
        return source
    declared = re.search(r"^(\w+) = Class\(.*$", source, re.M)
    name = declared.group(1) if declared else os.path.basename(path)[:-4]
    parts = [declared.group(0) if declared else "%s = Class('%s', %s)" % (name, name, name)]
    for function in functions.split():
        found = re.search(r"^%s\.%s = function.*?^end$" % (name, function), source, re.M | re.S)
        assert found, "%s.%s is gone from the game" % (name, function)
        parts.append(found.group(0))
    return "\n".join(parts)


BEFORE = r'''
clock, gameTime, railway = 0, 0, 600		-- s (own clock), s (getTime), minute of the day
function getTime() return gameTime end
function getNoNil(a, b) if a == nil then return b end return a end
function ifelse(c, a, b) if c then return a end return b end
function clamp(v, a, b) return math.max(a, math.min(b, v)) end
function count(t) local n = 0 for _ in pairs(t) do n = n + 1 end return n end
function printf() end
BaseUEClass, BaseWidget = {}, {}
MP_Net = { now = function() return clock end, log = function() end }
EventManager = { addModListener = function() end }
local noop = function() end
SavegameUtil = setmetatable({}, { __index = function() return noop end })
MP_Gate = { addListener = function() end }
'''

SETUP = r'''
MP_GameMode = MP_GameMode or { internal = {} }
g_scenario = { environment = { getRailwayTime = function() return railway end, getDaytime = function() return railway end },
	customData = {} }

station = setmetatable({ nameShort = "B", nameFull = "Bebel", platforms = { ["1"] = { platformSide = 1, compositions = {}, centerSegment = 1 } } }, Station._mt)
other = { nameShort = "A", nameFull = "Anfang", platforms = {} }
terminus = { nameShort = "C", nameFull = "Cecilie", platforms = {} }

--- A trip A -> B -> C that leaves B at `minute`.
function trip(id, minute)
	local tt = setmetatable({ departureTime = minute - 2, lastStopIndex = 3, line = "U1", id = id, stops = {
		{ station = other, platform = "1", departure = 0, openDoors = true, stopAtStation = true },
		{ station = station, platform = "1", departure = 2, openDoors = true, stopAtStation = true },
		{ station = terminus, platform = "1", departure = 4, openDoors = true, stopAtStation = true },
	} }, Timetable._mt)
	tt.getUniqueId = function() return id end
	tt.getLatestUniqueId = tt.getUniqueId
	tt.getLastPassengerStopIndex = function() return 3 end
	tt.continueToFollowupWithPassengers = function() return false end
	return tt
end

cc = setmetatable({ timetablesByHour = {} }, ControlCenter._mt)
cc.getActiveRouteSection = function() return nil end
cc.findTripByTimetable = function() return nil end
cc.findTrainCompositionByTimetable = function(self, tt) return composition[tt] end
g_controlCenter, composition = cc, {}

first, second = trip("first", 603), trip("second", 606)
cc.timetablesByHour[10] = { [first] = true, [second] = true }

timetables = { first = first, second = second }
MP_Puppets = { puppets = {}, findTimetable = function(self, key) return timetables[key] end,
  isLeftOut = function() return false end, isLeftOutTimetable = function() return false end }
MP_GameMode.disableAISpawning(cc)
MP_GameMode.installBoards()
MP_GameMode.installBoards()		-- a second time changes nothing

function send(msgType, data) MP_World:onReliableMessage(MP_Msg[msgType], data) end
function spawn(id, key)
	send("TRAIN_SPAWN", { trainId = id, line = "U1", service = "", composition = "c", length = 100, hidden = 0, load = 0,
		tripKey = key, tripDay = 0, stopIndex = 2, baseComposition = "c", cars = "", course = 0 })
end
function late(id, entries)
	local delays = {}
	for _, e in ipairs(entries) do delays[#delays + 1] = { tripKey = e[1], tripDay = 0, stopIndex = e[2], late = e[3], growing = e[4] or 0 } end
	send("TRAIN_DELAY", { trainId = id, delays = delays })
end
function list()
	station.lastDepartureRefresh = nil
	return station:getNextDepartures(true)
end
function listText()
	local out = {}
	for _, info in ipairs(list()) do
		out[#out + 1] = string.format("%s %.0f %s", info.timetable:getUniqueId(), info.timeUntilDeparture, tostring(info.delay and math.floor(info.delay + 0.5) or "-"))
	end
	return table.concat(out, ", ")
end

-- the Berlin screen: what its rows say
berlin = setmetatable({ rows = {}, line = "U1", stationName = "B", platformNo = "1", displays = {}, MAX_ROW_COUNT = 2, toggleOn = false }, Berlin_PlatformInfoScreen._mt)
berlin.setDisplayData = function(self, row, line, dest, time) self.rows[row] = dest .. "|" .. time end
berlin.setDisplayDataForUpper = function() end
berlin.setDisplayArrows = function() end
berlin.getPlatformDisplayData = function(self, map, tt) return true, "U1", "Cecilie" end
berlin._getToggleText = function(self, de, en) return en end
berlin._isDepartureBlinkVisible = function() return true end
berlin._getClosureAbortStopIndex = function() return nil end
function berlinRows(departures)
	berlin.rows = {}
	berlin:renderEntries(berlin:buildDepartureEntries(nil, nil, departures or list()))
	return tostring(berlin.rows[1]) .. " / " .. tostring(berlin.rows[2])
end

-- the Hamburg screen
MapHamburg = {}
g_scenario.map = { cast = function(self) return self end,
	getPlatformDisplayData = function(tt, stop) return true, "U1", "Cecilie", { "über Dorf", "" }, false end,
	getStationByName = function() return station end }
hamburg = setmetatable({ displays = { { setData = function(self, line, name, info, timing) hhaInfo, hhaTiming = info[1] .. "|" .. info[2], timing end } } }, HHA_PlatformInfoScreen._mt)
WidgetComponent = { requestRedraw = function() end }
function hamburgShows(tt)
	hamburg:showPassengerService(tt, 2, false, nil)
	return hhaTiming .. " // " .. hhaInfo
end

PlatformAnnouncements.getActiveClosure = function() return closure end
rule = { condition = "delay", minDelay = 5, clips = { "clip" } }
function announces() return (PlatformAnnouncements._evaluate(rule, "B", "1")) end
'''


# the screens of the map mod Gesamt, where it is checked out next to the game scripts
DAISY = os.path.join(GAME_LUA or "", "..", "..", "..", "..", "Plugins", "SubwaySim_Extern", "UBahnSimBerlin_Gesamt",
                     "Lua", "DataTables", "Daisys", "USB_Daisy.lua")

DAISY_SETUP = r'''
g_GUI, Actor, AnalogClock = {}, {}, {}
UBahnSimBerlin = {}
rows = {}
map = { cast = function(self) return self end,
	getPlatformDisplayData = function(self, tt, stop) return true, "U8", "Cecilie_U8", false, short end }
g_scenario.map, askMap = map, map.getPlatformDisplayData
daisy = setmetatable({ platform = station.platforms["1"], platformNo = "1", line = "U8", station = station, displays = {}, shortPos = "Vorne",
	widgetComponent1 = 1, widgetComponent2 = 2, getOverride = function() end, updateLineScrolling = function() end, updateAudioDelay = function() end }, USB_Daisy._mt)
USB_Daisy.setDisplayData = function(self, row, line, dest, time) rows[row] = rows[row] or {} rows[row][1] = dest .. "|" .. time end
USB_Daisy.setDatafordouble = function(self, row, dest, down) rows[row] = rows[row] or {} rows[row][2] = dest .. "|" .. down end
function daisyRows()
	rows = {}
	station.lastDepartureRefresh = nil
	daisy:update(1)
	local out = {}
	for row = 1, 2 do
		local r = rows[row] or {}
		out[row] = tostring(r[1]) .. "|" .. tostring(r[2])
	end
	return table.concat(out, " / ")
end
MP_Gate = { addListener = function() end }
'''


def daisy_source():
    with open(DAISY, encoding="utf-8") as f:
        source = f.read()
    # as released: a checkout may hold the same change the patch makes
    source = source.replace(" or (depInfo.delay or 0) >= 2", "")
    declared = re.search(r"^USB_Daisy = Class\(.*$", source, re.M).group(0)
    parts = [declared]
    for function in ("update", "stripLineSuffix", "getShortTrainMarker", "isSameTrainTurnaroundMatch"):
        parts.append(re.search(r"^function USB_Daisy:%s\(.*?^end;?$" % function, source, re.M | re.S).group(0))
    return "\n".join(parts)


def main():
    if not GAME_LUA:
        print("SKIP: set MP_GAME_LUA to the decompiled game scripts")
        return
    try:
        import lupa.luajit21 as lj
    except ImportError:
        print("SKIP: lupa not installed")
        return
    L = lj.LuaRuntime(unpack_returned_tuples=True)

    def load(path):
        with open(path, encoding="utf-8") as f:
            L.execute(f.read())

    L.execute(BEFORE)
    with open(os.path.join(GAME_LUA, "Essentials/Class.lua"), encoding="utf-8") as f:
        L.execute(f.read().split("\nreturn\n")[0])		# annotations behind it
    for script, functions in GAME_SCRIPTS:
        L.execute(game_code(script, functions))
    L.execute("MP_GameMode = { internal = {} }")
    for script in ("MP_Config.lua", "MP_Protocol.lua", "MP_World.lua", "Patches/ControlCenter.lua", "Patches/Boards.lua"):
        load(os.path.join(LUA_DIR, script))
    L.execute(SETUP)
    ev = L.eval

    print("== on time: as the game")
    L.execute('spawn(1, "first") spawn(2, "second")')
    check(ev("listText()") == "first 3 -, second 6 -", ev("listText()"))
    check(ev("berlinRows()") == "Cecilie|3' / Cecilie|6'", ev("berlinRows()"))
    check(ev("hamburgShows(first)") == "in_3_Minuten // über Dorf|", ev("hamburgShows(first)"))

    print("== the first train is 8 minutes late")
    L.execute('late(1, { { "first", 1, 480 } })')
    check(ev("listText()") == "second 6 -, first 11 8", "expected times, in their order: " + ev("listText()"))
    check(ev("first:getTimeUntilDeparture(2)") == (3, 603), "driving and AI keep the timetable's time")
    L.execute('late(2, { { "second", 1, 420 } })')
    check(ev("listText()") == "first 11 8, second 13 7", ev("listText()"))
    check(ev("berlinRows()") == "Zugverspätung|11' / Zugverspätung|13'", "Berlin says so in both rows: " + ev("berlinRows()"))
    check(ev("hamburgShows(first)") == "um_10:11_Uhr // über Dorf|Verspätung ca. 8 Min.", "Hamburg: " + ev("hamburgShows(first)"))
    check(ev("announces()") is False, "no announcement without a train")
    L.execute("composition[first] = {}")
    check(ev("announces()") is True, "the delay announcement plays for a train on its way")
    L.execute("closure = {}")
    check(ev("announces()") is False, "not during a closure")
    L.execute("closure = nil")
    L.execute("railway = 605")
    check(ev("listText()") == "first 6 8, second 8 7", "past its planned time it is still expected: " + ev("listText()"))

    print("== 90 seconds late")
    L.execute('railway = 600; late(1, { { "first", 1, 90 } }) late(2, {})')
    check(ev("berlinRows()").startswith("Cecilie|"), "counted, but not called late: " + ev("berlinRows()"))
    check(ev("hamburgShows(first)").endswith("über Dorf|"), ev("hamburgShows(first)"))

    print("== the delay is made up further on")
    L.execute('late(1, { { "first", 1, 300 }, { "first", 3, 0 } })')
    check(ev("MP_World:lateness(first, 2)") == 5 and ev("MP_World:lateness(first, 3)") == 0, "per stop")

    print("== the late train is at the platform: as the game")
    L.execute('late(1, { { "first", 1, 480 } }) railway = 610; MP_Puppets.puppets[1] = { composition = composition[first] }')
    L.execute('station.platforms["1"].compositions[composition[first]] = true')
    check(ev("MP_World:lateness(first, 2)") == 0, "planned time")
    check(ev("first:getTimeUntilDeparture(2)") == (-7, 603), "as always")
    L.execute('station.platforms["1"].compositions = {}')
    check(ev("MP_World:lateness(first, 2)") == 8, "expected again when it is not there")

    print("== a delay that grows runs on until the server says more")
    L.execute('late(1, { { "first", 1, 90, 1 } }) clock = clock + 30')
    check(ev("MP_World:lateness(first, 2)") == 2, "30 s on: %s" % ev("MP_World:lateness(first, 2)"))
    L.execute('late(1, { { "first", 1, 480 } }) clock = clock + 30')
    check(ev("MP_World:lateness(first, 2)") == 8, "one that doesn't grow stays")

    print("== the train is gone")
    L.execute('send("TRAIN_REMOVE", { trainId = 1, reason = 0 }) railway = 600; clock = clock + 2')
    check(ev("MP_World:lateness(first, 2)") == 0, "no delay left over")

    print("== a run no train will make")
    L.execute('railway = 600; clock = clock + 2')
    check(ev("listText()") == "first 3 -, second 6 -", "listed while nothing says otherwise: " + ev("listText()"))
    L.execute('send("RUNS_CANCELLED", { runs = { { tripKey = "first", tripDay = 0, stopIndex = 3 } } })')
    check(ev("listText()") == "first 3 -, second 6 -", "cancelled only further on: " + ev("listText()"))
    L.execute('send("RUNS_CANCELLED", { runs = { { tripKey = "first", tripDay = 0, stopIndex = 1 } } })')
    check(ev("listText()") == "second 6 -", ev("listText()"))
    L.execute('spawn(3, "first") clock = clock + 2')
    check(ev("listText()") == "first 3 -, second 6 -", "a train runs it after all: " + ev("listText()"))

    print("== the screens of the Gesamt map")
    if not os.path.exists(DAISY):
        print("SKIP: no UBahnSimBerlin_Gesamt")
    else:
        L.execute(daisy_source())
        L.execute(DAISY_SETUP)
        load(os.path.join(LUA_DIR, "Patches/UBahnSimBerlin_Gesamt.lua"))
        L.execute('send("RUNS_CANCELLED", { runs = {} }) clock = clock + 2 short = false')
        L.execute('spawn(1, "first") spawn(2, "second") late(1, { { "first", 1, 480 } }) late(2, {})')
        as_game = ev("daisyRows()")
        check(as_game == "Cecilie|6'|| / Cecilie|11'||", "unpatched: no delay named: " + as_game)
        L.execute("MP_GesamtPatch.patchDaisy(USB_Daisy) MP_GesamtPatch.patchDaisy(USB_Daisy)")
        out = ev("daisyRows()")
        check(out == "Cecilie|6'|| / |11'|Cecilie|Zugverspätung", "the late train on its way: " + out)
        L.execute("short = true")
        out = ev("daisyRows()")
        check(out.endswith("/ |11'|Cecilie|Zugverspätung"), "over a short train's marker: " + out)
        check(ev("rawget(daisy, 'setDisplayData') == nil and rawget(map, 'getPlatformDisplayData') == askMap"), "the screen is as before")
        L.execute('short = false late(1, { { "first", 1, 90 } })')
        out = ev("daisyRows()")
        check("Zugversp" not in out, "90 s late isn't called late: " + out)

    print(f"{len(fails)} failed" if fails else "all ok")
    sys.exit(1 if fails else 0)


if __name__ == "__main__":
    main()
