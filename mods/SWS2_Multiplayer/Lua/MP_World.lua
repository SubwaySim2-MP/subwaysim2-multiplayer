--
--
-- SubwaySim 2 Multiplayer
-- Module MP_World.lua
--
-- Client copy of the server's world: world clock and the AI trains the
-- server simulates. Filled by MP_Session from WORLD_CLOCK, TRAIN_SPAWN, TRAIN_REMOVE and
-- TRAIN_STATES. Positions are server map coordinates (segment id + distance in metres
-- from the segment start, as in the map export). Showing the trains in the game
-- (puppets) builds on this store.
--
-- Positions come with the server's time they were true at: `validAt` is that moment on the
-- own clock (MP_Session:serverNow), so whoever shows the train knows how far it has got since,
-- however long the message took. Trains other players drive near here also come in
-- TRAIN_MOTION, sent on as soon as their driver reports.
--
--
-- Author:	divadsn
-- Date:	16/12/2026
-- Updated: divadsn - 30/12/2026 (the players' places for the track plan)
--
--

MP_World = MP_World or {};

MP_World.UNIT_GONE		= 1;	-- s after a unit's TRAIN_REMOVE until the train that coupled it must be told

function MP_World:reset()
	self.clock		= nil;		-- { day, minute, timescale, weather, receivedAt }
	self.trains		= {};		-- trainId -> { id, line, service, composition, length, hidden, load, doors, segment, distance, speed, accel, updatedAt, validAt }
								-- doors: "closed", "open" (stopped, doors released) or "closing"; load: percent of the seats
								-- delays: how late it departs from the stops ahead (TRAIN_DELAY), for the departure boards
	self.delayIndex	= nil;
	self.cancelled	= {};		-- runs no train will make (RUNS_CANCELLED): { tripKey, tripDay, stopIndex }
	self.cancelledIndex	= nil;
	self.night		= {};		-- night trips (NIGHT_TRIPS, MP_Night): day -> trip keys
	self.places		= {};		-- where the other players are (PLAYER_PLACES): { id, state, x, y, trainId }
	self.placesAt	= nil;
	self.trainCount	= 0;
	self.unitGone	= nil;		-- { id, at }: the unit removed last, maybe coupled by the train told next (changeFormation)
	self.leavesUnit	= nil;		-- the train that became shorter: the unit told next is the one it left
	self.routes		= {};		-- "trainId:signal" -> { trainId, signal, route, target, receivedAt }: signal routes set by the server
	self.routeCount	= 0;
end;

local function routeKey(trainId, signal)
	return tostring(trainId) .. ":" .. tostring(signal);
end;

function MP_World:removeRoute(key)
	if self.routes[key] ~= nil then
		self.routes[key] = nil;
		self.routeCount = self.routeCount - 1;
	end;
end;

--- Wants a route again, as if the server had just sent it (MP_Signals:onPutBack).
function MP_World:renewRoute(route)
	local new = {};
	for k, v in pairs(route) do
		new[k] = v;
	end;
	self:removeRoute(route.key);
	self.routeSeq = (self.routeSeq or 0) + 1;
	new.seq, new.receivedAt = self.routeSeq, MP_Net.now();
	self.routes[route.key] = new;
	self.routeCount = self.routeCount + 1;
end;

--- Current world time, extrapolated from the last WORLD_CLOCK.
---@return number|nil day days since 1970-01-01
---@return number|nil minute minute of the day (fractional)
function MP_World:getTime()
	local clock = self.clock;
	if clock == nil then
		return nil, nil;
	end;
	local minute	= clock.minute + (MP_Net.now() - clock.receivedAt) * clock.timescale / 60;
	local days		= math.floor(minute / 1440);
	return clock.day + days, minute - days * 1440;
end;

--- World time as the game's environment time (os.time of the local wall clock, as
--- Environment:setTime expects it), with fractions of a second.
---@return number|nil
function MP_World:getOSTime()
	local day, minute = self:getTime();
	if day == nil then
		return nil;
	end;
	local date		= os.date("!*t", day * 86400);
	local seconds	= minute * 60;
	local whole		= math.floor(seconds);
	return os.time({
		year	= date.year,
		month	= date.month,
		day		= date.day,
		hour	= math.floor(whole / 3600),
		min		= math.floor(whole / 60) % 60,
		sec		= whole % 60,
	}) + (seconds - whole);
