--
--
-- SubwaySim 2 Multiplayer
-- Module MPX_GameData.lua
--
-- The timetable part of the server export: stations, timetables, day plans, train
-- compositions and interlockings, in the format the server reads
-- ("SWS2_Multiplayer.gamedata" version 1). The game itself does the work, so a host
-- needs no game files:
--   - a fresh instance of the map class (as the main menu's timetable mode makes one)
--   - the game's own day generation and dispatching for a reference week, with a
--     temporary ControlCenter (ControlCenter:new(true), like the main menu), from the
--     timetables the map registers for the date as in the sandbox
--     (map:registerTimetables(controlCenter, date)); with a week before each day, so
--     that the depot tracks of consecutive days fit together (generateDays)
--   - a calendar (2025 to 2035) of the dates on which the map registers other
--     timetables (Hamburg: construction and service trains by date), each with a day
--     plan of its own; trains alike in all their trips are stored once
--   - Lua values -> plain data, with game objects as references: a Station is
--     {"$station": nameShort}, a Timetable {"$timetable": id}, a shared stop list
--     {"$stops": id}; the objects themselves are collected once
--
-- MPX_GameData:run(state) runs inside an MPX_Job and returns the data table.
--
--
-- Author:	divadsn
-- Date:	19/12/2026
--
--

MPX_GameData = MPX_GameData or {};

MPX_GameData.FORMAT			= "SWS2_Multiplayer.gamedata";
MPX_GameData.FORMAT_VERSION	= 1;

-- map fields that are only for the career mode, passenger info or announcements
MPX_GameData.SKIP_MAP_FIELDS = {
	cmGroups = true, cmRouteClosures = true, cmTakeoverStations = true, daisyNoTrainTexts = true,
	daisyTexts = true, daisyTypes = true, platformAnnouncements = true, virtualDepartures = true,
	_u4DataLayerInitialized = true,
};
MPX_GameData.SKIP_FIELDS	= { sourceId = true, _mt = true, controlCenter = true };
MPX_GameData.ENUMS			= { "EInterlockingType", "DayMask", "ETimetableDensityPriority", "EPlatformAimMode" };
-- the reference week for the day plans: Sunday 2026-01-04 first, as Lua's wday (the
-- game's timetables run by weekday: Timetable.shouldOperate checks the day mask only)
MPX_GameData.REFERENCE_SUNDAY = { year = 2026, month = 1, day = 4 };
-- the dates checked for timetables of their own (maps may register some by date): the
-- servers use the weekday plans outside of it
MPX_GameData.CALENDAR = { first = { year = 2025, month = 1, day = 1 }, days = 4017 };	-- to 2035-12-31

-- written first, in this order: the servers find the map by reading the file's start
MPX_GameData.HEADER_KEYS	= { "format", "version", "mapName", "levelName", "importedAt", "exportedBy", "gameVersion", "mapPlugin" };

local NULL = MPX_Json.NULL;
local array = MPX_Json.array;

local function log(fmt, ...)
	printf("[MPX][GameData] " .. fmt, ...);
end;

--- the game's real globals (mods run in a sandbox; its g_contentManager is a stand-in)
local function gameGlobal(name)
	local mt = getmetatable(_G);
	local game = mt ~= nil and mt.__index or nil;
	if type(game) == "table" then
		local v = rawget(game, name);
		if v ~= nil then
			return v;
		end;
	end;
	return _G[name];
end;

--- every registered data table of a type, hidden ones included: { contentName = table }
local function contents(contentType)
	local cm = gameGlobal("g_contentManager");
	local byType = cm ~= nil and rawget(cm, "dataTablesByContentType") or nil;
	if type(byType) ~= "table" then
		error("the content manager's data tables are not reachable");
	end;
	return byType[contentType] or {};
end;

-- ---------------------------------------------------------------------------
-- Converter: Lua values -> plain data
-- ---------------------------------------------------------------------------

local Converter = {};
Converter.__index = Converter;

function Converter.new()
	return setmetatable({
		stations		= {},		-- nameShort -> data
		timetables		= {},		-- id (string) -> data
		stopLists		= {},		-- id (string) -> list
		ttCount			= 0,
		stopCount		= 0,
		_ttIds			= {},		-- Lua table -> id
		_stopIds		= {},
		_stopByContent	= {},
		_stack			= {},
		_steps			= 0,
		unknownClasses	= {},
	}, Converter);
end;

--- class name of a class instance (or of a class table itself), else nil
local function classOf(t)
	local ok, name = pcall(function()
		if getmetatable(t) == nil or type(t.className) ~= "function" then
			return nil;
		end;
		return t.className();
	end);
	if ok and type(name) == "string" then
		return name;
	end;
	return nil;
end;

local function isClassTable(t)
	return rawget(t, "className") ~= nil;
end;

local function isInteger(n)
	return type(n) == "number" and n == math.floor(n);
end;

function Converter:tick()
	self._steps = self._steps + 1;
	if self._steps % 64 == 0 then
		MPX_Job.step();
	end;
end;

function Converter:value(v)
	local t = type(v);
	if t == "number" or t == "string" or t == "boolean" then
		return v;
	elseif t == "table" then
		return self:table(v);
	end;
	return NULL;		-- functions, userdata, threads
end;

function Converter:key(k)
	if type(k) == "table" then
		local cls = classOf(k);
		if cls == "Station" then
			return tostring(k.nameShort);
		end;
		return "<" .. (cls or "table") .. ">";
	elseif type(k) == "number" and isInteger(k) then
		return string.format("%d", k);
	elseif type(k) == "boolean" then
		return k and "True" or "False";		-- the format's spelling of boolean keys
	end;
	return tostring(k);
end;

function Converter:table(t)
	self:tick();
	local cls = classOf(t);
	if cls ~= nil and isClassTable(t) then
		return { ["$class"] = cls };		-- a class itself, not an instance
	end;
	if cls == "Station" then
		return { ["$station"] = self:station(t) };
	end;
	if cls == "Timetable" then
		return { ["$timetable"] = self:timetable(t) };
	end;
	if cls == "Vector3" or cls == "Vector2" then
		local out = array({ self:value(t.x), self:value(t.y) });
		if cls == "Vector3" then
			out[3] = self:value(t.z);
		end;
		return out;
	end;
	if self._stack[t] then
		return { ["$cycle"] = cls or "table" };
	end;
	self._stack[t] = true;
	local ok, out = pcall(self.plain, self, t);
	self._stack[t] = nil;
	if not ok then
		error(out, 0);
	end;
	if cls ~= nil then
		self.unknownClasses[cls] = (self.unknownClasses[cls] or 0) + 1;
		if not MPX_Json.isArray(out) then
			out["$class"] = cls;
		end;
	end;
	return out;
end;

function Converter:plain(t)
	-- keys 1..n only: an array
	local n, allIntegers = 0, true;
	for k in pairs(t) do
		n = n + 1;
		if not isInteger(k) then
			allIntegers = false;
		end;
	end;
	if n > 0 and allIntegers then
		local isSequence = true;
		for i = 1, n do
			if rawget(t, i) == nil then
				isSequence = false;
				break;
			end;
		end;
		if isSequence then
			local out = array({});
			for i = 1, n do
				out[i] = self:value(rawget(t, i));
			end;
			return out;
		end;
	end;
	local out = {};
	for k, v in pairs(t) do
		local ks = self:key(k);
		if not MPX_GameData.SKIP_FIELDS[ks] and type(v) ~= "function" then
			out[ks] = self:value(v);
		end;
	end;
	return out;
end;

function Converter:plainObject(t, stopsByRef)
	local out = {};
	for k, v in pairs(t) do
		local ks = self:key(k);
		if not MPX_GameData.SKIP_FIELDS[ks] and type(v) ~= "function" then
			if stopsByRef and ks == "stops" and type(v) == "table" then
				out[ks] = { ["$stops"] = self:stopList(v) };
			else
				out[ks] = self:value(v);
			end;
		end;
	end;
	return out;
end;

function Converter:station(t)
	local name = tostring(t.nameShort);
	if self.stations[name] == nil then
		self.stations[name] = NULL;			-- reserve: stations reference each other
		self.stations[name] = self:plainObject(t);
	end;
	return name;
end;

function Converter:timetable(t)
	local id = self._ttIds[t];
	if id ~= nil then
		return id;
	end;
	self.ttCount = self.ttCount + 1;
	id = self.ttCount;
	self._ttIds[t] = id;
	local data = self:plainObject(t, true);
	data.id = id;
	self.timetables[string.format("%d", id)] = data;
	return id;
end;

--- stop lists are stored once per distinct content (clones share or copy them)
function Converter:stopList(t)
	local id = self._stopIds[t];
	if id == nil then
		local value = self:value(t);
		local key = MPX_Json.encodeData(value, true);
		id = self._stopByContent[key];
		if id == nil then
			self.stopCount = self.stopCount + 1;
			id = self.stopCount;
			self._stopByContent[key] = id;
			self.stopLists[string.format("%d", id)] = value;
		end;
		self._stopIds[t] = id;
	end;
	return id;
end;

-- ---------------------------------------------------------------------------
-- Train compositions: length, vmax, vehicle names and the type's name
-- ---------------------------------------------------------------------------

function MPX_GameData.compositionTable()
	local vehicles = contents("railVehicle");
	local groups = contents("railVehicleGroup");

	local function find(name, prefix)
		return vehicles[name] or (prefix ~= nil and vehicles[prefix .. "." .. name] or nil);
	end;

	local measure;
	measure = function(name, prefix, depth)
		local v = find(name, prefix);
		if v == nil or depth > 4 then
			return nil, nil;
		end;
		if v.modName ~= nil then
			prefix = tostring(v.modName);
		end;
		if type(v.vehiclePool) == "table" then
			-- pool vehicles become one random member: use the longest
			local longest, vmax, any = nil, nil, false;
			for memberName in pairs(v.vehiclePool) do
				local length, memberVmax = measure(tostring(memberName), prefix, depth + 1);
				if length ~= nil then
					any = true;
					longest = math.max(longest or length, length);
					if memberVmax ~= nil and memberVmax ~= 0 then
						vmax = math.min(vmax or memberVmax, memberVmax);
					end;
				end;
			end;
			if not any then
				return nil, nil;
			end;
			return longest, vmax;
		end;
		if type(v.vehicles) == "table" then
			local total, vmax = 0, nil;
			for _, sub in pairs(v.vehicles) do
				local length, subVmax = measure(tostring(sub.contentName), prefix, depth + 1);
				if length == nil then
					return nil, nil;
				end;
				total = total + length;
				if vmax == nil then
					vmax = subVmax;
				elseif subVmax ~= nil and subVmax ~= 0 then
					vmax = math.min(vmax, subVmax);
				end;
			end;
			return total, vmax;
		end;
		return type(v.length) == "number" and v.length or nil, type(v.vmax) == "number" and v.vmax or nil;
	end;

	local out = {};
	for contentName, c in pairs(contents("trainComposition")) do
		local prefix = c.modName ~= nil and tostring(c.modName) or nil;
		local names = array({});
		if type(c.vehicles) == "table" then
			for _, v in pairs(c.vehicles) do
				table.insert(names, tostring(v.contentName));
			end;
		end;
		local total, complete, vmax = 0, #names > 0, nil;
		for _, name in ipairs(names) do
			local length, partVmax = measure(name, prefix, 0);
			if length == nil then
				complete = false;
			else
				total = total + length;
			end;
			if partVmax ~= nil and partVmax ~= 0 then
				vmax = math.min(vmax or partVmax, partVmax);
			end;
		end;
		-- as the vehicle selection names the type: "H97 / 01" (the composition's own title has the cars too)
		local group = nil;
		if c.vehicleGroup ~= nil then
			local name = tostring(c.vehicleGroup);
			group = groups[name] or (prefix ~= nil and groups[prefix .. "." .. name] or nil);
		end;
		out[tostring(contentName)] = {
			title		= group ~= nil and type(group.title) == "string" and group.title or NULL,
			vehicles	= names,
			length		= complete and math.floor(total * 100 + 0.5) / 100 or NULL,
			vmax		= vmax or NULL,
		};
		MPX_Job.step();
	end;
	return out;
end;

--- What the game draws by chance when it creates a composition, for the server to draw
--- instead: per composition a list, left to right (ControlCenter:getCompositionVehicleList)
---   { pick = { { name, weight, draws } } }				one car type of a pool vehicle
---   { unit = { pool, min, max, step }, draws }			the number of a multiple unit
---   { car = pool, numbers = { "419", ... } }				the number of a single car
--- Compositions without any draw are left out.
function MPX_GameData.drawTable()
	local vehicles = contents("railVehicle");
	local drawsOf;
	drawsOf = function(name, prefix, depth, out)
		local v = vehicles[name] or (prefix ~= nil and vehicles[prefix .. "." .. name] or nil);
		if v == nil or depth > 4 then
			return;
		end;
		if v.modName ~= nil then
			prefix = tostring(v.modName);
		end;
		if type(v.vehiclePool) == "table" then
			local options = array({});
			for member, weight in pairs(v.vehiclePool) do
				local draws = array({});
				drawsOf(tostring(member), prefix, depth + 1, draws);
				table.insert(options, { name = tostring(member), weight = weight, draws = draws });
			end;
			table.sort(options, function(a, b) return a.name < b.name; end);
			table.insert(out, { pick = options });
		elseif type(v.vehicles) == "table" then
			local draws = array({});
			for _, sub in ipairs(v.vehicles) do
				drawsOf(tostring(sub.contentName), prefix, depth + 1, draws);
			end;
			if v.isMultipleUnit and type(v.numberPoolMin) == "number" and type(v.numberPoolMax) == "number" then
				table.insert(out, { unit = { pool = tostring(v.numberPool or "all"), min = v.numberPoolMin, max = v.numberPoolMax,
					step = v.numberIncrement or 1 }, draws = draws });
			else
				for _, d in ipairs(draws) do
					table.insert(out, d);
				end;
			end;
		elseif type(v.vehicleNumber) == "table" and not v.vehicleNumber.useMultipleUnitNumber then
			local n = v.vehicleNumber;
			local numbers = array({});
			if type(n.poolValues) == "table" then
				for _, value in ipairs(n.poolValues) do
					table.insert(numbers, tostring(value));
				end;
			elseif type(n.poolValueMin) == "number" and type(n.poolValueMax) == "number" then
				for i = n.poolValueMin, n.poolValueMax do
					table.insert(numbers, string.format(n.poolFormat or "%d", i));
				end;
			end;
			if #numbers > 0 then
				table.insert(out, { car = tostring(n.poolName or "any"), numbers = numbers });
			end;
		end;
	end;

	local out = {};
	for contentName, c in pairs(contents("trainComposition")) do
		local draws = array({});
		for _, v in ipairs(type(c.vehicles) == "table" and c.vehicles or {}) do
			drawsOf(tostring(v.contentName), c.modName ~= nil and tostring(c.modName) or nil, 0, draws);
		end;
		if #draws > 0 then
			out[tostring(contentName)] = draws;
		end;
		MPX_Job.step();
	end;
	return out;
end;

-- ---------------------------------------------------------------------------
-- Day plans: the game's own day generation and dispatching (circulations, depot and
-- turnaround runs), with a temporary ControlCenter as the main menu's timetable mode
-- uses it. The timetables come from the map's registerTimetables(controlCenter, date),
-- as in the sandbox: a map may register other timetables on other dates (Hamburg adds
-- construction and service trains chosen by the date).
-- ---------------------------------------------------------------------------

local function noon(y, m, d)
	return os.time({ year = y, month = m, day = d, hour = 12, min = 0, sec = 0 });
end;

local function midnight(time)
	local t = os.date("*t", time);
	return os.time({ year = t.year, month = t.month, day = t.day, hour = 0, min = 0, sec = 0 });
end;

--- the map's own list for the calendar, in place of ControlCenter.setTimetableList
local function takeTimetableList(self, timetables)
	self.ttTemplates = {};
	for _, tt in pairs(timetables) do
		table.insert(self.ttTemplates, tt);
	end;
end;

--- a temporary ControlCenter with the timetables the map registers for a date (noon).
--- listOnly: without the game's setTimetableList and what mods hook onto it. Such a
--- hook may go through every timetable and write to the log, which is fine for the few
--- day plans but not for each of the calendar's thousands of days.
function MPX_GameData.registered(map, date, listOnly)
	local cc = ControlCenter:new(true);
	cc.setStationList = function(self, stations)
		self.stations = stations;		-- the real one initializes the platforms on the track
	end;
	if listOnly then
		cc.setTimetableList = takeTimetableList;
	end;
	map:registerTimetables(cc, date);
	return cc;
end;

--- Why the game would refuse a timetable (Timetable.validateTimetable, which a real
--- ControlCenter runs on registering), or nil. The platforms are the running map's: a
--- fresh map's stations have none (the level adds them to g_scenario.map's stations);
--- without a running map (tests) they are not checked.
function MPX_GameData.refusal(tt, liveStations)
	if tt.lastStopIndex == 0 then
		return "no stops";
	end;
	local cm = gameGlobal("g_contentManager");
	local any = false;
	for name in pairs(tt.trainCompositions or {}) do
		any = true;
		if cm ~= nil and cm:getDataTable("trainComposition", "", name) == nil then
			return "train composition " .. tostring(name) .. " not found";
		end;
	end;
	if not any then
		return "no train compositions";
	end;
	for k, stop in ipairs(tt.stops or {}) do
		if type(stop.departure) ~= "number" then
			return "stop " .. k .. " has no departure";
		end;
		if type(stop.station) ~= "table" then
			return "stop " .. k .. " has no station";
		end;
		local live = liveStations ~= nil and liveStations[stop.station.nameShort] or nil;
		if liveStations ~= nil and (live == nil or live:getPlatform(stop.platform) == nil) then
			return string.format("stop %d: station %s has no platform %s", k, tostring(stop.station.nameShort), tostring(stop.platform));
		end;
		if stop.abortHere then
			break;
		end;
	end;
	return nil;
