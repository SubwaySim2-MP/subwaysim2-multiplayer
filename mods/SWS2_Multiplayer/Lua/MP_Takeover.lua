--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Takeover.lua
--
-- Taking over a server train, as in SimRail.
--
-- The player walks into the cab of a server train standing at a platform with open doors
-- and sits down; the game asks whether to take over the service
-- (SSB_FreePlayController:promptAITakeover, replaced for server trains). On "yes" the
-- server is asked (TAKEOVER_REQUEST); when it grants it, the train is this client's:
--   * mode "player": the player drives (SSB_FreePlayController:startService: player tasks
--     for the timetable, displays), with the game's physics. This is where every take-over
--     starts. The server still sets the signals (MP_Signals)
--   * mode "ai": the game's own AI drives it here (TrainAIController with the train's
--     timetable, as after the sandbox's hand-over to the AI): it waits for the
--     departure time, closes the doors and drives by the signals. Back to "player" with
--     the menu action "Take control" or by sitting down in the cab, while the train stands
--     (the game's take-over leaves the cab active)
-- "Hand Over Service" (the sandbox's own menu tile and question, also its prompt after
-- leaving the cab for long) goes back to mode "ai". At the end of the timetable the train
-- goes on with its next service, in the same mode, as long as there is one (nextService); a
-- player sees a summary first and may release the train instead (MP_Debriefing).
-- A player who stands for long although the signal lets the train go gets a warning, then
-- the local AI drives (PLAYER_IDLE from the server, `idle_takeover` in its config).
-- A player who passes a red signal gets their train put back before it while the screen is
-- dark (onPassedRed). The game calls it passed only without a substitute signal, an order
-- to drive on sight or the like.
-- A player who stops at a terminus or in a siding before the whole train is past the signal it
-- leaves by gets told to move up. If they change ends there all the same, their train is put
-- back before that signal in the same way (watchExit): from behind it no route can be set.
-- The server may take a train back from a player, as one that still doesn't get on
-- (TRAIN_CONTROL, takenBack); its chat message says why.
-- "Release Train" (menu), the end of the last service, leaving the session or the train
-- going away give it back to the server; the puppet follows the server again where the
-- train is.
-- Questions and messages are the sandbox's own texts where it has one ("$SSB_FreePlay_"),
-- with the sandbox's service name ("U2 (Pankow - Ruhleben)"); the rest are MP_Texts.
-- In both modes the server sees a player's train: 20 times a second the client reports the
-- train's front (its end with the cab in use; the other one while it drives backwards), its
-- speed and acceleration, when
-- that was (the server's clock) and whether doors are open (PLAYER_TRAIN; the server passes
-- it on at once), which doors are unlocked or open when that changed (PLAYER_DOORS,
-- MP_Doors), and what changed of its lights, cabs and announcements (PLAYER_VEHICLE,
-- MP_Vehicle). Everybody else sees it as a puppet following the server.
-- While the local AI drives, the game may not destroy the train (traffic density, end of
-- the timetable): the server owns it.
--
--
-- Author:	divadsn
-- Date:	19/12/2026
--
--
MP_Takeover = MP_Takeover or {};

local REPORT_INTERVAL	= 0.05;		-- s between position reports of a moving train
local STILL_INTERVAL	= 0.1;		-- s: of a standing one, and between looks at its doors
local ACCEL_LIMIT		= 4.0;		-- m/s2: more is no driving (a collision, put back)
local REQUEST_TIMEOUT	= 5.0;		-- s waiting for the server's answer
local RED_DISTANCE		= 5.0;		-- m before the red signal a train that passed it is put back (the server allows 50; less: MP_Puppets.roomBehind)
local EXIT_INTERVAL		= 0.5;		-- s between looks for a signal a train that stopped short stands past
local EXIT_HINT_AFTER	= 3.0;		-- s it stands before its player is told
local EXIT_RANGE		= 30.0;		-- m before its stop point at most (the server's PLAYER_STOP_TOLERANCE)
local EXIT_GAP			= 0.5;		-- m it stands before that signal at least once it moved up
local EXIT_HOPS			= 24;		-- segments to search
local BACKWARDS			= 0.05;		-- m/s away from the cab in use, with the reverser at R: the train drives backwards
local FADE_OUT			= 0.5;		-- s until the screen is dark
local DARK				= 1.5;		-- s it stays dark
local FADE_IN			= 1.0;		-- s until it is back

MP_Takeover.stats = MP_Takeover.stats or { requested = 0, granted = 0, denied = 0, handedBack = 0 };

local function now()
	return MP_Net.now();
end;

local function log(text, ...)
	MP_Net.log("[Takeover] " .. text, ...);
end;

local function connection()
	return MP_Session.server ~= nil and MP_Session.server.connection or nil;
end;

--- What MP_Vehicle has to tell about the train: lights, cabs, horn, announcements.
local function sendVehicle(data)
	MP_Net:sendReliable(connection(), MP_Msg.PLAYER_VEHICLE, data);
end;

function MP_Takeover.myPlayerId()
	return MP_Session.server ~= nil and MP_Session.server.playerId or nil;
end;

---------------------------------------------------------------------------------------
-- may it be taken over?

--- Background traffic (its timetable is `hidden`: U2, S-Bahn, depot runs): only the AI
--- drives it. By the trip the train is on now, as a depot run may go on as a normal service;
--- before the puppet has a timetable, by the one it was spawned with.
function MP_Takeover.isBackground(trainId)
	local puppet = MP_Puppets.puppets[trainId];
	local timetable = puppet ~= nil and puppet.composition.timetable or nil;
	if timetable ~= nil and timetable.isHidden ~= nil then
		return timetable:isHidden() == true;
	end;
	local train = MP_World.trains[trainId];
	return train ~= nil and train.hidden == true;
end;

--- The DLC this game would need for the player to drive the train, or nil (MP_Dlc).
function MP_Takeover.missingDlc(trainId)
	local puppet = MP_Puppets.puppets[trainId];
	return puppet ~= nil and MP_Dlc.ofTrain(puppet.composition) or nil;
end;

--- A server train can be taken over while it stands at a stop with open doors and
--- nobody drives it. (The server checks again.)
function MP_Takeover.isFree(trainId)
	local train = MP_World.trains[trainId];
	return train ~= nil and not MP_Takeover.isBackground(trainId) and train.driverId == nil and train.doors == "open"
		and MP_Takeover.driving == nil and MP_Takeover.pending == nil;
end;

--- Can this player take it over? Without its DLC they may still go into its cab: there they are
--- told why not (prompt, Patches/BaseCab).
function MP_Takeover.canTakeOver(trainId)
	return MP_Takeover.isFree(trainId) and MP_Takeover.missingDlc(trainId) == nil;
end;

--- The train this client drives, or nil.
function MP_Takeover.isDriving(trainId)
	return MP_Takeover.driving ~= nil and (trainId == nil or MP_Takeover.driving.trainId == trainId);
end;

---------------------------------------------------------------------------------------
-- take-over

local STAND_SPEED = 0.5;		-- m/s: slower counts as standing

--- Whether the composition stands (taking control is only offered then).
function MP_Takeover.isStanding(composition)
	return math.abs(composition:getCurrentSpeed(true) or 0) < STAND_SPEED;
end;

--- Whether this client has taken over that composition (either mode).
function MP_Takeover.isDrivingComposition(composition)
	return MP_Takeover.driving ~= nil and composition ~= nil and MP_Takeover.driving.composition == composition;
end;

--- "ai", "player" or nil.
function MP_Takeover.getMode()
	return MP_Takeover.driving ~= nil and MP_Takeover.driving.mode or nil;
end;

--- The sandbox's name of a service: "U2 (Pankow - Ruhleben)".
local function nameOf(timetable, fallback)
	if timetable ~= nil and SSB_FreePlayController ~= nil and SSB_FreePlayController.getServiceName ~= nil then
		local ok, name = pcall(SSB_FreePlayController.getServiceName, timetable);
		if ok and name ~= nil then
			return name;
		end;
	end;
	return fallback ~= nil and fallback ~= "" and fallback or "?";
end;

MP_Takeover.nameOf = nameOf;

--- The name of the service a server train runs now, also of another player's.
function MP_Takeover.nameOfTrain(train)
	local driving = MP_Takeover.driving;
	local timetable = driving ~= nil and driving.trainId == train.id and driving.composition.timetable
		or MP_Puppets:findTimetable(train.tripKey, train.tripDay);
	local name = nameOf(timetable, train.service);
	return name ~= "?" and name or "train " .. tostring(train.id);
end;

local function serviceName(driving)
	return nameOf(driving.composition.timetable, driving.service);
end;

local T = function(...)
	return MP_Texts.get(...);
end;

local function doorsOpen(composition)
	if composition.isVirtual and MP_Takeover.isDrivingComposition(composition) and MP_Takeover.isStanding(composition) then
		-- the bodies are gone, and allDoorsClosed sees no door without them
		return MP_Doors.openWithoutBodies(MP_Takeover.driving);
	end;
	return composition.allDoorsClosed ~= nil and not composition:allDoorsClosed();
end;

--- Replaces SSB_FreePlayController:promptAITakeover for server trains: sitting down in
--- a cab of a free server train asks to take it over; in one's own train driven by the
--- local AI it asks to take control.
function MP_Takeover:prompt(freePlay, cab)
	local composition = cab:getVehicle():getTrainComposition();
	local trainId = composition.mpTrainId;
	local train = MP_World.trains[trainId];

	if MP_Takeover.isDrivingComposition(composition) then
		local driving = self.driving;
		if driving.mode == "ai" then
			-- as the sandbox asks in the cab of an AI train
			freePlay:showConfirmation(T("$SSB_FreePlay_ConfirmServiceTakeover", serviceName(driving)), function()
				self:takeControl(freePlay);
			end, nil);
		end;
		return;
	end;

	local function leaveSeat()
		if cab.currentUser ~= nil then
			cab:setCurrentUser(nil);
		end;
	end;

	if train == nil or composition.timetable == nil then
		freePlay:showMessage(train == nil and "$SSB_FreePlay_TargetTrainUnavailable" or "$SSB_FreePlay_AITrainNoService");
		leaveSeat();
		return;
	end;
	local missing = MP_Takeover.missingDlc(trainId);
	if missing ~= nil then
		freePlay:showMessage(T("$MP_Takeover_NeedsDlc", MP_Dlc.title(missing)));
		leaveSeat();
		return;
	end;
	if not MP_Takeover.canTakeOver(trainId) then
		freePlay:showMessage(T(train.driverId ~= nil and "$MP_Takeover_DrivenByOther"
			or self.driving ~= nil and "$MP_Takeover_ReleaseFirst"
			or MP_Takeover.isBackground(trainId) and "$SSB_FreePlay_AITrainNoService"
			or "$MP_Takeover_OnlyAtPlatform"));
		leaveSeat();
		return;
	end;

	freePlay:showConfirmation(T("$SSB_FreePlay_ConfirmServiceTakeover", nameOf(composition.timetable, train.service)), function()
		self:request(trainId, freePlay, cab);
	end, leaveSeat);
end;

function MP_Takeover:request(trainId, freePlay, cab)
	if self.pending ~= nil or connection() == nil then
		return;
	end;
	self.pending = { trainId = trainId, freePlay = freePlay, cab = cab, since = now() };
	self.stats.requested = self.stats.requested + 1;
	MP_Net:sendReliable(connection(), MP_Msg.TAKEOVER_REQUEST, { trainId = trainId });
end;

--- TAKEOVER_REPLY from the server.
function MP_Takeover:onReply(data)
	local pending = self.pending;
	if pending == nil or pending.trainId ~= data.trainId then
		return;
	end;
	self.pending = nil;
	if data.ok ~= 1 then
		self.stats.denied = self.stats.denied + 1;
		pending.freePlay:showMessage(T("$MP_Takeover_Denied", tostring(data.reason)));
		if pending.cab.currentUser ~= nil then
			pending.cab:setCurrentUser(nil);
		end;
		return;
	end;
	self.stats.granted = self.stats.granted + 1;
	local ok, err = pcall(self.startDriving, self, pending);
	if not ok then
		log("Error taking over train %d: %s", pending.trainId, tostring(err));
		pcall(pending.freePlay.showMessage, pending.freePlay, "$SSB_FreePlay_TimetableAssignmentFailed");
		self:handBack("error");
	end;
end;

--- The server granted the take-over: the train is ours and the player drives it.
function MP_Takeover:startDriving(pending)
	local trainId = pending.trainId;
	local puppet = MP_Puppets.puppets[trainId];
	local train = MP_World.trains[trainId];
	if puppet == nil or train == nil then
		error("the train is gone");
	end;
	local composition = puppet.composition;
	local timetable = composition.timetable;
	if timetable == nil then
		error("the train has no timetable here");
	end;
	local stopIndex = math.max(train.stopIndex or 1, 1);

	MP_Puppets:release(trainId);		-- the puppet controller lets go
	self.driving = { trainId = trainId, composition = composition, freePlay = pending.freePlay,
		service = train.service, reportTimer = 0 };
	MP_Debriefing.startRecord(pending.freePlay.scenario);
	MP_Takeover.watchBodies(self.driving);
	log("Took over train %d (%s)", trainId, tostring(train.service));
	if not self:startPlayer(pending.freePlay, timetable, stopIndex) then
		self:startLocalAI(timetable, stopIndex, true);
		pending.freePlay:showMessage(T("$MP_Takeover_AIDrives", serviceName(self.driving)));
	end;
end;

--- The player drives our train: the sandbox's own take-over, from the stop stopIndex.
---@return boolean started (if not, nothing drives the train)
function MP_Takeover:startPlayer(freePlay, timetable, stopIndex)
	local driving = self.driving;
	local composition = driving.composition;
	-- AI off first: the game's take-over then keeps the cab as it is (it shuts down the
	-- active cab of a train it takes from the AI)
	composition:setIsAIControlled(false);
	driving.ai = nil;
	self:watchRedSignals(composition);
	MP_Takeover.keepFromControlCenter(composition);
	MP_Debriefing.keepLogin(freePlay.scenario.tasks);		-- WORKAROUND, see there
	local ok, started, reason = pcall(freePlay.startService, freePlay, composition, timetable, stopIndex, nil, false);
	if not ok or not started then
		log("Train %d: taking control failed: %s", driving.trainId, tostring(ok and reason or started));
		pcall(freePlay._clearPlayerTasks, freePlay);
		pcall(freePlay._clearService, freePlay);
		return false;
	end;
	driving.mode, driving.idle = "player", nil;
	driving.playerTimetable, driving.playerStop = timetable, stopIndex;
	MP_Debriefing.addSummary(freePlay.scenario, timetable);
	freePlay:showMessage("$SSB_FreePlay_ServiceTakenOver", serviceName(driving));
	log("Train %d: the player has control", driving.trainId);
	return true;
end;

---------------------------------------------------------------------------------------
-- local AI

--- The game's AI drives our train: a TrainAIController with the train's timetable.
---@param atStop boolean standing at the stop stopIndex (departs from there), else on its way to it
function MP_Takeover:startLocalAI(timetable, stopIndex, atStop)
	local driving = self.driving;
	local composition = driving.composition;
	if composition:getIsAIControlled() then
		composition:setIsAIControlled(false);		-- the puppet's controller goes
	end;
	composition:setIsAIControlled(true, true);		-- a new TrainAIController, set up here
	local ai = composition.aiController;
	if ai == nil then
		error("the game created no AI controller");
	end;
	self:guard(ai, timetable);
	ai:onTimetableChanged(timetable, stopIndex, atStop);
	driving.mode, driving.ai = "ai", ai;
end;

--- Which way the train has to face at the stop, by the game's own rule (SSB_TaskStack.
--- generateFromTimetable), or nil if it doesn't stand there.
local function directionAt(composition, stop)
	local platform = stop ~= nil and stop.direction ~= nil and stop.station:getPlatform(stop.platform) or nil;
	if platform == nil then
		return nil;
	end;
	local _, trainDirection = composition:occupiesSection(platform.segments, platform.sourceDistance, platform.targetDistance);
	if trainDirection == nil or trainDirection == 0 then
		return nil;
	end;
	local leaves = stop.direction > 1 and -1 or 1;
	return (stop.turnAround and -leaves or leaves) * trainDirection;