end;

--- Weather preset (EWeatherPreset) of the server, nil before the first WORLD_CLOCK.
function MP_World:getWeather()
	if self.clock == nil or self.clock.weather == 0 then
		return nil;
	end;
	return self.clock.weather;
end;

--- World time as text, e.g. "2026-12-16 07:30:12".
function MP_World:getTimeText()
	local day, minute = self:getTime();
	if day == nil then
		return "-";
	end;
	local seconds = math.floor(minute * 60);
	return string.format("%s %02d:%02d:%02d", os.date("!%Y-%m-%d", day * 86400),
		math.floor(seconds / 3600), math.floor(seconds / 60) % 60, seconds % 60);
end;

--- World time of day for the log, e.g. "07:30:12"; nil while it isn't known.
function MP_World:getClockText()
	local day, minute = self:getTime();
	if day == nil then
		return nil;
	end;
	local seconds = math.floor(minute * 60);
	return string.format("%02d:%02d:%02d", math.floor(seconds / 3600), math.floor(seconds / 60) % 60, seconds % 60);
end;

local LATE_MAX = 1000;		-- ms: a position older than the one known is dropped, unless the clock was set

--- A train's position (an entry of TRAIN_STATES, or TRAIN_MOTION), true at `time` on the
--- server's clock (ms).
function MP_World:applyPosition(train, state, time)
	if train.positionTime ~= nil then
		local newer = MP_Session.timeDiff(time, train.positionTime);
		if newer < 0 and newer > -LATE_MAX then
			return;		-- overtaken on the way by a newer one
		end;
	end;
	local now = MP_Net.now();
	train.positionTime	= time;
	train.segment		= state.segment;
	train.distance		= state.distance;
	train.speed			= state.speed;
	train.accel			= state.accel;
	train.updatedAt		= now;
	train.validAt		= now - MP_Session:ageOf(time);
end;

function MP_World:onMessage(msgType, data)
	if msgType == MP_Msg.WORLD_CLOCK then
		self.clock = { day = data.day, minute = data.minute, timescale = data.timescale, weather = data.weather,
					   receivedAt = MP_Net.now() - MP_Session:ageOf(data.serverTime) };
		return true;

	elseif msgType == MP_Msg.TRAIN_STATES then
		for _, state in ipairs(data.trains) do
			local train = self.trains[state.id];
			if train ~= nil then
				train.rearLeads	= state.rearLeads == 1;
				train.statesAt	= MP_Net.now();
				self:applyPosition(train, state, (data.serverTime - state.age) % 4294967296);
			end;
		end;
		return true;

	elseif msgType == MP_Msg.TRAIN_MOTION then
		local train = self.trains[data.trainId];
		if train ~= nil then
			self:applyPosition(train, data, data.time);
		end;
		return true;

	elseif msgType == MP_Msg.TRAIN_DOORS then
		MP_Doors.receive(self.trains[data.trainId], data, MP_Session.server ~= nil and MP_Session.server.playerId or nil);
		return true;

	elseif msgType == MP_Msg.AVATARS then
		MP_Avatars:receive(data);
		return true;

	elseif msgType == MP_Msg.PLAYER_PLACES then
		self.places, self.placesAt = data.players, MP_Net.now();
		return true;
	end;
	return false;
end;