end;

--- the running map's stations, when the level has given them platforms
function MPX_GameData.liveStations()
	local scenario = gameGlobal("g_scenario");
	local stations = scenario ~= nil and scenario.map ~= nil and scenario.map.stations or nil;
	if type(stations) ~= "table" then
		return nil;
	end;
	for _, station in pairs(stations) do
		if type(station.platforms) == "table" and next(station.platforms) ~= nil then
			return stations;
		end;
	end;
	return nil;
end;

--- drops the timetables the game would refuse. Returns { [timetable] = reason }.
function MPX_GameData.validate(cc)
	local liveStations = MPX_GameData.liveStations();
	local kept, refused = {}, {};
	for _, tt in ipairs(cc.ttTemplates) do
		local ok, why = pcall(MPX_GameData.refusal, tt, liveStations);
		if ok and why ~= nil then
			refused[tt] = why;
		else
			table.insert(kept, tt);
		end;
	end;
	cc.ttTemplates = kept;
	return refused;
end;

--- Days planned before and after the one a plan is made for.
---
--- The game plans yesterday, today and tomorrow in one go when a session starts. Its
--- depots start empty on the first of the three days, so the first nights are given other
--- depot tracks than the later ones, and the plans of two sessions a day apart put
--- different trains on the same track in the night between them. A server runs on and on:
--- it needs days that fit together. With more days before it the same dispatching settles
--- (after 4 days at most in Berlin and Hamburg): from then on every week is alike, and each
--- day fits the next.
MPX_GameData.PLAN_DAYS_BEFORE = 7;
MPX_GameData.PLAN_DAYS_AFTER = 1;

