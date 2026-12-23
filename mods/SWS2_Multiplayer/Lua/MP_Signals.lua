--
--
-- U-Bahn Sim Berlin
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
-- again. A route that cannot be set locally within a minute, or whose train already
-- passed the signal, is given up.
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
local SLOW_SET			= 5.0;		-- s: a route not set this long after its turn came (the train's previous one is set) is logged once with the reason

MP_Signals.applied	= MP_Signals.applied or {};		-- route key -> { routeSection, route, appliedAt, signal }
MP_Signals.stats	= MP_Signals.stats or { set = 0, released = 0, cancelled = 0, failed = 0, gaveUp = 0, passedFirst = 0 };
MP_Signals.warned	= MP_Signals.warned or {};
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
						if route.aspect ~= "Hp4" and routeSection.getRequiresOnSight ~= nil and routeSection:getRequiresOnSight() then
							break;		-- the signal would stay at stop: only Hp4 lets a train run on sight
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
	if not routeSection:initialize(true) then
		return nil, "route section could not be initialized";
	end;
	local previous = self:previousOf(wanted.trainId, signal);
	if previous ~= nil then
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

--- The train's route that ends at `signal` (the one before a route from there), or nil.
function MP_Signals:previousOf(trainId, signal)
	for _, applied in pairs(self.applied) do
		local section = applied.routeSection;
		if applied.route.trainId == trainId and not section.isKilled and section.targetTrigger ~= nil
				and section.targetTrigger.signal == signal then
			return section;
		end;
	end;
	return nil;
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
	if stats.setBehind <= 20 then
		local wanted = routeSection.mpWanted;
		log("Route of signal %s for train %s set after the train had entered it: signal put back to stop",
			tostring(wanted ~= nil and wanted.signal), tostring(routeSection.mpTrainId));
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

--- Has the train's puppet already driven past the signal (the route came too late)?
function MP_Signals.hasPassed(applied)
	local composition, controller = MP_Signals.compositionOf(applied.route.trainId);
	local trigger = applied.signal ~= nil and applied.signal.triggerVisual or nil;
	if composition == nil or controller == nil or trigger == nil then
		return false;
	end;
	local segment, distance = controller:getLeadingEnd(controller.direction or 1);
	local connected, length = RailwaySystem.getDistanceBetweenSegments(trigger.segmentId, trigger.distance, segment, distance, PASSED_HOPS);
	return connected == true and length ~= nil and length > 1.0;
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
				MP_World:removeRoute(key);
			end;
		end;
	end;

	for key, applied in pairs(self.applied) do
		local routeSection = applied.routeSection;
		if MP_World.routes[key] ~= applied.route then
			self.stats.cancelled = self.stats.cancelled + 1;
			self:destroy(key);
		elseif routeSection.isKilled then
			-- released by the game: the train has passed
			self.applied[key] = nil;
			self.stats.released = self.stats.released + 1;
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
			if applied.turnAt == nil and MP_Signals.isItsTurn(routeSection) then
				applied.turnAt = time;
			end;
			local giveUp = false;
			if not routeSection.isRouteSet and not applied.slowLogged and applied.turnAt ~= nil and time - applied.turnAt > SLOW_SET then
				applied.slowLogged = true;
				self.stats.slow = (self.stats.slow or 0) + 1;
				if self.stats.slow <= 20 then
					local ok, why = pcall(MP_Signals.whyNotSet, routeSection);
					log("Route of signal %s for train %d not set after %.0f s: %s", tostring(applied.route.signal),
						applied.route.trainId, SLOW_SET, tostring(ok and why or ("? " .. tostring(why))));
				end;
			end;
			if not routeSection.isRouteSet then
				if MP_Signals.hasPassed(applied) then
					self.stats.passedFirst = self.stats.passedFirst + 1;
					giveUp = true;
				elseif time - applied.appliedAt > SET_GIVE_UP then
					self.stats.gaveUp = self.stats.gaveUp + 1;
					giveUp = true;
				end;
			elseif not routeSection._hasTrainEntered and time - applied.appliedAt > ENTER_GIVE_UP then
				self.stats.gaveUp = self.stats.gaveUp + 1;
				giveUp = true;
			end;
			if giveUp then
				self:destroy(key);
				MP_World:removeRoute(key);
			end;
		end;
	end;
end;

function MP_Signals:updateNoPause(dt)
	if not MP_Signals.isActive() then
		if next(self.applied) ~= nil and g_controlCenter ~= nil then
			self:destroyAll();
		end;
		self.applied = {};
		self.passed = {};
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
	return string.format("routes %d (%d set), wanted %d; total set %d, released %d, cancelled %d, failed %d, given up %d, too late %d, slow %d, set behind the train %d",
		count, set, MP_World.routeCount or 0, s.set, s.released, s.cancelled, s.failed, s.gaveUp, s.passedFirst, s.slow or 0, s.setBehind or 0);
end;

MP_Gate.addListener(MP_Signals);