end;

--- Before the local AI takes a standing train over from the player: which cab does it start from?
--- The game's AI changes ends only at a stop with turnAround, on its way through the stop.
---@return boolean|nil atStop for startLocalAI; nil: nothing to do about the cab
function MP_Takeover:prepareCab(timetable, stopIndex)
	local composition = self.driving.composition;
	if not MP_Takeover.isStanding(composition) then
		return nil;
	end;
	local stop = timetable:getStop(stopIndex);
	local direction = directionAt(composition, stop);
	if direction == nil then
		return nil;
	end;
	if composition:getActiveDirection() ~= direction then
		if stop.turnAround then
			return false;		-- not turned yet: the AI goes through the stop from its start, and changes ends
		end;
		-- the player was to change ends for this service, and hasn't
		local active = composition:getActiveCab();
		if active ~= nil then
			composition:deactivateCab(active);
		end;
	elseif not stop.turnAround then
		return nil;
	end;
	if composition:getActiveCab() == nil then
		local cab = composition:getCabForDirection(direction);
		if cab ~= nil then
			composition:activateCab(cab);
		end;
	end;
	return stop.turnAround and true or nil;		-- turned already: not once more
end;

local function destroyLocalTrip(composition)
	local trip = g_controlCenter ~= nil and g_controlCenter:findTripByComposition(composition) or nil;
	if trip ~= nil then
		trip:destroy(true);
	end;
