--
--
-- SubwaySim 2 Multiplayer
-- Module MPX_MapExport.lua
--
-- The track part of the server export. The server cannot compute track
-- geometry itself (SimuverseRail does that in native code), so the game exports what
-- the RailwaySystem knows:
--   segments  directed track segments: length, reverse id, successors, control
--             points, channel values (speed limits, operation mode, third rail,
--             tunnel) and sampled geometry
--   signals   static signals: class, position on the track, speed limit, and
--             the departing routes found by the signal pathfinding
--   stations  platforms with their track path and aim points, and where a train of a
--             given length stops (the game's Station:getPlatformAimSegment: stop boards,
--             the map's aim offset)
--   switches  RailwaySystem.getSwitchStates() as found
--
-- MPX_MapExport.run(state) runs inside an MPX_Job and returns the data table;
-- MPX_Main saves it as MP_Map_<mapName>.lua (JSON despite the extension:
-- File.saveSettings always appends .lua).
--
--
-- Author:	divadsn
-- Date:	15/12/2026
--
--

MPX_MapExport = MPX_MapExport or {};

MPX_MapExport.FORMAT			= "SWS2_Multiplayer.map";
MPX_MapExport.FORMAT_VERSION	= 1;
MPX_MapExport.SAMPLE_STEP		= 10;	-- metres between geometry samples
MPX_MapExport.CHANNELS			= { "SpeedLimit", "SpeedLimit_Signal", "OperationMode", "ThirdRail", "Tunnel" };

local function log(fmt, ...)
	printf("[MPX][MapExport] " .. fmt, ...);
end;

function MPX_MapExport.toJson(v)
	return MPX_Json.encodeSorted(v);
end;

-- ---------------------------------------------------------------------------
-- Helpers
-- ---------------------------------------------------------------------------

local function round(n, digits)
	if type(n) ~= "number" then
		return n;
	end;
	local m = 10 ^ (digits or 3);
	return math.floor(n * m + 0.5) / m;
end;

local function vec(v)
	if v == nil then
		return nil;
	end;
	return { round(v.x, 2), round(v.y, 2), v.z ~= nil and round(v.z, 2) or nil };
end;

--- calls fn and counts failures instead of aborting the whole export
local function try(state, what, fn, ...)
	local ok, a, b, c = pcall(fn, ...);
	if not ok then
		state.errors = state.errors + 1;
		if state.errors <= 20 then
			log("%s failed: %s", what, tostring(a));
		end;
		return nil;
	end;
	return a, b, c;
end;

local function channelValue(v)
	return tonumber(v) or (v ~= nil and tostring(v) or nil);
end;

-- ---------------------------------------------------------------------------
-- Export steps
-- ---------------------------------------------------------------------------

--- the directed segment ids of the whole network (both directions, each once)
function MPX_MapExport:collectSegments(state)
	local worldMin, worldMax = try(state, "getBounds", RailwaySystem.getBounds);
	if worldMin == nil then
		error("could not read the railway bounds");
	end;
	state.bounds = { min = vec(worldMin), max = vec(worldMax) };

	local margin = 1000;
	local lower = Vector2:new(worldMin.x - margin, worldMin.y - margin);
	local upper = Vector2:new(worldMax.x + margin, worldMax.y + margin);
	local ids = try(state, "getSegmentIds", RailwaySystem.getSegmentIds, lower, upper) or {};

	-- getSegmentIds may list one or both directions; queue both, each once
	local queue, seen = {}, {};
	for _, id in ipairs(ids) do
		if not seen[id] then
			seen[id] = true;
			table.insert(queue, id);
		end;
		local flipped = try(state, "flipSegment", RailwaySystem.flipSegment, id, 0);
		if flipped ~= nil and not seen[flipped] then
			seen[flipped] = true;
			table.insert(queue, flipped);
		end;
	end;
	if #queue == 0 then
		error("no track segments found");
	end;
	return queue;
end;

function MPX_MapExport:exportSegment(state, id)
	local length = try(state, "getSegmentLength", RailwaySystem.getSegmentLength, id);
	if length == nil then
		return;
	end;
	local reverse = try(state, "flipSegment", RailwaySystem.flipSegment, id, 0);
	local cp1, cp2 = try(state, "getControlPoints", RailwaySystem.getControlPoints, id);

	local seg = {
		id		= id,
		length	= round(length, 3),
		reverse	= reverse,
		next	= try(state, "getNextSegments", RailwaySystem.getNextSegments, id) or {},
		cp		= { cp1, cp2 },
		channels = {},
	};
	-- tracks crossing this one (route sections lock them: RouteSection.findPartialSegments)
	if RailwaySystem.getIntersectingSegments ~= nil then
		seg.crossing = try(state, "getIntersectingSegments", RailwaySystem.getIntersectingSegments, id) or {};
	end;

	-- channel values: value at the start plus every change along the segment
	for _, channel in ipairs(MPX_MapExport.CHANNELS) do
		local startValue = try(state, "getChannelValueNumber " .. channel, RailwaySystem.getChannelValueNumber, channel, id, 0);
		local distances, values = try(state, "getChannelValueChangePositions " .. channel,
			RailwaySystem.getChannelValueChangePositions, channel, { id }, 0, length);
		local changes = {};
		if distances ~= nil and values ~= nil then
			for i = 1, #distances do
				table.insert(changes, { round(distances[i], 3), channelValue(values[i]) });
			end;
		end;
		if startValue ~= nil or #changes > 0 then
			seg.channels[channel] = { start = channelValue(startValue), changes = changes };
		end;
	end;

	-- geometry once per physical segment (the reverse direction mirrors it)
	if reverse == nil or id < reverse then
		local points = {};
		local step = MPX_MapExport.SAMPLE_STEP;
		local count = math.max(1, math.ceil(length / step));
		for i = 0, count do
			local distance = math.min(length, i * length / count);
			local location = try(state, "getLocation", RailwaySystem.getLocation, id, distance);
			if location ~= nil then
				table.insert(points, vec(location));
			end;
		end;
		seg.points = points;
		seg.radius = round(try(state, "getSegmentRadius", RailwaySystem.getSegmentRadius, id, 0.5 * length), 1);
	end;

	table.insert(state.segments, seg);
end;

-- ---------------------------------------------------------------------------
-- Route speed probe: what speed limit a main signal shows for a route. Each map and
-- mod brings its own signal scripts (onRouteSet picks the aspect), so instead of
-- copying their rules into the server, the export asks every route signal itself: its
-- onRouteSet runs with a stand-in route section for a range of route signal speeds,
-- and with a stand-in interlocking for each aspect, and records the aspect shown and
-- the resulting getSpeedLimit(). The signal is put back as it was afterwards.
-- ---------------------------------------------------------------------------

MPX_MapExport.PROBE_SPEEDS = { 10, 15, 20, 25, 30, 35, 40, 45, 50, 55, 60, 65, 70, 75, 80, 90, 100, 120 };

local NOOP = function() end;

local function isMethodName(k)
	return type(k) == "string" and (k:match("^get%u") or k:match("^set%u") or k:match("^is%u") or k:match("^has%u")
		or k:match("^on%u") or k:match("^update%u") or k:match("^can%u")) ~= nil;
end;

--- a RouteSection stand-in: the route's signal speed, no timetable limit, on sight or not
local function probeSection(speed, onSight)
	local methods = {
		getSignalSpeedLimit		= function() return speed; end,
		getTimetableSpeedLimit	= function() return nil; end,
		getRequiresOnSight		= function() return onSight == true; end,
	};
	return setmetatable({ isMPProbe = true }, { __index = function(_, k)
		return methods[k] or (isMethodName(k) and NOOP or nil);
	end });
end;

--- an interlocking stand-in whose route for any section shows `aspectName`
local function probeInterlocking(aspectName)
	local route = { name = "MP probe", aspect = aspectName };
	return setmetatable({
		hasRoutes			= function() return true; end,
		getAspectForSection	= function() return aspectName, route; end,
	}, { __index = function(_, k) return isMethodName(k) and NOOP or nil; end });
end;

--- {aspect name, speed limit} the signal shows for a route, or nil if it showed nothing
local function probeCase(signal, probe, speed, aspectName, freeBlocks, onSight)
	probe.interlocking = aspectName ~= nil and probeInterlocking(aspectName) or nil;
	probe.freeBlocks = freeBlocks;
	probe.shown = nil;
	pcall(signal.onRouteSet, signal, probeSection(speed, onSight));
	if probe.shown == nil then
		return nil;
	end;
	local ok, limit = pcall(signal.getSpeedLimit, signal);
	return { probe.shown, ok and tonumber(limit) or nil };
end;

local function probeSpeeds(signal, probe, speeds, freeBlocks)
	local rows = {};
	for _, v in ipairs(speeds) do
		local r = probeCase(signal, probe, v, nil, freeBlocks);
		if r ~= nil then
			table.insert(rows, { v, r[1], r[2] });
		end;
	end;
	return probeCase(signal, probe, nil, nil, freeBlocks), rows;
end;

--- Does the game run this departing route on sight whatever the train? Its own RouteSection
--- answers: the route's signals and the markers on it decide (RouteSection.initialize,
--- getRequiresOnSight). Never registered, so nothing is set or locked.
---@return boolean onSight, number|nil speed the route's signal speed then
function MPX_MapExport.isOnSight(route)
	if RouteSection == nil or route.sourceTrigger == nil or route.targetTrigger == nil then
		return false;
	end;
	local ok, onSight, speed = pcall(function()
		local section = RouteSection:new(route.sourceTrigger, route.targetTrigger, nil, route.route);
		if not section:initialize(true) then
			return false;
		end;
		section.useOnSight = section.forceOnSight;		-- as canSetRoute
		if not section:getRequiresOnSight() then
			return false;
		end;
		return true, section:getSignalSpeedLimit();
	end);
	return ok and onSight == true, ok and tonumber(speed) or nil;
