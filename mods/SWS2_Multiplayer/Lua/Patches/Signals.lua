--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/Signals.lua
--
-- A server train's own route sections don't count against it.
--
-- Patched game code, to be checked after a game update:
--   ControlCenter/ControlCenter.lua: isPathLocked
--   ControlCenter/Interlocking/InterlockingManager.lua: _isPartFree, getAspectForSection, onRouteShown, _routesBySignal
--   ControlCenter/MainSignal.lua (and signal scripts): getAutoBlockFreeBlocks, getActiveDepartingRoute
--   Overridden on the instances.
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_Signals ~= nil and MP_Signals.internal ~= nil then

local asTrain = MP_Signals.internal.asTrain;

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

end;