end;

--- The local AI finished the train's timetable. Handled in the next update, outside the
--- AI's own.
function MP_Takeover:onLocalServiceEnded(composition)
	if MP_Takeover.isDrivingComposition(composition) and self.driving.mode == "ai" then
		self.driving.serviceEnded = true;
	end;
end;

---------------------------------------------------------------------------------------
-- red signals

local function fade(value, duration)
	pcall(function()
		g_scenario:setScreenFade(value, duration, true);
	end);
end;

--- The player's train has just passed a red signal with its front: it stops, the screen
--- goes dark. updatePutBack does the rest.
function MP_Takeover:onPassedRed(composition, signal)
	local driving = self.driving;
	if not MP_Takeover.isDrivingComposition(composition) or driving.mode ~= "player" or self.putBack ~= nil then
		return;
	end;
	self.putBack = { driving = driving, since = now(), limit = driving.signalLimit, signal = signal };
	composition:setCurrentSpeed(0);
	fade(1, FADE_OUT);
	log("Train %d passed a red signal: it is put back before it%s", driving.trainId, MP_Signals ~= nil and MP_Signals.describeRoute ~= nil
		and string.format(". %s %s", tostring(type(signal) == "table" and signal.persistentId or signal), MP_Signals:describeRoute(driving.trainId, signal)) or "");
end;