end;

--- the route speeds of a main signal: { free = {aspect, limit} (no route speed),
--- speeds = { {route speed, aspect, limit}, ... }, interlocking = { aspect = limit },
--- oneBlock = { free, speeds } (self-block signal with one free block, if different),
--- onSight = {aspect, limit} for a train on sight }
---@param onSightRoutes table|nil route index -> { speed }: gets `shown` = {aspect, limit}
function MPX_MapExport.probeRouteSpeeds(signal, speeds, onSightRoutes)
	if type(signal.onRouteSet) ~= "function" or type(signal.showAspect) ~= "function"
		or type(signal.getSpeedLimit) ~= "function" or type(signal.aspects) ~= "table" then
		return nil;
	end;
	local saved = {};
	for k, v in pairs(signal) do
		saved[k] = v;
	end;
	local cc = g_controlCenter;
	local ownGetInterlocking = rawget(cc, "getInterlocking");
	local realShowAspect = signal.showAspect;
	local realFreeBlocks = signal.getAutoBlockFreeBlocks;
	local probe = {};

	signal.showAspect = function(self, name, ...)
		probe.shown = name;
		return realShowAspect(self, name, ...);
	end;
	if realFreeBlocks ~= nil then
		signal.getAutoBlockFreeBlocks = function(...)
			if probe.freeBlocks ~= nil then
				return probe.freeBlocks;
			end;
			return realFreeBlocks(...);
		end;
	end;
	cc.getInterlocking = function() return probe.interlocking; end;

	local result = {};
	local ok, err = pcall(function()
		result.free, result.speeds = probeSpeeds(signal, probe, speeds, 2);
		local interlocking = {};
		for name, aspect in pairs(signal.aspects) do
			if type(aspect) == "table" and aspect.aspect ~= Signal_AspectType.Stop then
				local r = probeCase(signal, probe, nil, tostring(name), 2);
				-- only where the signal follows the interlocking's aspect
				if r ~= nil and r[1] == name then
					interlocking[tostring(name)] = r[2];
				end;
			end;
		end;
		if next(interlocking) ~= nil then
			result.interlocking = interlocking;
		end;
		result.onSight = probeCase(signal, probe, nil, nil, 2, true);
		for _, route in pairs(onSightRoutes or {}) do
			route.shown = probeCase(signal, probe, route.speed, nil, 2, true);
		end;
		if realFreeBlocks ~= nil and signal.getIsAutoBlockEnabled ~= nil and signal:getIsAutoBlockEnabled() then
			local free, rows = probeSpeeds(signal, probe, speeds, 1);
			if MPX_MapExport.toJson({ free, rows }) ~= MPX_MapExport.toJson({ result.free, result.speeds }) then
				result.oneBlock = { free = free, speeds = rows };
			end;
		end;
	end);

	-- put everything back: fields, the control center, the aspect shown
	cc.getInterlocking = ownGetInterlocking;
	local added = {};
	for k in pairs(signal) do
		if saved[k] == nil then
			table.insert(added, k);
		end;
	end;
	for _, k in ipairs(added) do
		signal[k] = nil;
	end;
	if saved.currentAspect ~= nil then
		pcall(realShowAspect, signal, saved.currentAspect, saved.aspect_signalSpeedOverride, saved.aspect_ttSpeedOverride);
	end;
	for k, v in pairs(saved) do
		signal[k] = v;
	end;

	if not ok then
		return nil, err;
	end;
	if result.free == nil and #result.speeds == 0 and result.interlocking == nil then
		return nil;
	end;
	return result;