--- ControlCenter.regenerateTimetables with more days than the game's -1..1.
function MPX_GameData.generateDays(cc, y, m, d)
	local function day(i)
		return os.time({ year = y, month = m, day = d + i, hour = 0, min = 0, sec = 0 });
	end;
	cc.timetables = {};
	cc.timetablesByHour = {};
	cc.timetablesById = {};
	cc.ttDates = {};
	cc._suppressDispatchInfo = true;
	cc.depots = cc.depots or {};
	for _, depot in pairs(cc.depots) do
		depot:reset();
	end;
	for i = -MPX_GameData.PLAN_DAYS_BEFORE, MPX_GameData.PLAN_DAYS_AFTER do
		cc:generateTimetablesForDay(os.date("*t", day(i)), day(i));
	end;
	cc:applyClosures();
	cc:setupDispatch(day(-MPX_GameData.PLAN_DAYS_BEFORE), day(MPX_GameData.PLAN_DAYS_AFTER + 1));
end;

--- The trips of one day: the timetables registered for `regDate`, generated and
--- dispatched for the day of `planDate` (same weekday). A train that runs on over
--- midnight keeps its link to that trip, but not the days beyond. In the order of the
--- game's list (the map's templates one after the other): of the trips that are due at the
--- same time, its dispatcher sends the one first that it comes to first there
--- (ControlCenter.dispatchTrainsAsync). Returns the trips and the timetables the game would
--- refuse ({ [timetable] = reason }).
function MPX_GameData.planDay(mapClass, regDate, planDate)
	local map = mapClass:new();
	local cc = MPX_GameData.registered(map, regDate);
	local refused = MPX_GameData.validate(cc);
	local t = midnight(planDate);
	local date = os.date("*t", t);
	MPX_GameData.generateDays(cc, date.year, date.month, date.day);
	local out, places = {}, {};
	for place, tt in pairs(cc.timetables) do
		if tt:getDate() == t then
			table.insert(out, tt);
			places[tt] = place;
		else
			if tt.sourceTimetable ~= nil and tt.sourceTimetable:getDate() ~= t then
				tt.sourceTimetable = nil;
			end;
			if tt.followupTimetable ~= nil and tt.followupTimetable:getDate() ~= t then
				tt.followupTimetable = nil;
			end;
		end;
	end;
	table.sort(out, function(a, b) return places[a] < places[b]; end);
	return out, refused;