--- The player's train has driven into the unit it is to couple, too fast (MP_Coupling): put back as
--- well, or it would stand inside the unit.
---@param direction integer the way it was going: 1 its front leads, -1 its rear
function MP_Takeover:putBackFromUnit(composition, direction)
	local driving = self.driving;
	if not MP_Takeover.isDrivingComposition(composition) or driving.mode ~= "player" or self.putBack ~= nil then
		return;
	end;
	self.putBack = { driving = driving, since = now(), limit = driving.signalLimit, direction = direction, message = "$MP_Coupling_TooFast" };
	composition:setCurrentSpeed(0);
	fade(1, FADE_OUT);
end;

--- The train stands until the screen is back; in the dark it is put back. Also when the
--- train isn't ours any more: the screen must not stay dark.
---@return boolean busy no reports of the train's position now
function MP_Takeover:updatePutBack()
	local putBack = self.putBack;
	if putBack == nil then
		return false;
	end;
	local driving = putBack.driving;
	local composition = driving.composition;
	local ours = self.driving == driving and driving.mode == "player" and not composition.killPending;
	local time = now() - putBack.since;
	if ours then
		composition:setCurrentSpeed(0);
		if putBack.placed == nil and time > FADE_OUT then
			local direction = putBack.direction or composition:getActiveDirection() == -1 and -1 or 1;
			local ok, placed = pcall(function()
				return MP_Puppets.putBack(composition, direction, putBack.metres or MP_Puppets.roomBehind(composition, direction, RED_DISTANCE));
			end);
			putBack.placed = ok and placed;
			if putBack.placed then
				-- the signal's "stop" is no limit yet, the one before it counts again
				if SpeedLimitType ~= nil and putBack.limit ~= nil then
					composition:setSpeedLimit(SpeedLimitType.Signal, putBack.limit);
				end;
				if MP_Signals ~= nil and MP_Signals.onPutBack ~= nil then
					local done, err = pcall(MP_Signals.onPutBack, MP_Signals, driving.trainId, putBack.signal);
					if not done then
						log("Train %d: its route could not be set again: %s", driving.trainId, tostring(err));
					end;
				end;
			else
				log("Train %d: cannot be put back: %s", driving.trainId, tostring(placed));
			end;
		end;
	end;
	if not ours or time > FADE_OUT + DARK then
		self.putBack = nil;
		fade(0, FADE_IN);
		if ours and putBack.placed then
			driving.freePlay:showMessage(T(putBack.message or "$MP_Takeover_PutBack"));
		end;
	end;
	return ours and putBack.placed == nil;
end;

---------------------------------------------------------------------------------------
-- stopped before the train is past the signal it leaves by

--- The end of the train its driver is at: that of the cab in use, or of the last one while the
--- player walks to the other. The composition's active direction is not it: the game turns that
--- round as soon as the reverser is at R, with the driver still in the same cab.
local function cabDirection(driving)
	local composition = driving.composition;
	local cab = composition:getActiveCab();
	if cab ~= nil then
		driving.direction = cab:getCabOrientation();
	elseif driving.direction == nil or driving.mode == "ai" then		-- the AI may have no cab at that end
		driving.direction = composition:getActiveDirection();
	end;
	return (driving.direction or 1) < 0 and -1 or 1;
end;

--- m/s in the direction the train's leading end looks; rolling back counts as standing. The end
--- that leads is the driver's, unless the train is really driven backwards.
local function forwardSpeed(driving)
	local direction = cabDirection(driving);
	local speed = driving.composition:getCurrentSpeed() or 0;
	if driving.composition:getActiveDirection() == -direction and speed * -direction > BACKWARDS then
		direction = -direction;
	end;
	return math.max(speed * direction, 0), direction;
end;

local function endOf(composition, direction)
	return MP_PuppetController.getLeadingEnd({ trainComposition = composition }, direction);
end;

