--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Signals.lua
--
-- Signals from the server.
--
-- The server's dispatcher gives its trains movement authority block by block, between
-- main signals. When it lets a train pass a main signal, it sends ROUTE_SET: the signal
-- (persistent id = actor name), which of the signal's departing routes (the game's own
-- signal pathfinding, as exported) and its target signal. MP_World keeps the wanted
-- routes; this module makes the game's interlocking match them:
--   * it builds a RouteSection for that route, like ControlCenterTrip does for the
--     game's AI, but without a trip, and gives it clearance itself (the server already
--     decided; the local dispatcher has no say)
--   * from there the game does everything as for its own trains: it sets and locks the
--     switches once the path is free locally, shows the aspect after the routing time
--     (the signal's onRouteSet), updates advance signals, puts the signal back to stop
--     when the train passes and releases the route behind it
--   * the route section watches the server train's puppet, so it is released as the
--     puppet drives through it
--   * a train's routes are linked one after the other (setPreviousSection), as
--     ControlCenterTrip links its sections: the route ahead may then be set while the
--     train still holds the one it is in (their flank locks at the signal overlap)
--   * a signal picks its aspect by whether the track ahead is free. The game leaves out
--     what the same trip has locked; these routes have no trip, so their own locks would
--     hold the signal at its lowest aspect (Hp4, Hp2). See installOwnLocks
-- ROUTE_CANCEL (the server's train took another path) and TRAIN_REMOVE take routes away
-- again. A route whose train already passed the signal is given up, and one that isn't
-- set or used for a while if its train isn't on the way to the signal (any more). As long
-- as it is, the route stays: the server sends it only once.
-- A player's train that is put back before a signal gets its routes from there again
-- (onPutBack): the signal went back to stop when the train passed it.
--
--
-- Author:	divadsn
-- Date:	17/12/2026
--
--

MP_Signals = MP_Signals or {};

local MANAGE_INTERVAL	= 0.25;		-- s between checks
local SET_GIVE_UP		= 60.0;		-- s a route may wait to be set locally (its path still occupied)
local ENTER_GIVE_UP		= 300.0;	-- s a set route may wait for its train
local PASSED_HOPS		= 8;		-- segments to search for a puppet that already passed the signal
local OVERRUN			= 50;		-- m: up to here past a signal a train still gets its route (InterlockingManager.APPROACH_OVERRUN_TOLERANCE)
local PASSED_RANGE		= 1000;		-- m: ... and this close behind it. The game's search may not keep to the segments: on a
									-- ring line it goes all the way round, to a train that is still before the signal
local COMING_HOPS		= 50;		-- segments a train on the way to a signal may be away from it
local COMING_RANGE		= 5000;		-- m: ... and at most this far (once past it, a ring line leads there again)
local DROPPED_KEEP		= 600.0;	-- s a route the train lost is remembered
local STOP_AGAIN		= 2.0;		-- s a signal may show stop although its route is shown and its train not there yet
local MAX_SHOW_AGAIN	= 3;		-- times it is told to show the route then
local WAIT_RANGE		= 100;		-- m: the driver stands this close to a signal at stop ...
local WAIT_LOG			= 10.0;		-- ... for this many s: the state of its route goes to the log
local WAIT_LOG_AGAIN	= 60.0;		-- s until the next time
local LOG_PER_SIGNAL	= 3;		-- lines of a kind per signal in the log, so that one signal can't crowd out the others
local LOG_TOTAL			= 300;		-- ... and of all of them per session
local SLOW_SET			= 5.0;		-- s: a route not set this long after its turn came (the train's previous one is set) is logged once with the reason

local COMPARE_AFTER		= 2.0;		-- s a signal shows something else than the server expects until that is logged

MP_Signals.applied	= MP_Signals.applied or {};		-- route key -> { routeSection, route, appliedAt, signal }
MP_Signals.stats	= MP_Signals.stats or { set = 0, released = 0, cancelled = 0, failed = 0, gaveUp = 0, passedFirst = 0 };
MP_Signals.warned	= MP_Signals.warned or {};
MP_Signals.dropped	= MP_Signals.dropped or {};		-- trainId -> signal id -> { route, why, at }: the routes it lost
MP_Signals.passed	= MP_Signals.passed or {};		-- trainId -> the signal its puppet passed last, with the aspect it showed (for the log)

local function now()
	return MP_Net.now();
end;

local function log(text, ...)
	MP_Net.log("[Signals] " .. text, ...);
end;

local function warnOnce(key, text, ...)
	if not MP_Signals.warned[key] then
		MP_Signals.warned[key] = true;
		log(text, ...);
	end;
end;

--- The station nearest to a signal, by its short name; nil if that can't be told.
local function stationNear(signal)
	MP_Signals.places = MP_Signals.places or setmetatable({}, { __mode = "k" });
	local place = MP_Signals.places[signal];
	if place == nil then
		local nearest;
		pcall(function()
			for _, station in pairs(g_controlCenter.stations) do
				local location = not station.isDuplicate and station:getLocation() or nil;
				local distance = location ~= nil and (location - signal.location):magnitude() or nil;
				if distance ~= nil and (nearest == nil or distance < nearest) then
					place, nearest = tostring(station.nameShort), distance;
				end;
			end;
		end);
		MP_Signals.places[signal] = place or false;
	end;
	return place or nil;
end;

--- "HMS#A2 (<persistent id>, near HMS)": a signal for the log. On some maps all have the same name.
function MP_Signals.nameOf(signal)
	if signal == nil then
		return "-";
	end;
	local place = stationNear(signal);
	return string.format("%s (%s%s)", tostring(signal.name), tostring(signal.persistentId), place ~= nil and ", near " .. place or "");
end;

--- "9 (U8 14:32 HMS->PB)": a server train for the log.
local function trainName(trainId)
	local train = MP_World.trains[trainId];
	return train ~= nil and train.service ~= nil and string.format("%s (%s)", tostring(trainId), tostring(train.service)) or tostring(trainId);
end;

--- Does this client drive the train itself?
local function isOwn(trainId)
	return MP_Takeover ~= nil and MP_Takeover.isDriving ~= nil and MP_Takeover.isDriving(trainId);
end;

--- Logs something about a route, `kind` by `kind` a few times per signal; always for the player's train.
---@return boolean logged
local function logRoute(kind, applied, text, ...)
	local logged = MP_Signals.logged or { total = 0 };
	MP_Signals.logged = logged;
	local key = kind .. ":" .. tostring(applied.route.signal);
	local count = (logged[key] or 0) + 1;
	logged[key] = count;
	if not isOwn(applied.route.trainId) then
		if count > LOG_PER_SIGNAL or logged.total >= LOG_TOTAL then
			return false;
		end;
		logged.total = logged.total + 1;
		if logged.total == LOG_TOTAL then
			log("%d lines about routes: from now on only those of the player's train", LOG_TOTAL);
		elseif count == LOG_PER_SIGNAL then
			text = text .. " (no more such lines for this signal)";
		end;
	end;
	log(text, ...);
	return true;
end;

function MP_Signals.isActive()
	return MP_Puppets.isActive() and RouteSection ~= nil and MainSignal ~= nil
		and (g_controlCenter.getAreSignalsRegistered == nil or g_controlCenter:getAreSignalsRegistered());
end;

---------------------------------------------------------------------------------------
-- lookups

--- The static signal with this persistent id (as the map export wrote it).
function MP_Signals:getSignal(id)
	if self.indexFor ~= g_controlCenter then
		self.indexFor	= g_controlCenter;
		self.index		= {};
		for key, signal in pairs(g_controlCenter:getStaticSignals() or {}) do
			self.index[tostring(key)] = signal;
		end;
	end;
	return self.index[id];
end;

local function targetOf(route)
	local target = route.targetTrigger ~= nil and route.targetTrigger.signal or nil;
	return target ~= nil and tostring(target.persistentId) or "";
end;

--- The signal's departing route the server means: by index, checked against the target;
--- else the first route to that target.
function MP_Signals.findRoute(signal, index, target)
	local routes = signal.departingRoutes or {};
	local route = routes[index];
	if route ~= nil and targetOf(route) == (target or "") then
		return route;
	end;
	for _, candidate in ipairs(routes) do
		if targetOf(candidate) == (target or "") then
			return candidate;
		end;
	end;
	return nil;
end;

--- The puppet of a server train, or nil (not spawned yet, being respawned).
function MP_Signals.compositionOf(trainId)
	local puppet = MP_Puppets.puppets[trainId];
	if puppet == nil or puppet.composition.killPending then
		return nil, nil;
	end;
	return puppet.composition, puppet.controller;
end;

--- Does this aspect of a signal let a train run on sight? By its type, as each map names its
--- aspects itself (Hp4: the game's own signals ask for that name).
function MP_Signals.isForOnSight(signal, name)
	local aspect = signal ~= nil and signal.aspects ~= nil and signal.aspects[name] or nil;
	return name == "Hp4" or aspect ~= nil and Signal_AspectType ~= nil
		and (aspect.aspect == Signal_AspectType.OnSight or aspect.aspect == Signal_AspectType.Override);
end;

---------------------------------------------------------------------------------------
-- the train's own locks

--- Runs `check` with the locks of a server train's routes (and of its local trip while a
--- player has taken it over) counting as its own in ControlCenter:isPathLocked.
local function asTrain(trainId, check)
	local before = MP_Signals.askingFor;
	MP_Signals.askingFor = trainId;
	local ok, result = pcall(check);
	MP_Signals.askingFor = before;
	if not ok then
		error(result, 0);
	end;
	return result;
end;

--- ControlCenter:isPathLocked ignores the locks of the trip that asks. While a signal picks
--- the aspect for a server train (asTrain), that train's route sections stand in for the
--- trip: they get a common one for the time of the call.
function MP_Signals.installOwnLocks(controlCenter)
	if controlCenter.mpOwnLocks or controlCenter.isPathLocked == nil then
		return;
	end;
	controlCenter.mpOwnLocks = true;
	local isPathLocked = controlCenter.isPathLocked;
	controlCenter.isPathLocked = function(cc, segments, sourceDistance, targetDistance, ignoreTrip, ...)
		local trainId = MP_Signals.askingFor;
		if trainId == nil or ignoreTrip ~= nil or cc._lockedSegmentsPartial == nil then
			return isPathLocked(cc, segments, sourceDistance, targetDistance, ignoreTrip, ...);
		end;
		local composition = MP_Signals.compositionOf(trainId);
		local ownTrip, trips = {}, {};
		for _, segmentId in ipairs(segments) do
			for locked in pairs(cc._lockedSegmentsPartial[segmentId] or {}) do
				local section = locked.lockedFor;
				if section ~= nil and trips[section] == nil and (section.mpTrainId == trainId
						or composition ~= nil and section.trainComposition == composition) then
					trips[section] = section.trip or false;
				end;
			end;
		end;
		for section in pairs(trips) do
			section.trip = ownTrip;
		end;
		local ok, isLocked, lockedFor = pcall(isPathLocked, cc, segments, sourceDistance, targetDistance, ownTrip, ...);
		for section, trip in pairs(trips) do
			section.trip = trip or nil;
		end;
		if not ok then
			error(isLocked, 0);
		end;
		return isLocked, lockedFor;
	end;

	-- signals of an interlocking: is the way to the route's target free?
	local interlocking = controlCenter.getInterlocking ~= nil and controlCenter:getInterlocking() or nil;
	if interlocking ~= nil and interlocking._isPartFree ~= nil then
		local isPartFree = interlocking._isPartFree;
		interlocking._isPartFree = function(manager, routeSection, segments, sourceDistance, targetDistance)
			if routeSection.mpTrainId == nil then
				return isPartFree(manager, routeSection, segments, sourceDistance, targetDistance);
			end;
			return asTrain(routeSection.mpTrainId, function()
				local isFree = isPartFree(manager, routeSection, segments, sourceDistance, targetDistance);
				if not isFree and MP_Signals.inTheWay ~= nil then
					table.insert(MP_Signals.inTheWay, MP_Signals.describeBlocker(routeSection, segments, sourceDistance, targetDistance));
				end;
				return isFree;
			end);
		end;
	end;

	-- The interlocking gives a signal the aspect of its first route whose target is free, also
	-- if the train doesn't go there. A moment decides, so each game could choose another: the
	-- server's choice counts.
	if interlocking ~= nil and interlocking.getAspectForSection ~= nil then
		local getAspectForSection = interlocking.getAspectForSection;
		interlocking.getAspectForSection = function(manager, routeSection, ...)
			local wanted = routeSection.mpWanted ~= nil and routeSection.mpWanted.aspectRoute or "";
			if wanted ~= "" and manager._routesBySignal ~= nil and routeSection.sourceTrigger ~= nil then
				for _, route in ipairs(manager._routesBySignal[routeSection.sourceTrigger.signal] or {}) do
					if route.name == wanted then
						MP_Signals.compareChoice(routeSection, route, function()
							return getAspectForSection(manager, routeSection);
						end);
						if routeSection.getRequiresOnSight ~= nil and routeSection:getRequiresOnSight()
								and not MP_Signals.isForOnSight(routeSection.sourceTrigger.signal, route.aspect) then
							break;		-- the signal would stay at stop: this aspect lets no train run on sight
						end;
						return route.aspect, route;
					end;
				end;
			end;
			return getAspectForSection(manager, routeSection, ...);
		end;
	end;

	-- for the log: which of the interlocking's routes gave a signal its aspect, and the
	-- routes ahead the game knew at that moment (its choice depends on them)
	if interlocking ~= nil and interlocking.onRouteShown ~= nil then
		local onRouteShown = interlocking.onRouteShown;
		interlocking.onRouteShown = function(manager, routeSection, route, ...)
			if routeSection.mpTrainId ~= nil then
				local ok, why = pcall(MP_Signals.describeChoice, routeSection, route);
				routeSection.mpChoice = ok and why or ("? " .. tostring(why));
			end;
			return onRouteShown(manager, routeSection, route, ...);
		end;
	end;
end;

--- Logs (once per signal and pair of routes) when the game itself would have taken another
--- interlocking route than the server, and what was in the way of those it did not take.
function MP_Signals.compareChoice(routeSection, route, choose)
	MP_Signals.inTheWay = {};
	local ok, _, own = pcall(choose);
	local inTheWay = MP_Signals.inTheWay;
	MP_Signals.inTheWay = nil;
	local ownName = ok and own ~= nil and tostring(own.name) or "none";
	if not ok or ownName == route.name then
		return;
	end;
	local signal = tostring(routeSection.sourceTrigger.signal.name);
	warnOnce("choice:" .. signal .. ownName .. route.name, "Signal %s, train %s: route %s from the server, the game here would show %s (in the way: %s)",
		signal, tostring(routeSection.mpTrainId), route.name, ownName, #inTheWay > 0 and table.concat(inTheWay, "; ") or "nothing");
end;

--- What keeps a stretch of track from being free, for the log.
function MP_Signals.describeBlocker(routeSection, segments, sourceDistance, targetDistance)
	local ok, text = pcall(function()
		local occupied, composition = g_controlCenter:isPathOccupied(segments, sourceDistance, targetDistance, routeSection.trainComposition);
		if occupied then
			return "train " .. tostring(composition ~= nil and composition.mpTrainId or "of the game");
		end;
		local _, section = g_controlCenter:isPathLocked(segments, sourceDistance, targetDistance, nil);
		local source = section ~= nil and section.sourceTrigger ~= nil and section.sourceTrigger.signal or nil;
		return string.format("route of train %s from %s", tostring(section ~= nil and section.mpTrainId or "of the game"), tostring(source ~= nil and source.name or "-"));
	end);
	return ok and text or "?";
end;

--- "d1-6 (train 6 Go#D1>Go#A1, train 6 Go#A1>-)": the interlocking route and the train's
--- route sections from the signal on.
function MP_Signals.describeChoice(routeSection, route)
	local function nameOf(trigger)
		return trigger ~= nil and trigger.signal ~= nil and tostring(trigger.signal.name) or "-";
	end;
	local parts, section = {}, routeSection;
	while section ~= nil and #parts < 4 do
		table.insert(parts, string.format("train %s %s>%s%s", tostring(section.mpTrainId), nameOf(section.sourceTrigger),
			nameOf(section.targetTrigger), section.isKilled and " (gone)" or ""));
		section = section.nextSection;
	end;
	return string.format("%s (%s)", tostring(route ~= nil and route.name or nil), table.concat(parts, ", "));
end;

--- Self-block signals: how many blocks are free for the train whose route starts here?
function MP_Signals.installOwnBlocks(signal)
	if signal.mpOwnBlocks or signal.getAutoBlockFreeBlocks == nil or signal.getActiveDepartingRoute == nil then
		return;
	end;
	signal.mpOwnBlocks = true;
	local getFreeBlocks = signal.getAutoBlockFreeBlocks;
	signal.getAutoBlockFreeBlocks = function(s, ignoreTrip)
		local routeSection = ignoreTrip == nil and s:getActiveDepartingRoute() or nil;
		if routeSection == nil or routeSection.mpTrainId == nil then
			return getFreeBlocks(s, ignoreTrip);
		end;
		return asTrain(routeSection.mpTrainId, function()
			return getFreeBlocks(s, nil);
		end);
	end;
end;

---------------------------------------------------------------------------------------
-- routes

--- Builds and registers the route section for a wanted route. Returns it, or nil and why.
function MP_Signals:apply(wanted)
	local signal = self:getSignal(wanted.signal);
	if signal == nil then
		return nil, "signal not found";
	end;
	local route = MP_Signals.findRoute(signal, wanted.route, wanted.target);
	if route == nil then
		return nil, string.format("no route %d to %s", wanted.route, tostring(wanted.target));
	end;
	if route.sourceTrigger == nil or route.sourceTrigger:get(MainSignal) == nil then
		return nil, "not a main signal";
	end;

	local composition = MP_Signals.compositionOf(wanted.trainId);
	MP_Signals.installOwnLocks(g_controlCenter);
	MP_Signals.installOwnBlocks(signal);
	local routeSection = RouteSection:new(route.sourceTrigger, route.targetTrigger, composition, route.route);
	routeSection.mpTrainId = wanted.trainId;
	routeSection.mpWanted = wanted;
	routeSection.mpAspectRoute = wanted.aspectRoute;
	routeSection.onRouteSet = MP_Signals.onRouteSet;
	if wanted.speed ~= nil then
		-- the timetable speed limit of the stop the route leads to, as ControlCenterTrip sets
		-- it for the game's trains: the signal shows it (getSpeedLimit) and passes it on
		routeSection:setTimetableSpeedLimit(wanted.speed);
	end;
	if wanted.onSight and routeSection.setForceOnSight ~= nil then
		routeSection:setForceOnSight(true);		-- the stop asks for it, as ControlCenterTrip does
	end;
	if wanted.allowOccupied and routeSection.setAllowOnSight ~= nil then
		routeSection:setAllowOnSight(true);		-- the same: set although a train is on the track
	end;
	if not routeSection:initialize(true) then
		return nil, "route section could not be initialized";
	end;
	local previous, turned = self:previousOf(wanted.trainId, signal);
	if previous ~= nil then
		if turned and previous.setTurnaround ~= nil then
			previous:setTurnaround(true);		-- as ControlCenterTrip does: this one may be set once the rear is past the signal
		end;
		routeSection:setPreviousSection(previous);
	end;
	routeSection:register();
	-- the server already decided: no local clearance logic (that one only knows the game's trips)
	if g_controlCenter.pendingRouteSections ~= nil then
		g_controlCenter.pendingRouteSections[routeSection] = nil;
	end;
	routeSection:onClearanceGranted();
	return routeSection, signal;
end;

--- The train's route before one from `signal`, or nil: the one that ends there, or (second result
--- true) the one it came in on, if the train turns and leaves by that signal.
function MP_Signals:previousOf(trainId, signal)
	local turned;
	for _, applied in pairs(self.applied) do
		local section = applied.routeSection;
		if applied.route.trainId == trainId and not section.isKilled then
			if section.targetTrigger ~= nil and section.targetTrigger.signal == signal then
				return section, false;
			elseif section.reverseTrigger ~= nil and section.reverseTrigger.signal == signal then
				turned = section;
			end;
		end;
	end;
	return turned, turned ~= nil;
end;

--- May the game set this route now, as far as the train's previous one goes?
function MP_Signals.isItsTurn(routeSection)
	local previous = routeSection.previousSection;
	return previous == nil or previous.isKilled or previous:canSetNextSection();
end;

--- Notes the aspect the route's signal shows until the train passes it.
function MP_Signals:noteAspect(applied)
	local signal = applied.signal;
	if not applied.routeSection.isRouteSet or signal == nil or signal.currentAspect == nil then
		return;
	end;
	if applied.routeSection._hasTrainEntered then
		if not applied.passedNoted then
			applied.passedNoted = true;
			self.passed[applied.route.trainId] = applied.shown;
		end;
	elseif signal.getShowsStopAspect ~= nil and not signal:getShowsStopAspect() then
		applied.shown = string.format("%s %s %s, route %s", tostring(signal.name), tostring(signal.currentAspect), tostring(signal:getSpeedLimit()),
			applied.routeSection.mpChoice or "by speed");
	end;
end;

--- Logs when a signal shows something else for a route than the server reckons (its trains keep
--- to that speed): the server's rules and the game's disagree there. A signal back at stop is
--- keepShown's.
function MP_Signals:compareShown(applied, time)
	local wanted, section, signal = applied.route, applied.routeSection, applied.signal;
	if wanted.shownAspect == nil or not section.onRouteSetCalled or section._hasTrainEntered or signal.currentAspect == nil then
		applied.differsSince = nil;
		return;
	end;
	if not (section.getRequiresOnSight ~= nil and section:getRequiresOnSight()) and signal.getShowsStopAspect ~= nil and signal:getShowsStopAspect() then
		applied.differsSince = nil;
		return;
	end;
	local aspect, speed = tostring(signal.currentAspect), signal.getSpeedLimit ~= nil and signal:getSpeedLimit() or nil;
	local wantedSpeed = (wanted.shownSpeed or 0) > 0 and wanted.shownSpeed or nil;
	local expected = string.format("%s %s", wanted.shownAspect, tostring(wantedSpeed or "?"));
	if aspect == wanted.shownAspect and (wantedSpeed == nil or speed == nil or math.abs(speed - wantedSpeed) < 1) then
		applied.differsSince = nil;
		if applied.compared ~= expected then
			applied.compared = expected;
			self.stats.asExpected = (self.stats.asExpected or 0) + 1;
		end;
		return;
	end;
	applied.differsSince = applied.differsSince or time;
	if applied.compared == expected or time - applied.differsSince < COMPARE_AFTER then
		return;
	end;
	applied.compared = expected;
	self.stats.differs = (self.stats.differs or 0) + 1;
	logRoute("differs", applied, "Signal %s shows %s %s for train %s, the server expects %s (route to %s; interlocking route from the server: %s, here: %s%s)",
		MP_Signals.nameOf(signal), aspect, tostring(speed), trainName(wanted.trainId), expected, MP_Signals.nameOf(MP_Signals:getSignal(wanted.target)),
		wanted.aspectRoute ~= nil and wanted.aspectRoute ~= "" and wanted.aspectRoute or "none", tostring(section.mpChoice or "none"),
		section.getRequiresOnSight ~= nil and section:getRequiresOnSight() and "; on sight" or "");
end;

--- Why the game has not set a route yet (RouteSection:canSetRoute, step by step).
function MP_Signals.whyNotSet(routeSection)
	if not MP_Signals.isItsTurn(routeSection) then
		return "the train's previous route is not set yet";
	end;
	local source = routeSection.sourceTrigger ~= nil and routeSection.sourceTrigger:get(MainSignal) or nil;
	if source ~= nil and not source:canSetApproachingRoute() then
		return "the signal does not accept a route (shows proceed or has a departing route)";
	end;
	for _, subsection in ipairs(routeSection.subsections or {}) do
		local occupied, composition = g_controlCenter:isPathOccupied(subsection.segments, subsection.sourceDistance,
			subsection.targetDistance, routeSection.trainComposition);
		if occupied and not routeSection.allowOnSight then
			return string.format("track occupied by %s", tostring(composition ~= nil and composition.mpTrainId or "a train"));
		end;
		if not g_controlCenter:canLockRoute(routeSection, subsection.partialSegments, false) then
			return "track locked by another route: " .. MP_Signals.describeLock(routeSection, subsection.partialSegments);
		end;
	end;
	return routeSection.hasClearance and "waiting for the game (routing time)" or "no clearance";
end;

--- Which route holds a lock that keeps this route from being locked (as canLockRoute
--- decides): "route of train 49 from Signal (segment 1466 40-60 m, protection; train gone)".
function MP_Signals.describeLock(routeSection, partials)
	local ok, text = pcall(function()
		local prev, nextSection = routeSection:getPreviousSection(), routeSection:getNextSection();
		for _, partial in ipairs(partials or {}) do
			for locked in pairs(g_controlCenter._lockedSegmentsPartial[partial.segmentId] or {}) do
				local other = locked.lockedFor;
				local overlaps;
				if partial.targetDistance < locked.targetDistance then
					overlaps = locked.sourceDistance < partial.targetDistance - 0.01;
				else
					overlaps = partial.sourceDistance + 0.01 < locked.targetDistance;
				end;
				if other ~= routeSection and other ~= prev and other ~= nextSection and overlaps
					and (not partial.isProtection or not locked.isProtection) then
					local source = other ~= nil and other.sourceTrigger ~= nil and other.sourceTrigger.signal or nil;
					local id = other ~= nil and other.mpTrainId or nil;
					local notes = {};
					if locked.isProtection then table.insert(notes, "protection"); end;
					if locked.isOverlap then table.insert(notes, "overlap"); end;
					if other ~= nil and other.isKilled then table.insert(notes, "released"); end;
					if id ~= nil and MP_World.trains[id] == nil then table.insert(notes, "train gone"); end;
					if id ~= nil and MP_Signals.compositionOf(id) == nil then table.insert(notes, "no puppet"); end;
					return string.format("route of train %s from %s (segment %s %.0f-%.0f m%s)", tostring(id or "of the game"),
						tostring(source ~= nil and source.name or "-"), tostring(partial.segmentId), locked.sourceDistance or 0,
						locked.targetDistance or 0, #notes > 0 and ", " .. table.concat(notes, ", ") or "");
				end;
			end;
		end;
		return "not found";
	end);
	return ok and text or ("? " .. tostring(text));
end;

--- Takes a route section away: unlocks what it locked; the signal goes back to stop.
function MP_Signals:destroy(key)
	local applied = self.applied[key];
	self.applied[key] = nil;
	if applied == nil then
		return;
	end;
	local routeSection = applied.routeSection;
	if g_controlCenter ~= nil and g_controlCenter.pendingRouteSections ~= nil then
		g_controlCenter.pendingRouteSections[routeSection] = nil;
	end;
	if not routeSection.isKilled then
		local ok, err = pcall(routeSection.destroy, routeSection, true);
		if not ok then
			warnOnce("destroy", "Error removing a route: %s", tostring(err));
		end;
	end;
end;

function MP_Signals:destroyAll()
	for key in pairs(self.applied) do
		self:destroy(key);
	end;
end;

--- RouteSection.onRouteSet for the server's routes. The game shows a route's aspects once the
--- routing time is over, but puts a signal back to stop when the train enters its part of the
--- route, even before that. A puppet follows the server, not the signal: when it is in the route
--- before the routing time is over (it stood at the signal, or set off early), the signal would
--- show proceed behind it and keep it, refusing the next train's route. So put back to stop what
--- the train has already entered, as its passing does.
function MP_Signals.onRouteSet(routeSection, restoreFromSavedData)
	RouteSection.onRouteSet(routeSection, restoreFromSavedData);
	if restoreFromSavedData or not routeSection._hasTrainEntered then
		return;
	end;
	for i = 1, math.min(routeSection.lastOccupiedSection or 0, #routeSection.subsections) do
		local trigger = routeSection.subsections[i].sourceTrigger;
		if trigger ~= nil then
			trigger.signal:onTrainDetected(trigger, nil, TrainPart.FirstBogie);
		end;
	end;
	local stats = MP_Signals.stats;
	stats.setBehind = (stats.setBehind or 0) + 1;
	local wanted = routeSection.mpWanted;
	if wanted ~= nil then
		logRoute("behind", { route = wanted }, "Route of signal %s for train %s set after the train had entered it: signal put back to stop",
			MP_Signals.nameOf(MP_Signals:getSignal(wanted.signal)), trainName(routeSection.mpTrainId));
	end;
end;

--- Called by MP_Puppets before a puppet is destroyed (removed or respawned): its routes
--- watch the track instead until the new puppet is there.
function MP_Signals:onPuppetGone(trainId)
	for _, applied in pairs(self.applied) do
		if applied.route.trainId == trainId then
			applied.routeSection.trainComposition = nil;
		end;
	end;
end;

--- Where the front of a train and the signal are: segment, distance, the signal's trigger; nil
--- without a puppet. `rear`: the other end, which leads once the driver has changed ends.
local function frontAndSignal(applied, rear)
	local composition, controller = MP_Signals.compositionOf(applied.route.trainId);
	local trigger = applied.signal ~= nil and applied.signal.triggerVisual or nil;
	if composition == nil or controller == nil or trigger == nil then
		return nil;
	end;
	local direction = controller.direction or 1;
	if isOwn(applied.route.trainId) and composition.getActiveDirection ~= nil then
		direction = composition:getActiveDirection() == -1 and -1 or 1;		-- its driver may have changed ends
	end;
	local segment, distance = controller:getLeadingEnd(rear and -direction or direction);
	return segment, distance, trigger;
end;

--- Metres along the track from one place to another, nil if there is no way or a longer one.
local function metresTo(segment, distance, toSegment, toDistance, hops, range)
	local connected, length = RailwaySystem.getDistanceBetweenSegments(segment, distance, toSegment, toDistance, hops);
	return connected == true and length ~= nil and length <= range and length or nil;
end;

--- Metres the front of the train's puppet is before the signal (negative: past it), nil if it is
--- neither. On a ring line it is both: the shorter way counts.
local function metresBefore(applied, rear)
	local segment, distance, trigger = frontAndSignal(applied, rear);
	if segment == nil then
		return nil;
	end;
	local behind = metresTo(trigger.segmentId, trigger.distance, segment, distance, PASSED_HOPS, PASSED_RANGE);
	local before = metresTo(segment, distance, trigger.segmentId, trigger.distance, COMING_HOPS, COMING_RANGE);
	if behind ~= nil and behind > 0 and (before == nil or before < 0 or behind < before) then
		return -behind;
	end;
	return before;
end;

--- Has the train's puppet already driven past the signal (the route came too late)? As in the
--- game it still gets its route up to OVERRUN past it (InterlockingManager.allowsClearance).
function MP_Signals.hasPassed(applied)
	local metres = metresBefore(applied);
	return metres ~= nil and metres <= -OVERRUN;
end;

--- Is the train still on its way to the signal, or does it stand before it (or just past it)? Also
--- one that turns, whose driver is still at the other end.
function MP_Signals.isComing(applied)
	if frontAndSignal(applied) == nil then
		return false;
	end;
	if MP_Signals:previousOf(applied.route.trainId, applied.signal) ~= nil then
		return true;		-- its route before this one leads there (the switches may be set for another train now)
	end;
	for _, rear in ipairs({ false, true }) do
		local metres = metresBefore(applied, rear);
		if metres ~= nil and metres > -OVERRUN then
			return true;
		end;
	end;
	return false;
end;

--- A route is gone here: remembered per train and signal, for the log and for onPutBack.
function MP_Signals:noteDropped(route, why, cancelled)
	local id, time = route.trainId, now();
	if MP_World.trains[id] == nil and MP_Signals.compositionOf(id) == nil then
		self.dropped[id] = nil;		-- the train is gone too
		return;
	end;
	local dropped = self.dropped[id] or {};
	self.dropped[id] = dropped;
	for signal, other in pairs(dropped) do
		if time - other.at > DROPPED_KEEP then
			dropped[signal] = nil;
		end;
	end;
	dropped[route.signal] = { route = route, why = why, at = time, cancelled = cancelled };
end;

--- The route from this signal the train lost here, or nil.
function MP_Signals:droppedRoute(trainId, signalId)
	local dropped = self.dropped[trainId];
	return dropped ~= nil and dropped[signalId] or nil;
end;

--- "at H1; route from the server 160 s ago; not set: track occupied by 25": what a signal shows
--- and what became of the train's route from there. For the log.
function MP_Signals:describeRoute(trainId, signal)
	local ok, text = pcall(function()
		local id = tostring(signal.persistentId);
		local parts = { "at " .. tostring(signal.currentAspect) };
		local wanted;
		for _, route in pairs(MP_World.routes) do
			if route.trainId == trainId and route.signal == id then
				wanted = route;
			end;
		end;
		if wanted == nil then
			local dropped = self:droppedRoute(trainId, id);
			if dropped ~= nil then
				table.insert(parts, string.format("its route from the server is gone since %.0f s: %s", now() - dropped.at, dropped.why));
			else
				table.insert(parts, "no route from the server");
			end;
			return table.concat(parts, "; ");
		end;
		table.insert(parts, string.format("route from the server %.0f s ago", now() - (wanted.receivedAt or now())));
		local applied = self.applied[wanted.key];
		local section = applied ~= nil and applied.routeSection or nil;
		if section == nil then
			table.insert(parts, "not built yet");
		elseif not section.isRouteSet then
			table.insert(parts, "not set: " .. MP_Signals.whyNotSet(section));
		elseif section.isKilled then
			table.insert(parts, "released");
		else
			table.insert(parts, section.onRouteSetCalled and "set and shown" or "set, not shown yet (routing time)");
			if section._hasTrainEntered then
				table.insert(parts, "a train has entered it");
			end;
		end;
		if section ~= nil and section.getRequiresOnSight ~= nil and section:getRequiresOnSight() then
			table.insert(parts, "on sight");
		end;
		return table.concat(parts, "; ");
	end);
	return ok and text or ("? " .. tostring(text));
end;

--- The player's train passed `signal` at stop and stands before it again (MP_Takeover). If it
--- had a route from there, the signal went back to stop for it, and the server, which may
--- never have seen the train behind the signal, sends no other: the train gets this route
--- and those after it again.
function MP_Signals:onPutBack(trainId, signal)
	local id = tostring(signal ~= nil and signal.persistentId or nil);
	local first;
	for _, route in pairs(MP_World.routes) do
		if route.trainId == trainId and route.signal == id then
			first = route;
		end;
	end;
	local dropped = self:droppedRoute(trainId, id);
	if first == nil and dropped ~= nil and not dropped.cancelled then
		first = dropped.route;
	end;
	if first == nil then
		return;		-- the server let it no further: its route is still to come
	end;
	local again = { first };
	for _, route in pairs(MP_World.routes) do
		local applied = self.applied[route.key];
		if route.trainId == trainId and route ~= first and (route.seq or 0) > (first.seq or 0)
				and (applied == nil or not applied.routeSection._hasTrainEntered) then
			table.insert(again, route);
		end;
	end;
	table.sort(again, function(a, b) return (a.seq or 0) < (b.seq or 0); end);
	for _, route in ipairs(again) do
		self:destroy(route.key);
		MP_World:renewRoute(route);
	end;
	if dropped ~= nil then
		self.dropped[trainId][id] = nil;
	end;
	self.stats.again = (self.stats.again or 0) + 1;
	log("Route of signal %s for train %d set again: the train was put back before it", id, trainId);
end;

--- Shows a route again whose signal went back to stop although its train isn't there yet: the
--- route is still set and locked for it.
function MP_Signals:keepShown(applied, time)
	local section, signal = applied.routeSection, applied.signal;
	if not section.onRouteSetCalled or section._hasTrainEntered or signal.getShowsStopAspect == nil or signal.onRouteSet == nil
			or not signal:getShowsStopAspect() or section.getRequiresOnSight ~= nil and section:getRequiresOnSight() then
		applied.stopSince = nil;
		return;
	end;
	applied.stopSince = applied.stopSince or time;
	if time - applied.stopSince < STOP_AGAIN or (applied.shownAgain or 0) >= MAX_SHOW_AGAIN then
		return;
	end;
	applied.stopSince = nil;
	applied.shownAgain = (applied.shownAgain or 0) + 1;
	self.stats.shownAgain = (self.stats.shownAgain or 0) + 1;
	local before = tostring(signal.currentAspect);
	signal:onRouteSet(section);
	logRoute("again", applied, "Signal %s was at stop (%s) although the route of train %s is set: shown again, now %s", MP_Signals.nameOf(signal),
		before, trainName(applied.route.trainId), tostring(signal.currentAspect));
end;

--- The player waits at a signal at stop: what became of the route goes to the log.
function MP_Signals:watchDriver(time)
	local driving = MP_Takeover ~= nil and MP_Takeover.driving or nil;
	local composition = driving ~= nil and driving.composition or nil;
	if composition == nil or g_controlCenter.getNextSignalTriggersForComposition == nil or composition.getCurrentSpeed == nil
			or math.abs(composition:getCurrentSpeed(true) or 0) > 0.5 then
		self.waiting = nil;
		return;
	end;
	local _, signals = g_controlCenter:getNextSignalTriggersForComposition(composition, WAIT_RANGE);
	local signal = signals ~= nil and signals[1] or nil;
	if signal == nil or not signal:getShowsStopAspect() then
		self.waiting = nil;
		return;
	end;
	local waiting = self.waiting;
	if waiting == nil or waiting.signal ~= signal then
		self.waiting = { signal = signal, logAt = time + WAIT_LOG };
	elseif time >= waiting.logAt then
		waiting.logAt = time + WAIT_LOG_AGAIN;
		log("Train %s waits at signal %s: %s", trainName(driving.trainId), MP_Signals.nameOf(signal), self:describeRoute(driving.trainId, signal));
	end;
end;

--- Brings the game's routes in line with the wanted ones.
function MP_Signals:manage()
	local time = now();

	-- in the order the server set them, so a train's routes link up (previousOf)
	local order = {};
	for _, wanted in pairs(MP_World.routes) do
		table.insert(order, wanted);
	end;
	table.sort(order, function(a, b) return (a.seq or 0) < (b.seq or 0); end);
	for _, wanted in ipairs(order) do
		local key = wanted.key;
		local applied = self.applied[key];
		if applied ~= nil and applied.route ~= wanted then
			self:destroy(key);			-- the server changed the route for this signal
			applied = nil;
		end;
		if applied == nil then
			local ok, routeSection, signalOrReason = pcall(self.apply, self, wanted);
			if ok and routeSection ~= nil then
				self.applied[key] = { routeSection = routeSection, route = wanted, appliedAt = time, signal = signalOrReason };
				self.stats.set = self.stats.set + 1;
			else
				self.stats.failed = self.stats.failed + 1;
				warnOnce(wanted.signal, "Cannot set the route of signal %s: %s", tostring(wanted.signal),
					tostring(ok and signalOrReason or routeSection));
				self:noteDropped(wanted, "it could not be built: " .. tostring(ok and signalOrReason or routeSection));
				MP_World:removeRoute(key);
			end;
		end;
	end;

	for key, applied in pairs(self.applied) do
		local routeSection = applied.routeSection;
		if MP_World.routes[key] ~= applied.route then
			self.stats.cancelled = self.stats.cancelled + 1;
			if applied.slowLine and not routeSection.isRouteSet then
				log("Route of signal %s for train %s never set: cancelled by the server %.0f s after its turn came", MP_Signals.nameOf(applied.signal),
					trainName(applied.route.trainId), time - applied.turnAt);
			end;
			self:noteDropped(applied.route, "cancelled by the server", true);
			self:destroy(key);
		elseif routeSection.isKilled then
			-- released by the game: the train has passed
			self.applied[key] = nil;
			self.stats.released = self.stats.released + 1;
			self:noteDropped(applied.route, "released, the train passed the signal");
			MP_World:removeRoute(key);
		else
			-- follow the puppet (it may have been respawned)
			local composition = MP_Signals.compositionOf(applied.route.trainId);
			if routeSection.trainComposition ~= composition then
				routeSection.trainComposition = composition;
			end;
			if routeSection.mpAspectRoute ~= applied.route.aspectRoute then
				-- the server's signal shows more now: so does this one, if its route is set already
				routeSection.mpAspectRoute = applied.route.aspectRoute;
				if routeSection.onRouteSetCalled and not routeSection._hasTrainEntered and applied.signal.onRouteSet ~= nil then
					applied.signal:onRouteSet(routeSection);
				end;
			end;
			self:noteAspect(applied);
			self:keepShown(applied, time);
			self:compareShown(applied, time);
			if applied.turnAt == nil and MP_Signals.isItsTurn(routeSection) then
				applied.turnAt = time;
			end;
			if applied.slowLine and routeSection.isRouteSet then
				applied.slowLine = false;
				log("Route of signal %s for train %s set now, %.0f s after its turn came", MP_Signals.nameOf(applied.signal),
					trainName(applied.route.trainId), time - applied.turnAt);
			end;
			local giveUp;		-- why
			if not routeSection.isRouteSet and not applied.slowLogged and applied.turnAt ~= nil and time - applied.turnAt > SLOW_SET then
				applied.slowLogged = true;
				self.stats.slow = (self.stats.slow or 0) + 1;
				local ok, why = pcall(MP_Signals.whyNotSet, routeSection);
				applied.slowLine = logRoute("slow", applied, "Route of signal %s to %s for train %s not set after %.0f s: %s", MP_Signals.nameOf(applied.signal),
					MP_Signals.nameOf(MP_Signals:getSignal(applied.route.target)), trainName(applied.route.trainId), SLOW_SET,
					tostring(ok and why or ("? " .. tostring(why))));
			end;
			if not routeSection.isRouteSet then
				if MP_Signals.hasPassed(applied) then
					self.stats.passedFirst = self.stats.passedFirst + 1;
					giveUp = "the train passed the signal before the route was set";
					logRoute("passed", applied, "Route of signal %s for train %s given up: %s", MP_Signals.nameOf(applied.signal), trainName(applied.route.trainId), giveUp);
				end;
			end;
			local patience = routeSection.isRouteSet and ENTER_GIVE_UP or SET_GIVE_UP;
			if giveUp == nil and not routeSection._hasTrainEntered and time - (applied.waitsFrom or applied.appliedAt) > patience then
				if MP_Signals.isComing(applied) then
					applied.waitsFrom = time;		-- it may take its time: the server sends the route only once
				else
					self.stats.gaveUp = self.stats.gaveUp + 1;
					giveUp = string.format("%s for %.0f s, and the train is not on its way to the signal", routeSection.isRouteSet and "not used" or "not set", patience);
					logRoute("gave up", applied, "Route of signal %s for train %s given up: %s", MP_Signals.nameOf(applied.signal), trainName(applied.route.trainId), giveUp);
				end;
			end;
			if giveUp ~= nil then
				self:noteDropped(applied.route, giveUp);
				self:destroy(key);
				MP_World:removeRoute(key);
			end;
		end;
	end;
	self:watchDriver(time);
end;

function MP_Signals:updateNoPause(dt)
	if not MP_Signals.isActive() then
		if next(self.applied) ~= nil and g_controlCenter ~= nil then
			self:destroyAll();
		end;
		self.applied = {};
		self.passed, self.dropped, self.waiting, self.logged = {}, {}, nil, nil;
		return;
	end;

	self.manageTimer = (self.manageTimer or 0) - dt;
	if self.manageTimer > 0 then
		return;
	end;
	self.manageTimer = MANAGE_INTERVAL;

	local ok, err = pcall(self.manage, self);
	if not ok then
		warnOnce("manage:" .. tostring(err), "Error: %s", tostring(err));
	end;
end;

function MP_Signals:getStatusText()
	local count, set = 0, 0;
	for _, applied in pairs(self.applied) do
		count = count + 1;
		if applied.routeSection.isRouteSet then
			set = set + 1;
		end;
	end;
	local s = self.stats;
	return string.format("routes %d (%d set), wanted %d; total set %d, released %d, cancelled %d, failed %d, given up %d, too late %d, slow %d, set behind the train %d, set again %d, shown again %d; signals as the server expects %d, others %d",
		count, set, MP_World.routeCount or 0, s.set, s.released, s.cancelled, s.failed, s.gaveUp, s.passedFirst, s.slow or 0, s.setBehind or 0, s.again or 0, s.shownAgain or 0,
		s.asExpected or 0, s.differs or 0);
end;

MP_Gate.addListener(MP_Signals);