end;

-- ---------------------------------------------------------------------------
-- Signatures: equal strings for equal content (timetables, stop lists, ...), so the
-- trips the day plans share are stored once. Unequal content never gives equal
-- strings. Keys are sorted; a table met again inside itself is "C" (such strings are
-- not cached, they depend on the way in).
-- ---------------------------------------------------------------------------

local Signer = {};
Signer.__index = Signer;

-- links between the trips of one train: the circulation signature covers them
Signer.LINKS = { sourceTimetable = true, followupTimetable = true, isRegistered = true };

function Signer.new()
	return setmetatable({ cache = setmetatable({}, { __mode = "k" }), classByMt = {}, n = 0 }, Signer);
end;

function Signer:class(t)
	local mt = getmetatable(t);
	if mt == nil then
		return nil;
	end;
	local c = self.classByMt[mt];
	if c == nil then
		c = classOf(t) or false;
		self.classByMt[mt] = c;
	end;
	return c or nil;
end;

function Signer:value(v, stack)
	local tv = type(v);
	if tv == "string" then
		return "s" .. #v .. ":" .. v;
	elseif tv == "number" then
		return string.format("n%.17g", v);
	elseif tv == "boolean" then
		return v and "T" or "F";
	elseif tv == "table" then
		return self:table(v, stack);
	end;
	return "_";