--- The server names a train only once, in TRAIN_SPAWN ("U3 14:27 WA->K"). With its next trip
--- the train gets that trip's name, from the id "WA:0867_K:0907".
local function setTrip(train, tripKey, tripDay)
	local changed = tripKey ~= train.tripKey or tripDay ~= train.tripDay;
	train.tripKey, train.tripDay = tripKey, tripDay;
	if not changed or tripKey == nil or tripKey == "" then
		return;
	end;
	local timetable = MP_Puppets ~= nil and MP_Puppets:findTimetable(tripKey, tripDay) or nil;
	if timetable ~= nil then
		train.line = timetable.line or "";
	end;
	local first, minute, last = tripKey:match("^(.-):(%-?%d+)_(.+):%-?%d+");
	if first == nil then
		train.service = tripKey;
		return;
	end;
	minute = tonumber(minute) % 1440;
	train.service = string.format("%s %02d:%02d %s->%s", train.line ~= nil and train.line ~= "" and train.line or "service",
		math.floor(minute / 60), minute % 60, first, last);
end;

--- TRAIN_SPAWN for a train that is there: it was coupled or split. It goes on where it is, with
--- other cars: what is known about single ones doesn't count any more. Which unit it has coupled or
--- left, the message before or after this one says (MP_Protocol, TRAIN_COUPLING): with it the same is
--- done to the train here (MP_PuppetController:followFormation).
function MP_World:changeFormation(train, data)
	local more = (data.length or 0) - (train.length or 0);
	train.joins, train.leftUnit = nil, nil;
	if more > 0 and self.unitGone ~= nil and MP_Net.now() - self.unitGone.at < self.UNIT_GONE then
		train.joins = self.unitGone.id;
	end;
	self.unitGone = nil;
	self.leavesUnit = more < 0 and train or nil;
	train.before = { segment = train.segment, distance = train.distance };		-- where it stood with its old cars
	train.composition, train.baseComposition = data.composition, data.baseComposition;
	train.cars, train.course = data.cars, data.course;
	train.length, train.load = data.length, data.load;
	train.formation		= (train.formation or 0) + 1;
	train.formedAt		= MP_Net.now();
	train.doorMirror, train.vehicleMirror, train.vehicleEvents, train.vehicleChanged = nil, nil, nil, nil;
	train.used, train.doorUses, train.leaves, train.closingCabs = nil, nil, nil, nil;
	if MP_Coupling ~= nil then
		MP_Coupling:onFormation(train);
	end;
end;

