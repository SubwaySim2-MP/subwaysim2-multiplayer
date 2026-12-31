--
--
-- SubwaySim 2 Multiplayer
-- Module MP_MapCheck.lua
--
-- Is the map of this game the one the server's data was exported from?
--
-- The server names trips by timetable, and places by track segment and signal. With
-- another version of the map the trains would run on the wrong tracks or not at all: of a
-- mod's map, or of the game's own in an older game or another beta branch. The version in a mod's mod.lua says little (authors rarely change it, and loose files
-- replace the pak's), so the contents are compared: the game makes a fingerprint of its
-- own map, the server (mp-server/src/mapcheck.rs) the same one from its export.
--
--   timetables  in the main menu, sent with JOIN_REQUEST: another version is turned down
--               before the map loads. "" when the map is not installed, "?" when the
--               fingerprint could not be made.
--   track       once the map has loaded, sent with MAP_CHECK: the segments, how they are
--               joined and their total length; and the signals.
--
-- For the game's own maps the build of the game follows ("7776:<hash> df3001"). It decides
-- nothing by itself, as most builds and branches have the same maps; the server names it to
-- the player, and tells by it what a DLC or the date changes from what an update did. Of
-- their signals only the main signals count ("main 480:<hash> df3001"): others come and go
-- with the DLC of the U4 and Hamburg's construction sites.
--
-- A fingerprint is "<count>:<hash>". Every record (a timetable, a segment, a signal) is
-- hashed by itself and the results are added up, so the order does not matter: pairs()
-- lists the same table in another order on another PC. All steps stay below 2^53. Change
-- anything here only together with mapcheck.rs (and the protocol version).
--
--
-- Author:	divadsn
-- Date:	25/12/2026
--
--

MP_MapCheck = MP_MapCheck or {};

MP_MapCheck.UNKNOWN		= "?";
MP_MapCheck.BOUNDS_MARGIN	= 1000;		-- m around the railway bounds, as in the export (MPX_MapExport)

local M1, M2	= 2147483647, 2147483629;
local A1, A2	= 48271, 69621;
local FOLD		= 67108859;				-- below 2^26: its square is exact
local SEED		= 17;
local LIMIT		= 2147483648;

local function add(h1, h2, v1, v2)
	return (h1 * A1 + v1 % LIMIT) % M1, (h2 * A2 + (v2 or v1) % LIMIT) % M2;
end;

--- without this step, adding up the records would not notice values that changed places
local function finish(h1, h2)
	local f1, f2 = h1 % FOLD, h2 % FOLD;
	return (f1 * f1 + h1) % M1, (f2 * f2 + h2) % M2;
end;

local function hashText(text)
	local h1, h2 = SEED, SEED;
	for i = 1, #text do
		h1, h2 = add(h1, h2, text:byte(i));
	end;
	return finish(h1, h2);
end;

local function isModMap(mapName)
	return type(mapName) == "string" and mapName:sub(1, 5) == "mods.";
end;

--- "df3001-Steam" -> " df3001", to follow a fingerprint; "" if the game doesn't say
local function build()
	local name = tostring(g_buildVersion or ""):match("^%w+");
	return name ~= nil and " " .. name or "";
end;

--- thousandths, so that both sides hash whole numbers
local function thousandths(n)
	return math.floor((tonumber(n) or 0) * 1000 + 0.5);
end;

local Sum = {};
Sum.__index = Sum;

function Sum.new()
	return setmetatable({ count = 0, h1 = 0, h2 = 0 }, Sum);
end;

function Sum:record(h1, h2)
	h1, h2 = finish(h1, h2);
	self.count, self.h1, self.h2 = self.count + 1, (self.h1 + h1) % M1, (self.h2 + h2) % M2;
end;

function Sum:text()
	return string.format("%d:%08x%08x", self.count, self.h1, self.h2);
end;

---------------------------------------------------------------------------------------
-- fingerprints

