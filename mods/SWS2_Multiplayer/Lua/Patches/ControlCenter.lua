--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/ControlCenter.lua
--
-- No local AI trains; departures, platforms and course numbers come from the server.
--
-- Patched game code, to be checked after a game update:
--   ControlCenter/ControlCenter.lua: _spawnTrainForTimetableAsync, onRouteSectionPendingClearance, hasTrainDeparted,
--     getNextDepartures, findTrainCompositionByTimetable, getAutomaticCourseNumber, fastForwardUntilTime, fastForwardUntilFunc
--   Overridden on the scenario's instance.
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_GameMode ~= nil and MP_GameMode.internal ~= nil then

--- No local AI trains: ControlCenter:_spawnTrainForTimetableAsync is the only place the
--- game spawns them (scenario start and dispatching). Overridden on the instance.
function MP_GameMode.disableAISpawning(controlCenter)
	if controlCenter ~= nil and not controlCenter.mpNoAISpawning then
		controlCenter.mpNoAISpawning = true;
		controlCenter._spawnTrainForTimetableAsync = function()
			return nil;
		end;

		-- Local trips only exist for the player's train, and its routes come from the
		-- server (MP_Signals). Their route sections never get local clearance.
		local pendingClearance = controlCenter.onRouteSectionPendingClearance;
		controlCenter.onRouteSectionPendingClearance = function(cc, routeSection, ...)
			if routeSection ~= nil and routeSection.trip ~= nil then
				return nil;
			end;
			return pendingClearance(cc, routeSection, ...);
		end;

		-- Server trains have no local trip, so the game would take a train as departed once
		-- its departure time is past (ControlCenter:hasTrainDeparted): a train still at the
		-- platform would vanish from the departures and the platform displays would show
		-- "Nicht einsteigen". Answer from the server train's state instead.
		local hasTrainDeparted = controlCenter.hasTrainDeparted;
		controlCenter.hasTrainDeparted = function(cc, timetable, stopIndex, ...)
			if timetable ~= nil and cc:findTripByTimetable(timetable) == nil then
				local ok, departed = pcall(MP_World.hasDeparted, MP_World, timetable, stopIndex);
				if ok and departed ~= nil then
					return departed;
				end;
			end;
			return hasTrainDeparted(cc, timetable, stopIndex, ...);
		end;

		-- Likewise the trains at the platforms, which the game lists by their local trips.
		local getNextDepartures = controlCenter.getNextDepartures;
		controlCenter.getNextDepartures = function(cc, station, ...)
			local args = { ... };
			return MP_World:nextDepartures(station, function()
				return getNextDepartures(cc, station, unpack(args));
			end);
		end;

		-- Likewise the train running a timetable: the puppet of the server train. The
		-- platform announcements ("delay" rules) and the displays' PRM symbol ask for it.
		local findComposition = controlCenter.findTrainCompositionByTimetable;
		controlCenter.findTrainCompositionByTimetable = function(cc, timetable, ...)
			local composition = findComposition(cc, timetable, ...);
			if composition == nil and timetable ~= nil and MP_Puppets ~= nil then
				local ok, train = pcall(MP_World.trainForTimetable, MP_World, timetable);
				local puppet = ok and train ~= nil and MP_Puppets.puppets[train.id] or nil;
				if puppet ~= nil and not puppet.composition.killPending then
					return puppet.composition;
				end;
			end;
			return composition;
		end;

		-- The course number each game works out from its own dispatching: the server's.
		local getCourseNumber = controlCenter.getAutomaticCourseNumber;
		controlCenter.getAutomaticCourseNumber = function(cc, timetable, ...)
			local ok, course = pcall(MP_Identity.courseOf, timetable);
			return ok and course or getCourseNumber(cc, timetable, ...);
		end;

		-- the server owns the time: no skipping ahead (waiting for departure, transitions)
		controlCenter.fastForwardUntilTime = function()
		end;
		controlCenter.fastForwardUntilFunc = function()
		end;
	end;
end;

end;