--- The signal at stop under the train that counts for `direction`, near the end that leads then:
--- a train that leaves that way would be past it from the start.
---@param range number m from that end at most
---@return number|nil metres from that end
---@return table|nil signal
local function passedExit(composition, direction, range)
	local segment, distance = endOf(composition, direction);
	local from, at = endOf(composition, -direction);
	if segment == nil or from == nil then
		return nil;
	end;
	from, at = RailwaySystem.flipSegment(from, at);
	for _ = 1, 5 do
		-- (the game's search ends at the first one at stop)
		local _, signals = g_controlCenter:getNextSignalTriggers(SignalChannel.VisualLocation, from, at, nil, nil, composition:getLength());
		local signal = signals ~= nil and signals[#signals] or nil;
		if signal == nil or not signal:getShowsStopAspect() then
			return nil;
		end;
		local signalSegment, signalDistance = signal:getSegmentAndDistance();
		local connected, metres = RailwaySystem.getDistanceBetweenSegments(signalSegment, signalDistance, segment, distance, EXIT_HOPS);
		if not connected or metres == nil or metres > composition:getLength() then
			return nil;		-- beyond the train
		end;
		if metres <= range then
			return metres, signal;
		end;
		from, at = signalSegment, signalDistance + 0.1;		-- one in the middle of the siding
	end;
	return nil;
end;

--- How far the train stands before the stop point of the player's stop, or nil.
local function shortOfStop(composition, direction, stop)
	local aim, aimDistance = CCUtils.getPlatformAimSegment(stop, composition:getLength());
	local segment, distance = endOf(composition, direction);
	if aim == nil or segment == nil then
		return nil;
	end;
	local connected, metres = RailwaySystem.getDistanceBetweenSegments(segment, distance, aim, aimDistance, EXIT_HOPS);
	return connected and metres or nil;
end;

--- Does the train change ends at this stop? The game's own rule (TaskStopAtPlatform.isAtPlatform).
local function turnsAt(timetable, stopIndex)
	if timetable:getStop(stopIndex).turnAround then
		return true;
	end;
	local nextTimetable = timetable:getNumStops() <= stopIndex and timetable:getUniqueFollowupTimetable() or nil;
	return nextTimetable ~= nil and nextTimetable:getStop(1).turnAround == true;
end;

--- How far the train is to be put back to stand before a signal it is `past`, or nil if there is
--- no room for that: the track ends, or another train is on it.
local function roomBeforeExit(composition, direction, past)
	local metres = MP_Puppets.roomBehind(composition, direction, past + RED_DISTANCE);
	if metres < past + EXIT_GAP then
		return nil;
	end;
	local segment, distance = endOf(composition, -direction);
	local segments, source, target, missing = RailwaySystem.getPathByLength(segment, distance, metres);
	if segments == nil or (missing or 0) > 0.01 or g_controlCenter:isPathOccupied(segments, source, target, composition) then
		return nil;
	end;
	return metres;
end;

--- The player's train stands short of its stop point, past the signal it leaves by: no route can
--- be set from there, and the server sends none. While the player is in the cab they came in
--- with they are told to move up; once they changed ends, the train is put back before the signal.
function MP_Takeover:watchExit(dt)
	local driving = self.driving;
	driving.exitTimer = (driving.exitTimer or 0) - dt;
	if driving.exitTimer > 0 or driving.mode ~= "player" or self.putBack ~= nil then
		return;
	end;
	driving.exitTimer = EXIT_INTERVAL;
	local composition = driving.composition;
	if not MP_Takeover.isStanding(composition) then
		driving.stood = nil;
		return;
	end;
	local direction = cabDirection(driving);
	local stood = driving.stood;
	if stood == nil then
		stood = { direction = direction, since = now() };
		driving.stood = stood;
	end;
	if stood.direction == direction then
		local timetable, stopIndex = self:updatePlayerStop();
		if stood.short == nil and timetable ~= nil and stopIndex ~= nil then
			stood.short = shortOfStop(composition, direction, timetable:getStop(stopIndex));
			stood.turns = stood.short ~= nil and turnsAt(timetable, stopIndex);
		end;
		if stood.turns and not stood.told and now() - stood.since >= EXIT_HINT_AFTER and stood.short <= EXIT_RANGE then
			local past = passedExit(composition, -direction, stood.short - EXIT_GAP);
			if past ~= nil then
				stood.told = true;
				driving.freePlay:showMessage(T("$MP_Takeover_TooShort", math.ceil(past + EXIT_GAP)));
				log("Train %d stands %.1f m before its stop point, its end %.1f m before the signal it leaves by", driving.trainId,
					stood.short, past);
			end;
		end;
		return;
	end;
	if stood.short == nil or stood.short > EXIT_RANGE then
		return;		-- not at a stop
	end;
	local past, signal = passedExit(composition, direction, stood.short - EXIT_GAP);
	if past == nil then
		return;
	end;
	local metres = roomBeforeExit(composition, direction, past);
	if metres == nil then
		if not stood.noRoom then
			stood.noRoom = true;
			log("Train %d stands %.1f m past the signal it leaves by: no room to put it back yet", driving.trainId, past);
		end;
		return;
	end;
	self.putBack = { driving = driving, since = now(), limit = driving.signalLimit, signal = signal,
		direction = direction, metres = metres, message = "$MP_Takeover_MovedUp" };
	composition:setCurrentSpeed(0);
	fade(1, FADE_OUT);
	log("Train %d changed ends %.1f m past the signal it leaves by: it is put back %.1f m", driving.trainId, past, metres);
end;

--- The speed limit from the last signal, to have it back after passing a red one.
local function rememberSignalLimit(driving)
	if SpeedLimitType ~= nil and driving.composition.getSpeedLimit ~= nil then
		driving.signalLimit = driving.composition:getSpeedLimit(SpeedLimitType.Signal);
	end;
end;

---------------------------------------------------------------------------------------
-- the next service

--- The service the train goes on with after this one, or nil. The server moves the train on
--- to the same one by itself (it plans by the same follow-ups). Being parked is no service,
--- and one that needs a DLC this game doesn't have is left to the server.
function MP_Takeover.nextService(timetable)
	local nextTimetable = timetable ~= nil and timetable:getUniqueFollowupTimetable() or nil;
	if nextTimetable == nil or nextTimetable:isParking() or MP_Dlc.ofTimetable(nextTimetable) ~= nil then
		return nil;
	end;
	return nextTimetable;
end;

--- The local AI goes on with the train's next service, as the game's AI does
--- (TrainComposition:onTimetableCompleted).
---@return boolean continued
function MP_Takeover:continueWithAI()
	local driving = self.driving;
	local composition, ai = driving.composition, driving.ai;
	local timetable = MP_Takeover.nextService(composition.timetable or ai.timetable);
	if timetable == nil then
		return false;
	end;
	MP_Takeover.alwaysRuns(timetable);
	composition.timetable = nil;		-- no "unassigned" warning: the ControlCenter never knew it
	composition:assignTimetable(timetable, timetable.isAssignable == true, 1, true);
	MP_Debriefing.startRecord(driving.freePlay ~= nil and driving.freePlay.scenario or nil);
	log("Train %d: goes on with its next service", driving.trainId);
	return true;
end;

--- The player goes on with the train's next service: SSB_FreePlayController:
--- continueWithFollowupService, but the train gets the timetable too (displays,
--- announcements). In the sandbox its local trip does that; here the trip has no orders.
---@return boolean continued
function MP_Takeover:continueWithPlayer(freePlay)
	local driving = self.driving;
	local composition, scenario = driving.composition, freePlay.scenario;
	local completed = scenario.lastPlayerTimetable or freePlay.serviceTimetable;
	local timetable = MP_Takeover.nextService(completed);
	if driving.mode ~= "player" or timetable == nil or composition:getIsAIControlled() then
		return false;
	end;
	local vehicle = composition:getFirstVehicle();
	scenario.currentTask = nil;
	scenario.tasks:clear();
	scenario.tasks:setMainVehicle(vehicle, false);
	scenario.tasks:setPreviousTimetable(completed);
	scenario.lastPlayerTimetable = scenario.tasks:generateFromTimetable(timetable,
		MP_Debriefing.followupCount(timetable), true, 1, false);
	scenario.lastPlayerVehicle = vehicle;
	freePlay.serviceTimetable, freePlay.serviceStopIndex = timetable, 1;
	driving.playerTimetable, driving.playerStop = timetable, 1;
	MP_Debriefing.addSummary(scenario, timetable);
	scenario:startTask(scenario.tasks:getTask());
	log("Train %d: the player goes on with its next service", driving.trainId);
	return true;
end;

---------------------------------------------------------------------------------------
-- switching: take control, let the AI drive, release

--- Menu "Take Control" (or sitting down in the cab): the player drives from now on.
--- Only while the train stands: the game's take-over starts the player's tasks there.
function MP_Takeover:takeControl(freePlay)
	local driving = self.driving;
	if driving == nil or driving.mode ~= "ai" then
		return false;
	end;
	local composition = driving.composition;
	if not MP_Takeover.isStanding(composition) then
		freePlay:showMessage(T("$MP_Takeover_StandFirst"));
		return false;
	end;
	local ai = composition.aiController;
	local timetable = composition.timetable or (ai ~= nil and ai.timetable) or nil;
	local stopIndex = ai ~= nil and ai.currentStopIndex or 1;
	if stopIndex == nil or stopIndex < 1 then
		stopIndex = 1;
	end;
	if timetable == nil then
		freePlay:showMessage("$SSB_FreePlay_AITrainNoService");
		return false;
	end;

	if not self:startPlayer(freePlay, timetable, stopIndex) then
		freePlay:showMessage("$SSB_FreePlay_TimetableAssignmentFailed");
		self:startLocalAI(timetable, stopIndex, doorsOpen(composition));
		return false;
	end;
	return true;
end;

--- The stop the player's service is at or heads for, from the player's tasks. The game's
--- own answer (getActiveService) stays at the stop where the player took control: its
--- ControlCenter doesn't know the timetable of a server train. Tasks without a stop (cab,
--- login) keep the last one.
function MP_Takeover:updatePlayerStop()
	local driving = self.driving;
	local task = g_scenario ~= nil and g_scenario.currentTask or nil;
	if task ~= nil and task.stopIndex ~= nil and task.timetable ~= nil then
		local freePlay = driving.freePlay;
		if task.timetable ~= driving.playerTimetable and freePlay ~= nil and freePlay.serviceComposition == driving.composition then
			freePlay.serviceTimetable, freePlay.serviceStopIndex = task.timetable, task.stopIndex;		-- a service run in the same task list
		end;
		driving.playerTimetable, driving.playerStop = task.timetable, task.stopIndex;
	end;
	return driving.playerTimetable, driving.playerStop;
end;

--- A stop of a server train has another platform now. If the player drives it: the tasks and
--- the marker lead there, as when the game's own interlocking changes the player's platform
--- (SSB_FreePlayController.onPlayerTimetablePlatformModified). The game's local AI looks at
--- the timetable itself.
function MP_Takeover:onPlatformChanged(trainId, timetable, stopIndex)
	local driving = self.driving;
	if driving == nil or driving.trainId ~= trainId or driving.mode ~= "player" or driving.freePlay == nil then
		return;
	end;
	local freePlay = driving.freePlay;
	if freePlay.onPlayerTimetablePlatformModified ~= nil then
		freePlay:onPlayerTimetablePlatformModified(timetable, stopIndex);
	end;
	-- the game's function renews the current task only when the stop is a new table; the headline
	-- would keep the old platform
	local task = freePlay.scenario ~= nil and freePlay.scenario.currentTask or nil;
	local stopTask = task ~= nil and TaskStopAtPlatform ~= nil and task.cast ~= nil and task:cast(TaskStopAtPlatform) or nil;
	local stop = stopTask ~= nil and stopTask.timetable:getStop(stopTask.stopIndex) or nil;
	if stop ~= nil and tostring(stop.platform) ~= stopTask.platform then
		stopTask:onTimetableStopChanged();
	end;
	local changed = timetable:getStop(stopIndex);
	log("Train %d: platform %s in %s", trainId, tostring(changed.platform), tostring(changed.station.nameShort));
end;

--- The sandbox's "Hand Over Service" (menu tile, or its prompt after leaving the cab for
--- long): the local AI drives on from where the player's service is.
---@param message string|nil what the player is told instead of the sandbox's message
function MP_Takeover:letAIDrive(freePlay, message)
	local driving = self.driving;
	if driving == nil or driving.mode ~= "player" then
		return false;
	end;
	local composition = driving.composition;
	local _, timetable, stopIndex = freePlay:getActiveService();
	local playerTimetable, playerStop = self:updatePlayerStop();
	if playerStop ~= nil then
		timetable, stopIndex = playerTimetable, playerStop;
	end;
	timetable = timetable or composition.timetable;
	if timetable == nil then
		self:handBack("no timetable for the AI");
		freePlay:showMessage(T("$MP_Takeover_Released", serviceName(driving)));
		return true;
	end;
	pcall(freePlay._clearPlayerTasks, freePlay);
	pcall(freePlay._clearService, freePlay);
	pcall(destroyLocalTrip, composition);		-- its stops end in despawning; the server plans

	stopIndex = math.max(stopIndex or 1, 1);
	local atStop = MP_Takeover.isStanding(composition) and doorsOpen(composition);
	local ok, turned = pcall(self.prepareCab, self, timetable, stopIndex);
	if not ok then
		log("Train %d: cannot tell which cab it leaves from: %s", driving.trainId, tostring(turned));
	elseif turned ~= nil then
		atStop = turned;
	end;
	self:startLocalAI(timetable, stopIndex, atStop);
	freePlay:showMessage(message or "$SSB_FreePlay_ServiceHandedToAI", serviceName(driving));
	log("Train %d: the local AI drives", driving.trainId);
	return true;