function MP_World:onReliableMessage(msgType, data)
	if msgType == MP_Msg.TRAIN_SPAWN then
		if self.trains[data.trainId] ~= nil then
			self:changeFormation(self.trains[data.trainId], data);
			return true;
		end;
		self.trainCount = self.trainCount + 1;
		self.trains[data.trainId] = {
			id			= data.trainId,
			line		= data.line,
			service		= data.service,
			composition	= data.composition,
			baseComposition = data.baseComposition,	-- when composition (a repaint) is missing
			cars		= data.cars,		-- car types and numbers, course number (MP_Identity)
			course		= data.course,
			length		= data.length,
			hidden		= data.hidden ~= 0,	-- background traffic when it was spawned: not for players (MP_Takeover.isBackground)
			load		= data.load,
			doors		= "closed",
			tripKey		= data.tripKey,		-- the game's timetable id without the date prefix
			tripDay		= data.tripDay,		-- day of the day plan (days since 1970-01-01)
			stopIndex	= data.stopIndex,	-- 1-based in the game's stop list, 0 unknown
			unit		= data.unit ~= 0,	-- parked, without a trip: waits to be coupled, or was left (MP_Coupling)
			speed		= 0,
		};
		if data.unit ~= 0 and self.leavesUnit ~= nil then
			self.leavesUnit.leftUnit, self.leavesUnit = data.trainId, nil;
		end;
		if data.unit ~= 0 and MP_Coupling ~= nil then
			MP_Coupling:onUnit(data.trainId);
		end;
		return true;

	elseif msgType == MP_Msg.TRAIN_STOP then
		local train = self.trains[data.trainId];
		if train ~= nil then
			train.load		= data.load;
			train.doors		= data.doors ~= 0 and "open" or "closed";
			setTrip(train, data.tripKey, data.tripDay);
			train.stopIndex	= data.stopIndex;
			train.atStop	= data.stopIndex;	-- standing at this stop (TRAIN_SPAWN: heading for it)
			train.departed	= false;
		end;
		return true;

	elseif msgType == MP_Msg.TRAIN_DEPART then
		local train = self.trains[data.trainId];
		if train ~= nil then
			train.load		= data.load;
			train.doors		= "closing";
			train.departed	= true;			-- left stopIndex (until TRAIN_STOP at the next one)
			train.leaves	= true;			-- MP_Use closes the cabs' doors, if nobody drives
		end;
		return true;

	elseif msgType == MP_Msg.TRAIN_REMOVE then
		if self.trains[data.trainId] ~= nil then
			if self.trains[data.trainId].unit then
				self.unitGone = { id = data.trainId, at = MP_Net.now() };
			end;
			self.trains[data.trainId] = nil;
			self.trainCount = self.trainCount - 1;
		end;
		for key, route in pairs(self.routes) do
			if route.trainId == data.trainId then
				self:removeRoute(key);
			end;
		end;
		return true;

	elseif msgType == MP_Msg.ROUTE_SET then
		local key = routeKey(data.trainId, data.signal);
		local known = self.routes[key];
		local flags = data.onSight or 0;
		local onSight, allowOccupied = flags % 2 == 1, flags >= 2;
		local shownAspect = data.shownAspect ~= "" and data.shownAspect or nil;
		if known ~= nil and known.route == data.route and known.target == data.target and known.onSight == onSight and known.allowOccupied == allowOccupied then
			known.aspectRoute = data.aspectRoute;		-- the same route, the signal shows more now (MP_Signals)
			known.shownAspect, known.shownSpeed = shownAspect, data.shownSpeed;
			return true;
		end;
		if self.routes[key] == nil then
			self.routeCount = self.routeCount + 1;
		end;
		self.routeSeq = (self.routeSeq or 0) + 1;
		self.routes[key] = { key = key, trainId = data.trainId, signal = data.signal, route = data.route, target = data.target,
							 speed = (data.speed or 0) > 0 and data.speed or nil, aspectRoute = data.aspectRoute, onSight = onSight, allowOccupied = allowOccupied,
							 shownAspect = shownAspect, shownSpeed = data.shownSpeed,
							 receivedAt = MP_Net.now(), seq = self.routeSeq };
		return true;

	elseif msgType == MP_Msg.TRAIN_CONTROL then
		local train = self.trains[data.trainId];
		if train ~= nil then
			local driverId = data.playerId ~= 0 and data.playerId or nil;
			if driverId ~= train.driverId then
				train.doorMirror = nil;		-- the new driver's doors come with its own numbers
				train.vehicleMirror = nil;	-- as do its lights and cabs (MP_Vehicle)
				train.vehicleEvents = nil;
				train.vehicleChanged = nil;
				train.horns = nil;
				train.leaves, train.closingCabs = nil, nil;
				train.used, train.doorUses = nil, nil;	-- windows and seats: the driver's client reports them, or the server says how they were left (MP_Use)
			end;
			train.driverId = driverId;
		end;
		return true;

	elseif msgType == MP_Msg.PLAYER_LOOK then
		MP_Avatars:receiveLook(data);
		return true;

	elseif msgType == MP_Msg.TRAIN_DOORS then
		return self:onMessage(msgType, data);		-- a change; the repeats are unreliable

	elseif msgType == MP_Msg.TRAIN_VEHICLE then
		MP_Vehicle.receive(self.trains[data.trainId], data, MP_Session.server ~= nil and MP_Session.server.playerId or nil);
		return true;

	elseif msgType == MP_Msg.TRAIN_USE then
		MP_Use.receive(self.trains[data.trainId], data, MP_Session.server ~= nil and MP_Session.server.playerId or nil);
		return true;

	elseif msgType == MP_Msg.PLAYER_IDLE then
		if MP_Takeover ~= nil then
			MP_Takeover:onIdle(data);
		end;
		return true;

	elseif msgType == MP_Msg.TAKEOVER_REPLY then
		if MP_Takeover ~= nil then
			MP_Takeover:onReply(data);
		end;
		return true;

	elseif msgType == MP_Msg.TRAIN_COUPLING then
		if MP_Coupling ~= nil then
			MP_Coupling:onPlanned(data);
		end;
		return true;

	elseif msgType == MP_Msg.TRAIN_PLATFORM then
		local train = self.trains[data.trainId];
		if train ~= nil then
			train.platforms = train.platforms or {};
			table.insert(train.platforms, data);
			self:writePlatforms(train);
		end;
		return true;

	elseif msgType == MP_Msg.RUNS_CANCELLED then
		for _, run in ipairs(data.runs or {}) do
			table.insert(self.cancelled, run);
		end;
		self.cancelledIndex	= nil;
		return true;

	elseif msgType == MP_Msg.NIGHT_TRIPS then
		local keys = self.night[data.tripDay] or {};
		for _, trip in ipairs(data.trips or {}) do
			table.insert(keys, trip.tripKey);
		end;
		self.night[data.tripDay] = keys;
		return true;

	elseif msgType == MP_Msg.TRAIN_DELAY then
		local train = self.trains[data.trainId];
		if train ~= nil then
			train.delays	= data.delays;
			train.delaysAt	= MP_Net.now();
			self.delayIndex	= nil;
		end;
		return true;

	elseif msgType == MP_Msg.ROUTE_CANCEL then
		self:removeRoute(routeKey(data.trainId, data.signal));
		return true;
	end;
	return false;
