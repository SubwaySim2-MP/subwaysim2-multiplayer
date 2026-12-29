--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/Boards.lua
--
-- Departure boards and announcements show when late trains are expected (MP_World:lateness),
-- and say that they are late, the way each board does that in the game.
--
-- Every board takes its trains from ControlCenter:getNextDepartures (Patches/ControlCenter),
-- so boards of any map show the expected times and order. What is patched here are the places
-- that work a time out from the timetable themselves, and the "late" texts.
--
-- Patched game code, to be checked after a game update:
--   ControlCenter/Timetable.lua: getTimeUntilDeparture
--   PlatformAnnouncements.lua: _evaluate
--   Berlin_PlatformInfoScreen.lua: buildDepartureEntries, isDelayedDeparture, renderEntries
--   HHA_PlatformInfoScreen.lua: update, showPassengerService, setDisplayData
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_GameMode ~= nil and MP_GameMode.internal ~= nil and MP_World ~= nil then

local LATE_TEXT		= "Verspätung ca. %d Min.";
local TURN_TIME		= 5;	-- s each on a Hamburg board whose two info lines are both in use

local function finish(restore, ok, ...)
	restore();
	if not ok then
		error((...), 0);
	end;
	return ...;
end;

--- Replaces class[name] by wrap(original), once. Classes of a map are there only with it.
local function patch(class, name, wrap)
	if class == nil or type(class[name]) ~= "function" or rawget(class, "mpBoards_" .. name) ~= nil then
		return;
	end;
	class["mpBoards_" .. name] = class[name];
	class[name] = wrap(class[name]);
end;

--- Is the departure to be called late? Not the player's own, as in the game.
local function isLate(timetable, stopIndex)
	return timetable ~= nil and not timetable.isPlayerRoute
		and MP_World:lateness(timetable, stopIndex) >= MP_World.LATE_MARK;
end;

local function onBoards(original)
	return function(...)
		return MP_World:onBoards(original, ...);
	end;
end;

local function patchTimetable()
	patch(Timetable, "getTimeUntilDeparture", function(original)
		return function(timetable, stopIndex)
			local timeUntil, departure = original(timetable, stopIndex);
			if (MP_World.forecasting or 0) > 0 then
				local late = MP_World:lateness(timetable, stopIndex);
				return timeUntil + late, departure + late;
			end;
			return timeUntil, departure;
		end;
	end);
end;

--- The announcements for late trains ask for departures in the past, which an expected one
--- never is while its train is on the way.
local function patchAnnouncements()
	patch(PlatformAnnouncements, "_evaluate", function(original)
		return function(rule, stationName, platform, ...)
			local applies, clip = original(rule, stationName, platform, ...);
			if applies or rule.condition ~= "delay" or g_scenario == nil or g_scenario.map == nil then
				return applies, clip;
			end;
			local station = g_scenario.map:getStationByName(stationName);
			-- a closure has its own announcements
			if station == nil or PlatformAnnouncements.getActiveClosure(stationName) ~= nil then
				return applies, clip;
			end;
			local ok, late = pcall(MP_World.hasLateDeparture, MP_World, station, platform, rule.minDelay or 5);
			if ok and late then
				local clips = rule.clips;
				return true, clips ~= nil and #clips > 0 and clips[math.random(1, #clips)] or nil;
			end;
			return applies, clip;
		end;
	end);
end;

local function patchBerlin()
	local class = Berlin_PlatformInfoScreen;
	-- at a terminus it takes the next trip's time from the timetable
	patch(class, "buildDepartureEntries", function(original)
		local function build(self, ...)
			local entries = original(self, ...);
			for _, entry in ipairs(entries) do
				local info = entry.depInfo;
				entry.mpLate = not entry.doNotEnter and isLate(info.timetable, info.stopIndex) or nil;
			end;
			return entries;
		end;
		return onBoards(build);
	end);

	-- "Zugverspätung", as for the game's own delayed departures of lines without trains
	patch(class, "isDelayedDeparture", function(original)
		return function(self, depInfo, isAtPlatform)
			return original(self, depInfo, isAtPlatform) or isLate(depInfo.timetable, depInfo.stopIndex);
		end;
	end);

	-- the first row names a delay only when no second departure follows: let it take turns
	-- with the destination there too
	patch(class, "renderEntries", function(original)
		return function(self, entries)
			original(self, entries);
			local first = entries[1];
			if first ~= nil and first.mpLate and entries[2] ~= nil then
				self:renderSmallInlineRow(1, first);
			end;
		end;
	end);
end;

--- The two info lines with the delay: in a free one, else now and then instead of them.
local function withDelay(info, text)
	local one, two = info ~= nil and info[1] or "", info ~= nil and info[2] or "";
	if one == "" then
		return { text, two };
	elseif two == "" then
		return { one, text };
	elseif getTime() % (2 * TURN_TIME) < TURN_TIME then
		return { one, two };
	end;
	return { text, "" };
end;

local function patchHamburg()
	local class = HHA_PlatformInfoScreen;
	patch(class, "update", onBoards);

	patch(class, "showPassengerService", function(original)
		local function show(self, timetable, stopIndex, ...)
			local before = self.mpLateText;
			local late = MP_World:lateness(timetable, stopIndex);
			self.mpLateText = isLate(timetable, stopIndex) and string.format(LATE_TEXT, math.floor(late + 0.5)) or nil;
			return finish(function() self.mpLateText = before; end, pcall(original, self, timetable, stopIndex, ...));
		end;
		return onBoards(show);
	end);

	patch(class, "setDisplayData", function(original)
		return function(self, line, stationName, info, ...)
			if self.mpLateText ~= nil then
				info = withDelay(info, self.mpLateText);
			end;
			return original(self, line, stationName, info, ...);
		end;
	end);
end;

--- Called all the time while connected: the classes of a map's boards appear with the map.
function MP_GameMode.installBoards()
	patchTimetable();
	patchAnnouncements();
	patchBerlin();
	patchHamburg();
end;

end;