end;

--- PLAYER_IDLE from the server: our train stands although it may go. A warning first, then
--- (0 s left) the local AI drives, until the player takes control again. Without them the
--- train goes back to the server at the end of its service: only a player who says so gets the
--- next one. The same if they don't answer the summary.
function MP_Takeover:onIdle(data)
	local driving = self.driving;
	if driving == nil or driving.trainId ~= data.trainId or driving.mode ~= "player"
		or not MP_Takeover.isStanding(driving.composition) then		-- drove on meanwhile
		return;
	end;
	local freePlay = driving.freePlay;
	if data.seconds > 0 then
		freePlay:showMessage(T("$MP_Takeover_IdleWarning", data.seconds));
	elseif MP_Debriefing.isWaiting(driving) then
		local name = serviceName(driving);
		if self:handBack("no answer to the summary") then
			freePlay:showMessage(T("$MP_Takeover_Released", name));
		end;
	elseif self:letAIDrive(freePlay, T("$MP_Takeover_IdleAI", "%s")) and self.driving == driving then
		driving.idle = true;
	end;
end;

--- Menu "Release Train": asks, then gives the train back to the server.
function MP_Takeover:promptRelease(freePlay)
	local driving = self.driving;
	if driving == nil then
		return;
	end;
	local name = serviceName(driving);
	freePlay:showConfirmation(T("$MP_Takeover_ConfirmRelease", name), function()
		if self.driving == driving and self:handBack("released") then
			freePlay:showMessage(T("$MP_Takeover_Released", name));
		end;
	end, nil);
end;