end;

function MPX_MapExport:exportSignals(state)
	local result = {};
	local signals = try(state, "getStaticSignals", g_controlCenter.getStaticSignals, g_controlCenter) or {};

	-- probe speeds: the grid plus every signal speed the map uses
	local speeds, seen = {}, {};
	for _, v in ipairs(MPX_MapExport.PROBE_SPEEDS) do
		seen[v] = true;
		table.insert(speeds, v);
	end;
	for _, signal in pairs(signals) do
		local v = signal.getSignalSpeedLimit ~= nil and tonumber(try(state, "getSignalSpeedLimit", signal.getSignalSpeedLimit, signal)) or nil;
		if v ~= nil and v > 0 and v < 999 and not seen[v] then
			seen[v] = true;
			table.insert(speeds, v);
		end;
	end;
	table.sort(speeds);
	state.probed, state.probeFailed = 0, 0;

	for persistentId, signal in pairs(signals) do
		local entry = {
			id			= tostring(persistentId),
			name		= signal.name,
			class		= try(state, "className", signal.className),
			segment		= signal.segmentId,
			distance	= round(signal.distanceAlongSegment, 3),
			location	= vec(signal.location),
			angle		= round(signal.angle, 1),
		};
		if signal.getSpeedLimit ~= nil then
			entry.speedLimit = try(state, "getSpeedLimit", signal.getSpeedLimit, signal);
		end;
		-- which train speed limit passing it sets (SpeedLimitType: 1 Signal, 2 Sign, 3 TempSign)
		if signal.getSpeedLimitType ~= nil then
			entry.limitType = try(state, "getSpeedLimitType", signal.getSpeedLimitType, signal);
		end;
		-- a higher limit counts from the first bogie on (BaseSignal.onTrainHasPassed)
		if signal.immediateSpeedLimitIncrease then
			entry.limitImmediate = true;
		end;
		-- a sign that ends every other limit (SpeedLimitSignal.applySupersedingLimit)
		if signal.supersedesAllLimits then
			entry.limitSupersedes = true;
		end;
		-- what the signal speed of a route depends on (mp-server: signalspeed.rs)
		if signal.getSignalSpeedLimit ~= nil then
			entry.signalSpeedLimit = try(state, "getSignalSpeedLimit", signal.getSignalSpeedLimit, signal);
		end;
		if signal.isShuntingOnly then
			entry.shuntingOnly = true;
		end;
		if type(signal.aspects) == "table" then
			local aspects = {};
			for name, aspect in pairs(signal.aspects) do
				if type(aspect) == "table" then
					aspects[tostring(name)] = { speed = aspect.speedLimit, type = aspect.aspect, speedAI = tonumber(aspect.speedLimitAI) };
				end;
			end;
			entry.aspects = aspects;
		end;
		-- how much the game avoids a way past it (RoutingPrioritySignal)
		if signal.getRoutingPriority ~= nil then
			local priority = tonumber(try(state, "getRoutingPriority", signal.getRoutingPriority, signal));
			if priority == math.huge then
				entry.routingClosed = true;
			elseif priority ~= nil and priority ~= 0 then
				entry.routingPriority = priority;
			end;
		end;
		if signal.getIsAutoBlockEnabled ~= nil then
			entry.autoBlock = try(state, "getIsAutoBlockEnabled", signal.getIsAutoBlockEnabled, signal) and true or false;
		end;
		if signal.canTerminateRoute ~= nil then
			entry.terminatesRoute = try(state, "canTerminateRoute", signal.canTerminateRoute, signal) and true or false;
		end;
		-- one that counts for shunting trains only (MainSignal.isRelevantForFilter)
		if signal.isRelevantForFilter ~= nil and not try(state, "isRelevantForFilter", signal.isRelevantForFilter, signal, { shuntingMode = false })
				and try(state, "isRelevantForFilter", signal.isRelevantForFilter, signal, { shuntingMode = true }) then
			entry.forShunting = true;
		end;
		local routes, onSightRoutes = {}, {};
		for i, route in ipairs(signal.departingRoutes or {}) do
			local onSight, speed = MPX_MapExport.isOnSight(route);
			if onSight then
				onSightRoutes[i] = { speed = speed };
			end;
			local target = route.targetTrigger and route.targetTrigger.signal;
			table.insert(routes, {
				target		= target and tostring(target.persistentId) or nil,
				segments	= route.route,
				targetDistance = route.targetTrigger and round(route.targetTrigger.distance, 3) or nil,
				length		= round(route.routeLength, 3),
				priority	= route.routePriority,
				shunting	= route.isShunting and true or false,
			});
		end;
		entry.routes = routes;
		if #routes > 0 then
			-- no yield while the signal and the control center are patched
			local ok, probed, err = MPX_Job.atomic(MPX_MapExport.probeRouteSpeeds, signal, speeds, onSightRoutes);
			if ok and probed ~= nil then
				entry.routeSpeeds = probed;
				state.probed = state.probed + 1;
				for i, route in pairs(onSightRoutes) do
					routes[i].onSight = route.shown;
				end;
			elseif not ok or err ~= nil then
				state.probeFailed = state.probeFailed + 1;
				if state.probeFailed <= 10 then
					log("route speed probe of %s failed: %s", tostring(signal.name), tostring(ok and err or probed));
				end;
			end;
		end;
		if signal.turnaroundTrigger ~= nil and signal.turnaroundTrigger.signal ~= nil then
			entry.turnaround = {
				target = tostring(signal.turnaroundTrigger.signal.persistentId),
				length = round(signal.turnaroundTrackLength, 3),
			};
		end;
		table.insert(result, entry);
		MPX_Job.step();
	end;
	table.sort(result, function(a, b) return a.id < b.id; end);
	return result;
