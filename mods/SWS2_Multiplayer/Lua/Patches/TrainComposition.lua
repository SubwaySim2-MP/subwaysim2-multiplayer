--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/TrainComposition.lua
--
-- Server trains: the game neither removes them nor plans their routes. The one the player
-- drives keeps its open doors while the game has taken its bodies (MP_Doors).
--
-- Patched game code, to be checked after a game update:
--   RailVehicle/TrainComposition.lua: assignTimetable, destroy, isPlayerInside, onPassedStopSignal,
--     onIllegalTurnaroundDetected, onCollided, onDerailed, despawnVehicles, spawnVehicles (the
--     only way the bodies of a composition go and come back, also spread over frames)
--   TrainAIController: update, onTimetableCompleted; Timetable: shouldRunForCurrentDensity
--   Overridden on the instances.
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_Takeover ~= nil and MP_Takeover.internal ~= nil then

local log = MP_Takeover.internal.log;

--- The ControlCenter doesn't get the train's timetables: its local trip has no route sections
--- of ours, and with orders it would plan routes and turnarounds from where the player took the
--- train over (TaskAssignTimetable at each new service). The server sets the routes.
function MP_Takeover.keepFromControlCenter(composition)
	composition.assignTimetable = nil;		-- the class's
	local assignTimetable = composition.assignTimetable;
	composition.assignTimetable = function(c, timetable, isClone, firstStopIndex)
		c.timetable = nil;			-- nothing to take back there either
		return assignTimetable(c, timetable, isClone, firstStopIndex, true);
	end;
end;

--- The server runs it, whatever traffic density is set here.
function MP_Takeover.alwaysRuns(timetable)
	timetable.shouldRunForCurrentDensity = function()
		return true;
	end;
end;

--- The game's AI may not remove a train the server owns: traffic density doesn't apply,
--- and at the end of its timetable the next service follows, or the server gets it back.
function MP_Takeover:guard(ai, timetable)
	local composition = ai.trainComposition;
	MP_Takeover.alwaysRuns(timetable);

	local update = ai.update;
	ai.update = function(controller, dt)
		if MP_Takeover.isDrivingComposition(composition) and MP_Takeover.driving.serviceEnded then
			return;		-- updateNoPause decides what comes next
		end;
		composition.mpNoDestroy = true;
		-- at stops with leaveCab the game's AI waits until the player has got off
		-- (TrainAIController.updateWaitForDeparture): one who is away would block the line
		rawset(composition, "isPlayerInside", function() return false; end);
		local ok, err = pcall(update, controller, dt);
		rawset(composition, "isPlayerInside", nil);
		composition.mpNoDestroy = nil;
		if not ok then
			error(err, 0);
		end;
	end;
	ai.onTimetableCompleted = function()
		MP_Takeover:onLocalServiceEnded(composition);
	end;

	if not composition.mpDestroyGuard then
		composition.mpDestroyGuard = true;
		local destroy = composition.destroy;
		composition.destroy = function(c, ...)
			if c.mpNoDestroy then
				if not c.mpDestroyWarned then
					c.mpDestroyWarned = true;
					log("The game's AI wanted to remove train %s: kept, the server owns it", tostring(c.mpTrainId));
				end;
				return;
			end;
			return destroy(c, ...);
		end;
	end;
end;

--- Far from the player the game takes a train's bodies (updateVisibility), and its doors
--- with them: those of the standing train the player drives are kept from right before that
--- until right after the bodies are back.
function MP_Takeover.watchBodies(driving)
	local composition = driving.composition;
	composition.despawnVehicles, composition.spawnVehicles = nil, nil;		-- the class's
	local despawn, spawn = composition.despawnVehicles, composition.spawnVehicles;
	local function safely(what, ...)
		local ok, result = pcall(what, ...);
		if not ok then
			log("Train %d: its doors while far away: %s", driving.trainId, tostring(result));
		end;
		return ok and result or nil;
	end;
	composition.despawnVehicles = function(c, ...)
		-- (not virtual: all bodies are there; else a spread spawn ends, what is kept stays)
		if not c.isVirtual and MP_Takeover.isStanding(c) then
			safely(MP_Doors.keep, driving);
		end;
		return despawn(c, ...);
	end;
	composition.spawnVehicles = function(c, ...)
		if not c.isVirtual then
			return spawn(c, ...);		-- every frame while the player sits in the cab
		end;
		local kept = safely(MP_Doors.kept, driving);	-- now: what was locked meanwhile stays so
		spawn(c, ...);
		if kept ~= nil then
			safely(MP_Doors.restore, driving, kept);
		end;
	end;
end;

function MP_Takeover.unguard(composition)
	if composition ~= nil then
		rawset(composition, "assignTimetable", nil);		-- keepFromControlCenter
		rawset(composition, "despawnVehicles", nil);		-- watchBodies
		rawset(composition, "spawnVehicles", nil);
	end;
	if composition ~= nil and composition.mpDestroyGuard then
		rawset(composition, "destroy", nil);		-- the class's again
		composition.mpDestroyGuard, composition.mpNoDestroy, composition.mpDestroyWarned = nil, nil, nil;
	end;
end;

--- Ours besides the game's own handler (statistics, the message; it would end a scenario).
function MP_Takeover:watchRedSignals(composition)
	composition.onPassedStopSignal = nil;		-- the class's
	local onPassedStopSignal = composition.onPassedStopSignal;
	composition.onPassedStopSignal = function(c, signal, ...)
		if onPassedStopSignal ~= nil then
			onPassedStopSignal(c, signal, ...);
		end;
		if SettingsManager ~= nil and SettingsManager.getIsRedSignalAllowed ~= nil and SettingsManager.getIsRedSignalAllowed() then
			return;		-- the game's developer setting
		end;
		self:onPassedRed(c, signal);
	end;
end;

end;

if MP_Puppets ~= nil and MP_Puppets.internal ~= nil then

function MP_Puppets.overrideHandlers(composition, controller)
	-- the server decides where its trains go: no local despawning
	composition.onPassedStopSignal = function()
	end;
	composition.onIllegalTurnaroundDetected = function()
	end;
	composition.onCollided = function()
	end;
	composition.onDerailed = function()
		controller.needsRespawn = true;
		controller.respawnReason = "it derailed here";
	end;
end;

end;