end;

--- a timetable's own content, without its links to the train's other trips
function Signer:timetable(t, stack)
	return self:table(t, stack, Signer.LINKS);
end;

function Signer:table(t, stack, skip)
	if skip == nil then
		local cached = self.cache[t];
		if cached ~= nil then
			return cached;
		end;
	end;
	local cls = self:class(t);
	if cls == "Station" then
		return "S" .. tostring(t.nameShort);
	end;
	stack = stack or {};
	if stack[t] then
		self.cycles = (self.cycles or 0) + 1;		-- depends on where we came from
		return "C";
	end;
	if cls == "Timetable" and skip == nil then
		-- a timetable inside another (not a link of the train): its own content
		stack[t] = true;
		local s = "{tt " .. self:timetable(t, stack) .. "}";
		stack[t] = nil;
		return s;
	end;
	stack[t] = true;
	self.n = self.n + 1;
	if self.n % 256 == 0 then
		MPX_Job.step();
	end;
	local cyclesBefore = self.cycles or 0;
	-- sorted by key: pairs() order of equal tables can differ (keys that are objects)
	local entries = {};
	for k, v in pairs(t) do
		if type(v) ~= "function" and (skip == nil or not skip[k]) and not MPX_GameData.SKIP_FIELDS[k] then
			entries[#entries + 1] = self:value(k, stack) .. "=" .. self:value(v, stack);
		end;
	end;
	table.sort(entries);
	stack[t] = nil;
	local s = "{" .. (cls or "") .. table.concat(entries, ",") .. "}";
	if skip == nil and (self.cycles or 0) == cyclesBefore then
		self.cache[t] = s;
	end;
	return s;
end;

--- The train a trip belongs to: its trips from the first (sourceTimetable links) along
--- the followupTimetable links, and a signature of the whole train (each trip's content
--- and how it links to its neighbours). Nil when the links do not form a plain chain.
function Signer:circulation(trip)
	local root, seen = trip, { [trip] = true };
	while type(root.sourceTimetable) == "table" and not seen[root.sourceTimetable] do
		root = root.sourceTimetable;
		seen[root] = true;
	end;
	local members, pos = {}, nil;
	local tt, walked = root, {};
	while type(tt) == "table" and not walked[tt] do
		walked[tt] = true;
		members[#members + 1] = tt;
		if tt == trip then
			pos = #members;
		end;
		tt = tt.followupTimetable;
	end;
	if pos == nil then
		return nil;
	end;
	local parts = {};
	for i, m in ipairs(members) do
		local src = m.sourceTimetable;
		parts[#parts + 1] = (src == nil and "-") or (src == members[i - 1] and "<") or "?";
		parts[#parts + 1] = (type(tt) == "table" and i == #members) and ">loop" or "";
		parts[#parts + 1] = self:timetable(m);
		parts[#parts + 1] = "\n";
	end;
	return members, table.concat(parts);
end;

--- Converts a day plan's trips into ids. A trip whose whole train matches one of an
--- earlier plan's reuses that train's ids (index: train signature -> its trips).
function MPX_GameData.convertPlan(cv, signer, index, trips)
	local done = {};
	for _, trip in ipairs(trips) do
		if not done[trip] and cv._ttIds[trip] == nil then
			local members, key = signer:circulation(trip);
			if members ~= nil then
				for _, m in ipairs(members) do
					done[m] = true;
				end;
				local earlier = index[key];
				if earlier ~= nil then
					for i, m in ipairs(members) do
						cv._ttIds[m] = cv._ttIds[earlier[i]];
					end;
				else
					index[key] = members;
				end;
			end;
		end;
	end;
	local ids = array({});
	for _, tt in ipairs(trips) do
		table.insert(ids, cv:timetable(tt));
	end;
	-- every trip of a new train gets its id now, so later plans can reuse them
	for key, members in pairs(index) do
		if cv._ttIds[members[1]] == nil then
			for _, m in ipairs(members) do
				cv:timetable(m);
			end;
		end;
	end;
	return ids;
end;

--- What a map registers on a date, as a string: equal strings mean the same day plan
--- (with the weekday). The map's own timetables (own: timetable -> index in
--- map.timetables) count by position, others by content. What a mod changes in the
--- registered timetables is not seen here, only in the day plans.
function MPX_GameData.registrationKey(signer, map, own, date)
	local cc = MPX_GameData.registered(map, date, true);
	local parts, nextOwn = {}, 1;
	for _, tt in ipairs(cc.ttTemplates) do
		local i = own[tt];
		if i ~= nil and i == nextOwn then
			nextOwn = nextOwn + 1;			-- the usual case: the map's list in order
		elseif i ~= nil then
			parts[#parts + 1] = "#" .. i;
		else
			parts[#parts + 1] = signer:timetable(tt);
		end;
	end;
	return os.date("*t", date).wday .. "|" .. (nextOwn - 1) .. "|" .. table.concat(parts, ",");
end;

-- ---------------------------------------------------------------------------
-- The export
-- ---------------------------------------------------------------------------

--- the map's data table: the running scenario's
function MPX_GameData.mapContent()
	local scenario = gameGlobal("g_scenario");
	local content = scenario ~= nil and scenario.gameConfig ~= nil and scenario.gameConfig.map or nil;
	if type(content) == "table" and content.class ~= nil then
		return content;
	end;
	local name = scenario ~= nil and scenario.mapName or nil;
	for contentName, c in pairs(contents("map")) do
		if contentName == name then
			return c;
		end;
	end;
	return nil;
end;

--- Runs inside an MPX_Job. state: { progress(text) }. Returns the data and a summary.
function MPX_GameData:run(state)
	local content = MPX_GameData.mapContent();
	if content == nil then
		error("the running map's data table was not found");
	end;
	local cv = Converter.new();
	local warnings = array({});

	state.progress("train compositions");
	local compositions = MPX_GameData.compositionTable();
	local compositionDraws = MPX_GameData.drawTable();

	-- which timetables the map registers on each date of the calendar
	state.progress("calendar");
	local signer = Signer.new();
	local scanMap = content.class:new();
	local own = {};
	for i, tt in ipairs(scanMap.timetables or {}) do
		own[tt] = i;
	end;
	local ref = MPX_GameData.REFERENCE_SUNDAY;
	local refDates, refKeys = {}, {};
	for wday = 1, 7 do
		refDates[wday] = noon(ref.year, ref.month, ref.day + wday - 1);
		refKeys[wday] = MPX_GameData.registrationKey(signer, scanMap, own, refDates[wday]);
	end;
	local cal = MPX_GameData.CALENDAR;
	local calendarDays = array({});
	local variants = {};			-- registration key -> { index, wday, date }
	local variantList = {};
	for i = 0, cal.days - 1 do
		local date = noon(cal.first.year, cal.first.month, cal.first.day + i);
		local wday = os.date("*t", date).wday;
		local key = MPX_GameData.registrationKey(signer, scanMap, own, date);
		local planIndex = 0;
		if key ~= refKeys[wday] then
			local v = variants[key];
			if v == nil then
				v = { index = #variantList + 1, wday = wday, date = date };
				variants[key] = v;
				variantList[v.index] = v;
			end;
			planIndex = v.index;
		end;
		calendarDays[i + 1] = planIndex;
		MPX_Job.step();
	end;
	variants = nil;

	-- the weekday plans (the reference week), then the dates whose timetables differ,
	-- each planned on the reference week's day of its weekday: the trips they share
	-- with the weekday plan (whole trains alike) are stored once
	local days = {};
	local dayPlans = {};
	local trainIndex = {};
	local refused = {};			-- reason -> true
	local function plan(what, regDate, planDate)
		-- the day planning itself cannot be split over frames
		local ok, trips, dropped = MPX_Job.atomic(MPX_GameData.planDay, content.class, regDate, planDate);
		if not ok then
			error(string.format("day plan %s: %s", what, tostring(trips)), 0);
		end;
		for tt, why in pairs(dropped or {}) do
			local id = tostring(tt.line) .. " " .. tostring(tt.departureTime);
			pcall(function() id = tt:getDebugId(); end);
			refused[string.format("the game refuses timetable %s: %s", id, why)] = true;
		end;
		local ids = MPX_GameData.convertPlan(cv, signer, trainIndex, trips);
		MPX_Job.step();
		return ids;
	end;
	for wday = 1, 7 do
		local what = os.date("%Y-%m-%d", refDates[wday]);
		state.progress(string.format("day plan %d/7 (%s)", wday, what));
		local ids = plan(what, refDates[wday], refDates[wday]);
		dayPlans[string.format("%d", wday)] = ids;
		days[wday] = #ids;
	end;
	local variantPlans = {};
	for i, v in ipairs(variantList) do
		local what = os.date("%Y-%m-%d", v.date);
		state.progress(string.format("dated plan %d/%d (%s)", i, #variantList, what));
		variantPlans[string.format("%d", i)] = plan(what, v.date, refDates[v.wday]);
	end;
	local calendar = nil;			-- none: every date runs its weekday plan
	if #variantList > 0 then
		calendar = {
			first	= string.format("%04d-%02d-%02d", cal.first.year, cal.first.month, cal.first.day),
			days	= calendarDays,
			plans	= variantPlans,
		};
	end;
	local reasons = {};
	for text in pairs(refused) do
		table.insert(reasons, text);
	end;
	table.sort(reasons);
	for _, text in ipairs(reasons) do
		table.insert(warnings, text);
	end;

	state.progress("timetables and stations");
	local luaMap = content.class:new();
	local schedule = array({});
	for _, tt in ipairs(luaMap.timetables or {}) do
		table.insert(schedule, cv:timetable(tt));
	end;
	cv:value(luaMap.stations);

	local extra = {};
	for k, v in pairs(luaMap) do
		local key = cv:key(k);
		if not MPX_GameData.SKIP_MAP_FIELDS[key] and key ~= "timetables" and key ~= "stations" and type(v) ~= "function" then
			extra[key] = cv:value(v);
		end;
	end;

	-- InterlockingManager.setup: names are looked up as given or with the map's mod prefix
	state.progress("interlockings");
	local config = type(extra.interlockingConfig) == "table" and extra.interlockingConfig or {};
	local prefix = content.modName ~= nil and tostring(content.modName) or nil;
	local function named(cname, name)
		return type(name) == "string" and (cname == name or (prefix ~= nil and cname == prefix .. "." .. name));
	end;
	local systemName = config.system;
	local wanted = type(config.interlockings) == "table" and config.interlockings or {};
	local system, interlockings = NULL, {};
	for cname, c in pairs(contents("interlockingSystem")) do
		if named(cname, systemName) then
			system = cv:value(c);
		end;
	end;
	local found = 0;
	for cname, c in pairs(contents("interlocking")) do
		for _, name in ipairs(wanted) do
			if named(cname, name) and interlockings[name] == nil then
				interlockings[name] = cv:value(c);
				found = found + 1;
			end;
		end;
	end;
	for _, name in ipairs(wanted) do
		if interlockings[name] == nil then
			table.insert(warnings, string.format("interlocking %s not found", tostring(name)));
		end;
	end;

	-- compositions the timetables use but without a length
	local used = {};
	for _, t in pairs(cv.timetables) do
		if type(t.trainCompositions) == "table" then
			for name in pairs(t.trainCompositions) do
				used[name] = true;
			end;
		end;
	end;
	local missing = {};
	for name in pairs(used) do
		if compositions[name] == nil or compositions[name].length == NULL then
			table.insert(missing, name);
		end;
	end;
	table.sort(missing);
	for _, name in ipairs(missing) do
		table.insert(warnings, string.format("composition %s has no length", name));
	end;
	-- MPX_Main only counts them on screen and sends the player here
	for _, text in ipairs(warnings) do
		log("warning: %s", text);
	end;

	local lines = {};
	for key, value in pairs(extra) do
		if type(value) == "table" and value["$timetable"] ~= nil then
			lines[key] = value["$timetable"];
		end;
	end;
	for key in pairs(lines) do
		extra[key] = nil;
	end;

	local enums = {};
	for _, name in ipairs(MPX_GameData.ENUMS) do
		local v = gameGlobal(name);
		if v ~= nil then
			enums[name] = cv:value(v);
		end;
	end;

	local mapPlugin = NULL;
	if content.modName ~= nil then
		mapPlugin = { kind = "mod", name = (tostring(content.modName):gsub("^mods%.", "")) };
	elseif content.dlcName ~= nil then
		mapPlugin = { kind = "game", name = tostring(content.dlcName) };
	end;

	local data = {
		format				= MPX_GameData.FORMAT,
		version				= MPX_GameData.FORMAT_VERSION,
		mapName				= tostring(content.contentName),
		levelName			= tostring(content.levelName),
		importedAt			= os.date("%Y-%m-%dT%H:%M:%S"),
		exportedBy			= "SWS2_MultiplayerServerExport " .. tostring(MPX_Main ~= nil and MPX_Main.VERSION or "?"),
		gameVersion			= gameGlobal("g_buildVersion") ~= nil and tostring(gameGlobal("g_buildVersion")) or NULL,
		mapPlugin			= mapPlugin,
		map					= extra,
		lines				= lines,
		stations			= cv.stations,
		schedule			= schedule,
		dayPlans			= dayPlans,
		calendar			= calendar,
		compositions		= compositions,
		compositionDraws	= compositionDraws,
		timetables			= cv.timetables,
		stopLists			= cv.stopLists,
		interlockingSystem	= system,
		interlockings		= interlockings,
		enums				= enums,
		warnings			= warnings,
	};
	local stationCount = 0;
	for _ in pairs(cv.stations) do
		stationCount = stationCount + 1;
	end;
	return data, {
		timetables		= cv.ttCount,
		stopLists		= cv.stopCount,
		stations		= stationCount,
		days			= days,
		datedPlans		= #variantList,
		interlockings	= found,
		warnings		= #warnings,
	};
end;