--- Has the server taken our train back? It names us as the driver soon after it granted the
--- take-over, so only afterwards nobody or someone else means that.
function MP_Takeover:takenBack()
	local driving, train = self.driving, MP_World.trains[self.driving.trainId];
	local isOurs = train.driverId ~= nil and train.driverId == MP_Session.server.playerId;
	driving.confirmed = driving.confirmed or isOurs;
	return driving.confirmed and not isOurs;
end;

--- The game lets go of our train: the player's tasks and service, our guards, the local trip.
local function letGo(driving)
	if driving.mode == "player" and driving.freePlay ~= nil then
		pcall(driving.freePlay._clearPlayerTasks, driving.freePlay);
		pcall(driving.freePlay._clearService, driving.freePlay);
	end;
	MP_Takeover.unguard(driving.composition);
	pcall(destroyLocalTrip, driving.composition);
end;

--- The player gets out of the cab of a server train that is about to go, as when the game
--- removes a train (SSB_FreePlayController.removeTrain).
---@param composition table|nil only of this train; nil: of any server train
local function leaveCab(composition)
	local ok, err = pcall(function()
		local cab = g_scenario ~= nil and g_scenario.getLocalPlayerCab ~= nil and g_scenario:getLocalPlayerCab() or nil;
		if cab == nil then
			return;
		end;
		local train = cab:getVehicle():getTrainComposition();
		if train.mpTrainId == nil or composition ~= nil and train ~= composition then
			return;
		end;
		if cab.currentUser ~= nil then
			cab:setCurrentUser(nil);
		end;
		local active = train:getActiveCab();
		if active ~= nil then
			train:deactivateCab(active);
		end;
	end);
	if not ok then
		log("Cannot get out of the cab: %s", tostring(err));
	end;
end;

--- The session ends and takes the server's trains with it (MP_Session:stop, before they go):
--- nothing in the game may keep pointing to ours, and the player sits in none. The server
--- takes ours back by itself. PaiinzZ's fork (https://github.com/PaiinzZ) found and first fixed
--- the errors this prevents.
function MP_Takeover:onSessionEnd()
	local driving = self.driving;
	self.driving, self.pending = nil, nil;
	if driving ~= nil then
		letGo(driving);
		if MP_Debriefing ~= nil then
			MP_Debriefing:update();		-- closes an open summary
		end;
	end;
	leaveCab();
end;

--- Gives the train back to the server's AI; the puppet follows the server again.
---@param reason string for the log
---@param isTaken boolean|nil the server has it back already
function MP_Takeover:handBack(reason, isTaken)
	local driving = self.driving;
	self.driving = nil;
	if driving == nil then
		return false;
	end;
	if connection() ~= nil and not isTaken then
		MP_Net:sendReliable(connection(), MP_Msg.HANDBACK, { trainId = driving.trainId });
	end;
	self.stats.handedBack = self.stats.handedBack + 1;
	letGo(driving);
	MP_Puppets:adopt(driving.trainId);
	log("Train %d handed back (%s)", driving.trainId, tostring(reason));
	return true;
end;

--- Replaces SSB_FreePlayController:handOverService for our train: the game hands the
--- player's service to the AI (prompt after leaving the cab for long): the local AI.
function MP_Takeover:onGameHandOver(freePlay, composition)
	if not MP_Takeover.isDrivingComposition(composition) then
		return false;
	end;
	if self.driving.mode == "player" then
		self:letAIDrive(freePlay);
	end;
	return true;
end;