--- Line, departure, days, kind and stops (station, platform, time) of all timetables. The
--- train compositions are left out: other mods may add their trains to a map.
function MP_MapCheck.timetablesOf(map)
	local texts, stopLists = {}, {};	-- text / stop list -> its two hashes
	local function addText(h1, h2, text)
		local t = texts[text];
		if t == nil then
			t = { hashText(text) };
			texts[text] = t;
		end;
		return add(h1, h2, t[1], t[2]);
	end;

	local sum = Sum.new();
	for _, tt in ipairs(map.timetables or {}) do
		local stops = tt.stops or {};
		local s = stopLists[stops];		-- the trips of a line share their stop list
		if s == nil then
			local h1, h2 = SEED, SEED;
			for _, stop in ipairs(stops) do
				h1, h2 = addText(h1, h2, stop.station ~= nil and tostring(stop.station.nameShort) or "");
				h1, h2 = addText(h1, h2, stop.platform ~= nil and tostring(stop.platform) or "");
				h1, h2 = add(h1, h2, thousandths(stop.departure));
			end;
			s = { finish(h1, h2) };
			stopLists[stops] = s;
		end;
		local h1, h2 = addText(SEED, SEED, type(tt.line) == "string" and tt.line or "");
		h1, h2 = add(h1, h2, thousandths(tt.departureTime));
		h1, h2 = add(h1, h2, tonumber(tt.dayMask) or -1);
		h1, h2 = add(h1, h2, tt.isServiceRun and 1 or 0);
		h1, h2 = add(h1, h2, #stops);
		h1, h2 = add(h1, h2, s[1], s[2]);
		sum:record(h1, h2);
	end;
	return sum:text();
end;

--- All directed segments with their reverse and successors, and the length of the network
--- (compared with a tolerance, not hashed: it is measured).
function MP_MapCheck.segmentsOf(railway)
	local worldMin, worldMax = railway.getBounds();
	local margin = MP_MapCheck.BOUNDS_MARGIN;
	local queue, seen = {}, {};
	local function queueUp(id)
		if id ~= nil and not seen[id] then
			seen[id] = true;
			table.insert(queue, id);
		end;
	end;
	for _, id in ipairs(railway.getSegmentIds(Vector2:new(worldMin.x - margin, worldMin.y - margin),
			Vector2:new(worldMax.x + margin, worldMax.y + margin)) or {}) do
		queueUp(id);
		queueUp((railway.flipSegment(id, 0)));
	end;

	local sum, total = Sum.new(), 0;
	for _, id in ipairs(queue) do
		local length = railway.getSegmentLength(id);
		if length ~= nil then
			local reverse = railway.flipSegment(id, 0);
			local successors = {};
			for _, n in ipairs(railway.getNextSegments(id) or {}) do
				table.insert(successors, n);
			end;
			table.sort(successors);
			local h1, h2 = add(SEED, SEED, id);
			h1, h2 = add(h1, h2, reverse or -1);
			h1, h2 = add(h1, h2, #successors);
			for _, n in ipairs(successors) do
				h1, h2 = add(h1, h2, n);
			end;
			sum:record(h1, h2);
			if reverse == nil or id < reverse then
				total = total + length;
			end;
		end;
	end;
	return sum:text(), total;
end;

--- The static signals and the segment each one stands on; mainOnly: main signals.
function MP_MapCheck.signalsOf(controlCenter, mainOnly)
	local sum = Sum.new();
	for id, signal in pairs(controlCenter:getStaticSignals() or {}) do
		if not mainOnly or signal.getIsAutoBlockEnabled ~= nil then		-- as MapData knows them (mapdata.rs)
			local t1, t2 = hashText(tostring(id));
			local h1, h2 = add(SEED, SEED, t1, t2);
			h1, h2 = add(h1, h2, signal.segmentId or -1);
			sum:record(h1, h2);
		end;
	end;
	return sum:text();
end;

---------------------------------------------------------------------------------------
-- the two checks

--- The fingerprint for JOIN_REQUEST: "" when the map isn't installed (or the server names none).
function MP_MapCheck.forJoin(mapName)
	if type(mapName) ~= "string" or mapName == "" then
		return "";
	end;
	local content = g_contentManager ~= nil and g_contentManager:getDataTable("map", "", mapName) or nil;
	if content == nil then
		return "";
	end;
	local ok, result = pcall(function()
		return MP_MapCheck.timetablesOf(content.class:new());
	end);
	if not ok then
		MP_Net.log("[MapCheck] timetables of %s: %s", mapName, tostring(result));
		return MP_MapCheck.UNKNOWN;
	end;
	if not isModMap(mapName) then
		result = result .. build();
	end;
	MP_Net.log("[MapCheck] %s: timetables %s", mapName, result);
	return result;
end;

--- Once per session, when the map has loaded and its signals are there.
function MP_MapCheck:updateNoPause(dt)
	local server = MP_Session.server;
	if MP_Session.state ~= "connected" or server == nil or server.trackChecked or (server.mapName or "") == "" then
		return;
	end;
	if not MP_GameMode.isRunning() or g_controlCenter == nil or RailwaySystem == nil
		or (g_controlCenter.getAreSignalsRegistered ~= nil and not g_controlCenter:getAreSignalsRegistered()) then
		return;
	end;
	server.trackChecked = true;

	local ok, segments, length = pcall(MP_MapCheck.segmentsOf, RailwaySystem);
	if not ok then
		MP_Net.log("[MapCheck] track: %s", tostring(segments));
		segments, length = MP_MapCheck.UNKNOWN, 0;
	end;
	local isGameMap = not isModMap(server.mapName);
	local okSignals, signals = pcall(MP_MapCheck.signalsOf, g_controlCenter, isGameMap);
	if not okSignals then
		MP_Net.log("[MapCheck] signals: %s", tostring(signals));
		signals = MP_MapCheck.UNKNOWN;
	elseif isGameMap then
		signals = "main " .. signals .. build();
	end;
	MP_Net.log("[MapCheck] track %s, %.1f m; signals %s", segments, length, signals);
	MP_Net:sendReliable(server.connection, MP_Msg.MAP_CHECK, { segments = segments, length = length, signals = signals });
end;

MP_Gate.addListener(MP_MapCheck);