end;

MPX_MapExport.STOP_LENGTH_MIN	= 10;	-- train lengths (m) asked for the stop points
MPX_MapExport.STOP_LENGTH_MAX	= 250;

--- Where the game stops a train of each length at a platform, for one direction:
--- { {fromLength, toLength, segment, distance}, ... } in 1 m steps, equal neighbours
--- merged; nil when every length stops at the aim point (no stop boards, no offset).
function MPX_MapExport.stopPoints(station, number, direction, platform)
	local aimSegment = platform.aimSegments ~= nil and platform.aimSegments[direction] or nil;
	local aimDistance = platform.aimDistances ~= nil and platform.aimDistances[direction] or nil;
	if aimSegment == nil or aimDistance == nil or station.getPlatformAimSegment == nil then
		return nil;
	end;
	local ranges, differs = {}, false;
	for length = MPX_MapExport.STOP_LENGTH_MIN, MPX_MapExport.STOP_LENGTH_MAX do
		local ok, segment, distance = pcall(station.getPlatformAimSegment, station, number, direction, length);
		if not ok or segment == nil or distance == nil then
			return nil;
		end;
		distance = round(distance, 3);
		if segment ~= aimSegment or math.abs(distance - aimDistance) > 0.01 then
			differs = true;
		end;
		local last = ranges[#ranges];
		if last ~= nil and last[3] == segment and last[4] == distance then
			last[2] = length;
		else
			table.insert(ranges, { length, length, segment, distance });
		end;
	end;
	return differs and ranges or nil;
end;

function MPX_MapExport:exportStations(state)
	local result = {};
	local stations = g_scenario.map ~= nil and g_scenario.map.stations or {};
	for nameShort, station in pairs(stations) do
		local platforms = {};
		for number, platform in pairs(station.platforms or {}) do
			table.insert(platforms, {
				number			= tostring(number),
				segments		= platform.segments,
				sourceDistance	= round(platform.sourceDistance, 3),
				targetDistance	= round(platform.targetDistance, 3),
				length			= round(platform.length, 3),
				aimSegments		= platform.aimSegments,
				aimDistances	= platform.aimDistances and { round(platform.aimDistances[1], 3), round(platform.aimDistances[2], 3) } or nil,
				centerSegment	= platform.centerSegment,
				centerDistance	= round(platform.centerDistance, 3),
				platformBegin	= vec(platform.platformBegin),
				platformEnd		= vec(platform.platformEnd),
				stopPoints		= {
					MPX_MapExport.stopPoints(station, number, 1, platform) or false,
					MPX_MapExport.stopPoints(station, number, 2, platform) or false,
				},
			});
		end;
		table.sort(platforms, function(a, b) return a.number < b.number; end);
		table.insert(result, {
			nameShort	= tostring(nameShort),
			nameFull	= station.nameFull,
			isHidden	= station.isHidden and true or false,
			platforms	= platforms,
		});
		MPX_Job.step();
	end;
	table.sort(result, function(a, b) return a.nameShort < b.nameShort; end);
	return result;
end;

--- Runs inside an MPX_Job. state: { mapName, errors, progress(text) }. Returns the data.
function MPX_MapExport:run(state)
	state.errors = state.errors or 0;
	state.segments = {};
	local queue = self:collectSegments(state);
	state.progress(string.format("track: %d directed segments", #queue));
	for i, id in ipairs(queue) do
		self:exportSegment(state, id);
		if i % 20 == 0 then
			MPX_Job.step();
		end;
	end;
	table.sort(state.segments, function(a, b) return a.id < b.id; end);

	state.progress("signals and route speeds");
	local signals = self:exportSignals(state);
	state.progress("stations and stop points");
	local stations = self:exportStations(state);
	local switchStates = try(state, "getSwitchStates", RailwaySystem.getSwitchStates);

	return {
		format		= MPX_MapExport.FORMAT,
		version		= MPX_MapExport.FORMAT_VERSION,
		mapName		= state.mapName,
		bounds		= state.bounds,
		sampleStep	= MPX_MapExport.SAMPLE_STEP,
		channels	= MPX_MapExport.CHANNELS,
		segments	= state.segments,
		signals		= signals,
		stations	= stations,
		switchStates = switchStates,
		errors		= state.errors,
		exporter	= MPX_Main ~= nil and MPX_Main.VERSION or nil,
	}, {
		segments	= #state.segments,
		signals		= #signals,
		probed		= state.probed or 0,
		probeFailed	= state.probeFailed or 0,
		stations	= #stations,
	};
end;