--- Tiles for the sandbox menu (MP_GameMode). As the sandbox, "Hand Over Service" is
--- always there (locked without a service of the player's); while the local AI drives
--- our train, "Take Control" takes its place. "Release Train" while a train is ours.
function MP_Takeover:getMenuActions(freePlay)
	local driving = self.driving;
	local actions = {};
	if driving ~= nil and driving.mode == "ai" then
		local cab = freePlay:_getDriverCab();
		local inOwnCab = cab ~= nil and cab:getVehicle():getTrainComposition() == driving.composition;
		local standing = MP_Takeover.isStanding(driving.composition);
		table.insert(actions, {
			iconPath		= MP_Takeover.ICON_CONTROL,
			title			= "$MP_Menu_TakeControl",
			isAvailable		= inOwnCab and standing,
			unavailableText	= not inOwnCab and "$SSB_FreePlay_Menu_EnterCabFirst" or "$MP_Takeover_StandFirst",
			run				= function(fp) self:takeControl(fp); end,
		});
	else
		-- the sandbox's own tile: its question, then handOverService (MP_GameMode: our letAIDrive)
		table.insert(actions, {
			iconPath		= MP_Takeover.ICON_CONTROL,
			title			= "$SSB_FreePlay_Menu_HandOverService",
			isAvailable		= driving ~= nil and driving.mode == "player",
			unavailableText	= "$SSB_FreePlay_NoActiveService",
			run				= function(fp)
				fp.outsideHandoverPrompted = true;
				fp:promptActiveServiceHandover();
			end,
		});
	end;
	if driving ~= nil then
		table.insert(actions, {
			iconPath	= MP_Takeover.ICON_RELEASE,
			title		= "$MP_Menu_ReleaseTrain",
			isAvailable	= true,
			run			= function(fp) self:promptRelease(fp); end,
		});
	end;
	return actions;
end;

MP_Takeover.ICON_CONTROL = "/SubwaySim2_Core/UI/Icons/Joystick.Joystick";
MP_Takeover.ICON_RELEASE = "/SubwaySim2_Core/UI/Icons/IconTrain.IconTrain";

---------------------------------------------------------------------------------------
-- driving

--- m/s2 from the speeds of the last reports, smoothed a little.
local function acceleration(driving, speed)
	local time, last = now(), driving.lastSpeed;
	local accel = 0;
	if last ~= nil and speed > 0 and time > last.time and time - last.time < 0.5 then
		accel = math.max(-ACCEL_LIMIT, math.min(ACCEL_LIMIT, (speed - last.speed) / (time - last.time)));
		accel = (accel + last.accel) / 2;
	end;
	driving.lastSpeed = { time = time, speed = speed, accel = accel };
	return accel;
end;

--- The server's clock for a report (0: not known, the server takes its own).
local function reportTime()
	return MP_Session.serverNow ~= nil and MP_Session:serverNow() or 0;
end;

--- Where the train is, for everyone who shows it.
function MP_Takeover:report()
	local driving = self.driving;
	local composition = driving.composition;
	local speed, direction = forwardSpeed(driving);
	local segment, distance = MP_PuppetController.getLeadingEnd({ trainComposition = composition }, direction);
	if segment == nil then
		return;
	end;
	if MP_Coupling ~= nil then
		segment, distance = MP_Coupling:reportedEnd(driving, direction, segment, distance);
	end;
	local doors = doorsOpen(composition);
	driving.lastReport = {
		trainId		= driving.trainId,
		segment		= segment,
		distance	= distance,
		speed		= speed,
		doors		= doors and 1 or 0,
		time		= reportTime(),
		accel		= acceleration(driving, speed),
	};
	MP_Net:send(connection(), MP_Msg.PLAYER_TRAIN, driving.lastReport);
end;

--- What others see of the train besides its position. Every change is sent at once.
function MP_Takeover:reportDetails(dt)
	local driving = self.driving;
	-- which doors: sides unlocked, single doors open (others see them on their puppets)
	driving.doorsTimer = (driving.doorsTimer or 0) - dt;
	local ok, err = true, nil;
	if driving.doorsTimer <= 0 then
		driving.doorsTimer = STILL_INTERVAL;
		ok, err = pcall(MP_Doors.report, driving, function(data, changed)
			if changed then
				MP_Net:sendReliable(connection(), MP_Msg.PLAYER_DOORS, data);
			else
				MP_Net:send(connection(), MP_Msg.PLAYER_DOORS, data);
			end;
		end);
	end;
	if not ok and not driving.doorsWarned then
		driving.doorsWarned = true;
		log("Error reporting the train's doors: %s", tostring(err));
	end;
	-- lights, cabs, announcements (MP_Vehicle): the server passes them on to who sees them
	ok, err = pcall(MP_Vehicle.report, driving, sendVehicle);
	if not ok and not driving.vehicleWarned then
		driving.vehicleWarned = true;
		log("Error reporting the train's lights and cabs: %s", tostring(err));
	end;
end;

function MP_Takeover:updateNoPause(dt)
	if self.pending ~= nil and now() - self.pending.since > REQUEST_TIMEOUT then
		local pending = self.pending;
		self.pending = nil;
		pcall(pending.freePlay.showMessage, pending.freePlay, T("$MP_Takeover_NoAnswer"));
	end;

	local driving = self.driving;
	if driving == nil then
		self:updatePutBack();		-- given back meanwhile
		return;
	end;
	if MP_Session.state ~= "connected" or not MP_Puppets.isActive() then
		MP_Takeover.unguard(driving.composition);
		self.driving = nil;			-- the map goes (a session that ends: onSessionEnd)
		return;
	end;
	if driving.composition.killPending or MP_World.trains[driving.trainId] == nil then
		log("Train %d is gone", driving.trainId);
		self.driving = nil;
		letGo(driving);			-- before MP_Puppets removes it
		leaveCab(driving.composition);
		return;
	end;
	if self:takenBack() then
		self:handBack("taken back by the server", true);
		return;
	end;
	if driving.serviceEnded then
		local ok, continued = true, false;
		if not driving.idle then		-- handed over by the player: the AI goes on
			ok, continued = pcall(self.continueWithAI, self);
		end;
		if ok and continued then
			driving.serviceEnded = nil;
			driving.freePlay:showMessage(T("$MP_Takeover_NextService", serviceName(driving)));
			return;
		elseif not ok then
			log("Train %d: cannot go on with its next service: %s", driving.trainId, tostring(continued));
		end;
		self:handBack("end of the timetable");
		pcall(driving.freePlay.showMessage, driving.freePlay, "$SSB_FreePlay_ServiceFinished");
		return;
	end;
	if driving.mode == "ai" and driving.composition.aiController ~= driving.ai then
		-- the game's AI let go (a stop that hands the train to the player)
		self:handBack("the game's AI let go");
		pcall(driving.freePlay.showMessage, driving.freePlay, T("$MP_Takeover_Released", serviceName(driving)));
		return;
	end;
	if driving.mode == "player" then
		if driving.freePlay:getActiveService() == nil then
			-- the player finished the service (SSB_FreePlayController:onServiceCompleted, which
			-- also tells the player)
			self:handBack("end of the player's service");
			return;
		end;
		self:updatePlayerStop();
	end;
	if MP_Coupling ~= nil then
		local done, problem = pcall(MP_Coupling.updateDriving, MP_Coupling, driving);
		if self.driving ~= driving then
			return;
		end;
		if not done and not driving.couplingWarned then
			driving.couplingWarned = true;
			log("Error coupling or splitting the train: %s", tostring(problem));
		end;
	end;

	local looked, problem = pcall(self.watchExit, self, dt);
	if not looked and not driving.exitWarned then
		driving.exitWarned = true;
		log("Error looking for the signal the train leaves by: %s", tostring(problem));
	end;
	local passedRed = self:updatePutBack();
	local ok, err = pcall(MP_Vehicle.watchHorn, driving, sendVehicle);
	if not ok and not driving.vehicleWarned then
		driving.vehicleWarned = true;
		log("Error reporting the train's horn: %s", tostring(err));
	end;

	if not passedRed then
		self:reportDetails(dt);
	end;

	driving.reportTimer = driving.reportTimer - dt;
	local moving = not passedRed and forwardSpeed(driving) > 0.01;
	local movedLast = driving.lastReport ~= nil and driving.lastReport.speed > 0.01;
	-- it has just set off or come to a stop: at once
	if driving.reportTimer <= 0 or moving ~= movedLast then
		driving.reportTimer = moving and REPORT_INTERVAL or STILL_INTERVAL;
		if passedRed then
			-- for the others it stands where it last was before the signal
			if driving.lastReport ~= nil then
				driving.lastReport.speed, driving.lastReport.accel = 0, 0;
				driving.lastReport.time = reportTime();
				MP_Net:send(connection(), MP_Msg.PLAYER_TRAIN, driving.lastReport);
			end;
			return;
		end;
		if self.putBack == nil then
			rememberSignalLimit(driving);
		end;
		local ok, err = pcall(self.report, self);
		if not ok and not driving.warned then
			driving.warned = true;
			log("Error reporting the train's position: %s", tostring(err));
		end;
	end;
end;

function MP_Takeover:getStatusText()
	local s = self.stats;
	return string.format("%s; requested %d, granted %d, denied %d, handed back %d",
		self.driving ~= nil and string.format("train %d (%s)", self.driving.trainId, tostring(self.driving.mode)) or "no train",
		s.requested, s.granted, s.denied, s.handedBack);
end;

MP_Gate.addListener(MP_Takeover);

--- for Patches/
MP_Takeover.internal = {
	log = log,
};