end;

--- Writes the platforms the server's train uses into its timetables, as the game does when its
--- interlocking changes one (ControlCenterTrip.modifyPlatform), and leads the player there who
--- drives it. What has no timetable here yet waits for the train's next trip (MP_Puppets).
function MP_World:writePlatforms(train)
	local later = {};
	self.toldPlatforms = self.toldPlatforms or setmetatable({}, { __mode = "k" });
	local told = self.toldPlatforms;
	for _, change in ipairs(train.platforms or {}) do
		local timetable = MP_Puppets:findTimetable(change.tripKey, change.tripDay);
		local stop = timetable ~= nil and timetable:getStop(change.stopIndex) or nil;
		if stop ~= nil then
			told[timetable] = told[timetable] or {};
			told[timetable][change.stopIndex] = change.platform;
		end;
		if timetable == nil then
			table.insert(later, change);
		elseif stop ~= nil and tostring(stop.platform) ~= change.platform then
			timetable:modifyPlatform(change.stopIndex, change.platform, true);
			-- the game takes the timetables that go on from this platform along: not where the
			-- server has given another one (our depots link other trips than the server's)
			local nextTimetable = timetable:getUniqueFollowupTimetable();
			for _ = 1, 3 do
				for index, platform in pairs(nextTimetable ~= nil and told[nextTimetable] or {}) do
					if tostring(nextTimetable:getStop(index).platform) ~= platform then
						nextTimetable:modifyPlatform(index, platform, true);
					end;
				end;
				nextTimetable = nextTimetable ~= nil and nextTimetable:getUniqueFollowupTimetable() or nil;
			end;
			if MP_Takeover ~= nil then
				MP_Takeover:onPlatformChanged(train.id, timetable, change.stopIndex);
			end;
		end;
	end;
	train.platforms = #later > 0 and later or nil;
end;

--- The server train running a game timetable, or nil (index rebuilt at most once a second).
function MP_World:trainForTimetable(timetable)
	local time = MP_Net.now();
	if self.timetableTrains == nil or time > (self.timetableTrainsAt or 0) + 1.0 then
		self.timetableTrains, self.timetableTrainsAt = {}, time;
		self.laterTimetables = {};
		for _, train in pairs(self.trains) do
			-- a train left out here (density of AI lines) is none to the game, as in singleplayer
			local tt = train.tripKey ~= nil and train.tripKey ~= "" and not MP_Puppets:isLeftOut(train)
				and MP_Puppets:findTimetable(train.tripKey, train.tripDay) or nil;
			if tt ~= nil then
				self.timetableTrains[tt] = train;
				for _ = 1, 10 do		-- the trips the train runs after this one
					tt = tt.followupTimetable;
					if tt == nil then
						break;
					end;
					self.laterTimetables[tt] = train;
				end;
			end;
		end;
	end;
	return self.timetableTrains[timetable];
end;

--- Do these two station objects share their platforms? (Station.areStopsAtSamePlatform)
local function isSameStation(a, b)
	return a ~= nil and b ~= nil and (a == b or a.detectorStation ~= nil and a.detectorStation == b.detectorStation);
end;

--- Does any part of the server train's game train stand at a platform of the station?
function MP_World:isInStation(train, station)
	local puppet = MP_Puppets.puppets ~= nil and MP_Puppets.puppets[train.id] or nil;
	if puppet == nil or station == nil then
		return false;
	end;
	for _, platform in pairs(station.platforms or {}) do
		if platform.compositions ~= nil and platform.compositions[puppet.composition] ~= nil then
			return true;
		end;
	end;
	return false;
end;

--- ControlCenter:hasTrainDeparted for a timetable a server train runs: has it left the
--- stop with this index? As in the game, not before the whole train is out of the platform
--- (there its route section ends then). nil when no server train runs the timetable (or
--- its stop is unknown).
function MP_World:hasDeparted(timetable, stopIndex)
	local train = self:trainForTimetable(timetable);
	if train == nil and self.laterTimetables[timetable] then
		return false;		-- its train still runs an earlier trip, maybe late
	end;
	if train == nil or train.stopIndex == nil or train.stopIndex < 1 or stopIndex == nil then
		return nil;
	end;
	if stopIndex > train.stopIndex or stopIndex == train.stopIndex and not train.departed then
		return false;
	end;
	-- doors shut, or a player's train the server has sent to the next stop already
	if stopIndex >= train.stopIndex - 1 then
		local stop = timetable:getStop(stopIndex);
		return stop == nil or not self:isInStation(train, stop.station);
	end;
	return true;
end;

--- The server trains at the station's platforms or with their route set to one, as the game
--- finds its own trains there (route sections in ControlCenter:getNextDepartures). A train
--- the server sends to another platform than planned gets it written into its timetable (and
--- the next trip's, if that starts there), as the game does (ControlCenterTrip): otherwise
--- all departures of a terminus show at the planned platform. A service run that turns behind
--- a terminus stops there three times (platform, siding, platform): the stop planned at this
--- platform is the one, and the stop in the siding is never moved to a platform. The player's
--- tasks lead to where the timetable says.
---@return table departure infos, table timetables listed
function MP_World:trainsAtPlatforms(station)
	local infos, listed = {}, {};
	local function add(trainId, key)
		local train = trainId ~= nil and self.trains[trainId] or nil;
		local puppet = train ~= nil and MP_Puppets.puppets[trainId] or nil;
		local timetable = puppet ~= nil and puppet.composition.timetable or nil;
		if puppet ~= nil and train.driverId ~= nil and not puppet.driven then
			timetable = MP_Puppets:findTimetable(train.tripKey, train.tripDay);		-- the puppet has the one its driver has
		end;
		if timetable == nil or listed[timetable] or self:trainForTimetable(timetable) ~= train then
			return;
		end;
		-- the stop it stands at, heads for, or has just left (a player's train)
		local current = train.stopIndex or 0;
		local planned, moved = nil, nil;
		for _, index in ipairs({ current, current + 1, current - 1 }) do
			local stop = index >= 1 and timetable:getStop(index) or nil;
			if stop ~= nil and isSameStation(stop.station, station) then
				local platform = (station.platforms or {})[tostring(stop.platform)];
				if tostring(stop.platform) == key then
					planned = planned or index;
				elseif platform == nil or platform.platformSide ~= nil then		-- not a siding
					moved = moved or index;
				end;
			end;
		end;
		local index = planned or moved;
		if index == nil then
			return;
		end;
		if planned == nil then
			timetable:modifyPlatform(index, key, true);
		end;
		local timeUntil, departure = timetable:getTimeUntilDeparture(index);
		listed[timetable] = true;
		table.insert(infos, { isAtPlatform = true, timetable = timetable, stopIndex = index,
			departure = departure, timeUntilDeparture = timeUntil, platform = key });
	end;
	local platforms = {};
	for key, platform in pairs(station.platforms or {}) do
		if platform.platformSide ~= nil then
			platforms[tostring(key)] = platform;
		end;
	end;
	for key, platform in pairs(platforms) do
		for composition in pairs(platform.compositions or {}) do
			add(composition.mpTrainId, key);
		end;
	end;
	for key, platform in pairs(platforms) do
		local section = platform.centerSegment ~= nil and g_controlCenter:getActiveRouteSection(platform.centerSegment, platform.centerDistance) or nil;
		if section ~= nil and not section.isKilled then
			add(section.mpTrainId, key);
		end;
	end;
	return infos, listed;
end;

--- When the train of a departure leaves, as the displays show it: a trip that ends here
--- stands for the next one from the same platform.
local function shownTime(info)
	local timetable = info.timetable;
	if info.stopIndex >= timetable:getLastPassengerStopIndex(true) and timetable:continueToFollowupWithPassengers(true) then
		return (timetable.followupTimetable:getTimeUntilDeparture(1));
	end;
	return info.timeUntilDeparture;
end;

-- Departure boards: a late train departs at its timetable's time plus the delay the server
-- sends (TRAIN_DELAY). Only boards and announcements see that: while they work out their
-- times (onBoards), timetables give the expected departure (Patches/Boards). Driving tasks,
-- HUD, AI and the timetables themselves keep the planned one.

MP_World.LATE_MARK		= 2;	-- min from which the boards say that a train is late
local DELAY_INDEX_TIME	= 1;	-- s the timetables of the delayed trips are kept

local function leaveBoards(ok, ...)
	MP_World.forecasting = MP_World.forecasting - 1;
	if not ok then
		error((...), 0);
	end;
	return ...;
end;

--- fn(...) as a departure board sees the world.
function MP_World:onBoards(fn, ...)
	MP_World.forecasting = (MP_World.forecasting or 0) + 1;
	return leaveBoards(pcall(fn, ...));
end;

--- Minutes the departure from a stop of a timetable (index in its stop list) is expected to
--- be late. 0 also while its train is in that station: from then on the boards work as the
--- game does it, with the planned time.
function MP_World:lateness(timetable, stopIndex)
	if timetable == nil or stopIndex == nil or MP_Puppets == nil or MP_Puppets.isLeftOutTimetable(timetable) then
		return 0;
	end;
	local time = MP_Net.now();
	if self.delayIndex == nil or time > self.delayIndexAt + DELAY_INDEX_TIME then
		self.delayIndex, self.delayIndexAt = {}, time;
		for _, train in pairs(self.trains) do
			for _, entry in ipairs(train.delays or {}) do
				local found = MP_Puppets:findTimetable(entry.tripKey, entry.tripDay);
				if found ~= nil then
					local trip = self.delayIndex[found];
					if trip == nil then
						trip = { train = train, tripKey = entry.tripKey, tripDay = entry.tripDay };
						self.delayIndex[found] = trip;
					end;
					table.insert(trip, entry);		-- in the order of the stops, as sent
				end;
			end;
		end;
	end;
	local trip = self.delayIndex[timetable];
	if trip == nil then
		return 0;
	end;
	local seconds, growing = 0, false;
	for _, entry in ipairs(trip) do
		if entry.stopIndex <= stopIndex then
			seconds, growing = entry.late, entry.growing == 1;
		end;
	end;
	local train = trip.train;
	if growing then		-- its train is held: on with the clock until the server says more
		seconds = seconds + (time - train.delaysAt) * (self.clock ~= nil and self.clock.timescale or 1);
	end;
	if seconds > 0 and train.tripKey == trip.tripKey and train.tripDay == trip.tripDay then
		local stop = timetable:getStop(stopIndex);
		if stop ~= nil and self:isInStation(train, stop.station) then
			return 0;
		end;
	end;
	return seconds / 60;
end;

--- Will no train make the departure from this stop of the timetable? Not if a train runs
--- it after all.
function MP_World:isCancelled(timetable, stopIndex)
	if timetable == nil or stopIndex == nil or MP_Puppets == nil or #self.cancelled == 0 or MP_Puppets.isLeftOutTimetable(timetable) then
		return false;
	end;
	local time = MP_Net.now();
	if self.cancelledIndex == nil or time > self.cancelledIndexAt + DELAY_INDEX_TIME then
		self.cancelledIndex, self.cancelledIndexAt = {}, time;
		for _, run in ipairs(self.cancelled) do
			local found = MP_Puppets:findTimetable(run.tripKey, run.tripDay);
			if found ~= nil then
				self.cancelledIndex[found] = math.min(run.stopIndex, self.cancelledIndex[found] or run.stopIndex);
			end;
		end;
	end;
	local from = self.cancelledIndex[timetable];
	return from ~= nil and stopIndex >= from and self:trainForTimetable(timetable) == nil;
end;

--- Is a late train of this station and platform (nil, "" or "0": any) expected, at least
--- this many minutes late? For the delay announcements.
function MP_World:hasLateDeparture(station, platform, minutes)
	local any = platform == nil or platform == "" or platform == "0" or platform:find("[,;]") ~= nil;
	for _, info in ipairs(station:getNextDepartures(true)) do
		if (info.delay or 0) >= minutes and (any or tostring(info.platform) == platform)
				and g_controlCenter:findTrainCompositionByTimetable(info.timetable) ~= nil then
			return true;
		end;
	end;
	return false;
end;

--- ControlCenter:getNextDepartures with the server trains at the platforms first, late trains
--- at their expected time and `delay` (min) on them, without the runs no train will make.
---@param getPlanned function the game's list
function MP_World:nextDepartures(station, getPlanned)
	return self:onBoards(self.listDepartures, self, station, getPlanned);
end;

function MP_World:listDepartures(station, getPlanned)
	local ok, result, listed = pcall(self.trainsAtPlatforms, self, station);
	local planned = getPlanned();		-- after the platforms are written into the timetables
	local function markLate(list)
		for _, info in ipairs(list) do
			local late = self:lateness(info.timetable, info.stopIndex);
			info.delay = late > 0 and late or nil;
		end;
		return list;
	end;
	if not ok then
		return markLate(planned);
	end;
	local order = {};
	for _, info in ipairs(planned) do
		if not listed[info.timetable] and not self:isCancelled(info.timetable, info.stopIndex) then
			table.insert(result, info);
		end;
	end;
	for index, info in ipairs(result) do
		order[info] = { info.isAtPlatform and 0 or 1, shownTime(info), index };
	end;
	table.sort(result, function(a, b)
		local x, y = order[a], order[b];
		for i = 1, 3 do
			if x[i] ~= y[i] then
				return x[i] < y[i];
			end;
		end;
		return false;
	end);
	return markLate(result);
end;

function MP_World:getStatusText()
	local moving, background = 0, 0;
	for _, train in pairs(self.trains) do
		if train.hidden then
			background = background + 1;
		end;
		if (train.speed or 0) > 0.1 then
			moving = moving + 1;
		end;
	end;
	local timescale = self.clock ~= nil and self.clock.timescale or 1;
	return string.format("world %s (x%g, weather %s), %d trains (%d background, %d moving)",
		self:getTimeText(), timescale, tostring(self:getWeather() or "-"), self.trainCount, background, moving);
end;

--- One line per train, for the debug log.
function MP_World:getTrainListText()
	local ids = {};
	for id in pairs(self.trains) do
		table.insert(ids, id);
	end;
	table.sort(ids);
	local lines = {};
	for _, id in ipairs(ids) do
		local train = self.trains[id];
		table.insert(lines, string.format("%5d %-4s %-28s seg %5s %7.1f m %5.1f km/h doors %-7s load %3d%% %s%s", id, train.line, train.service,
			tostring(train.segment or "-"), train.distance or 0, (train.speed or 0) * 3.6, train.doors, train.load or 0, train.composition,
			train.hidden and " (background)" or ""));
	end;
	return table.concat(lines, "\n");
end;

if MP_World.trains == nil then
	MP_World:reset();
end;
