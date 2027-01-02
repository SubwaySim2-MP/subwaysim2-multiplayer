--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Puppets.lua
--
-- Shows the server's AI trains in the multiplayer game mode.
--
-- Every server train becomes a game train ("puppet"), also those whose timetable is
-- `hidden` (U2, S-Bahn, tram, depot runs in Berlin): the game only keeps these out of its
-- menus, the trains themselves run as any other. A puppet is a TrainComposition spawned
-- without a trip, flagged as AI-controlled, with MP_PuppetController as its AI. The
-- game moves it along the track by its speed and shows or hides the vehicle bodies by
-- camera distance, as for its own AI trains. The controller only sets the speed:
--   * about 5 times a second it looks up the path from the train's front to the
--     server's front (RailwaySystem.getDistanceBetweenSegments) and sets the switches
--     along it, so the train takes the server's route
--   * every state says when it was true and how the train accelerates: the controller works
--     out where the server's train is at this moment (MP_PuppetController.moved) and keeps
--     the puppet there, however long the state took to arrive
--   * it follows with the speed the server's train had where the puppet is now, plus a
--     correction for the gap, and never drives past the server's standing train
--     (limitDeltaWay)
--   * it makes the server's stops even when it has fallen behind: it runs to where the
--     server's train stood, opens its doors there for at least 8 s and only then follows
--     on, wherever the server's train is by then (the "due" stop)
--   * it never drives faster than the game allows where it is: the lowest of the
--     train's own speed limits (track under the whole train, signs, the signal passed
--     last, the vehicle), as the game's AI and the player keep to them. A red signal's 0
--     is left out: the server's route may not be set here yet. A train another player
--     drives is shown as that player drives it, limits or not
--   * when the server's front is at the other end (the train reversed), it drives the
--     other way; when there is no path, it respawns the train at the server's position
--
-- Doors and passengers: when the server's train stops with doors (TRAIN_STOP), the
-- puppet unlocks the doors on the platform side of every car once it stands there (side
-- from the platform the game detected the car at); the game then lets seated passengers
-- get off. On "doors closing" (TRAIN_DEPART) it gives the closing warning, closes the
-- doors and holds until they are shut, then sets every car's passenger count to the
-- server's load (cars without a body keep only the number; cars with one get passengers
-- seated). The server owns the numbers; the people shown are local. Whoever is still on
-- board when a service run leaves is taken off: these never carry passengers. A train
-- another player drives shows that player's doors instead (MP_Doors: sides and single doors).
--
-- Destination displays and announcements: the multiplayer mode registers the same
-- timetables the server runs, so the server names each train's trip by the game's
-- timetable id (without date prefix) and day. The puppet gets that timetable assigned
-- (without telling the ControlCenter: no trip, no routes) and drives its displays (PIS)
-- like the game's AI: the stop it is at, and the next stop once it has left.
--
-- The game destroys AI trains that pass a red signal, derail, collide or turn around
-- without permission. Puppets override these handlers: the server decides where they
-- may go (its routes may be set here a little later, see MP_Signals).
--
--
-- Author:	divadsn
-- Date:	17/12/2026
--
--

MP_Puppets = MP_Puppets or {};

local MANAGE_INTERVAL	= 0.25;		-- s between spawn/remove checks
local PATH_INTERVAL		= 0.2;		-- s between path lookups per train
local HOP_LIMIT			= 24;		-- segments to search for the server's position
local MAX_FOLLOW		= 800;		-- m: further ahead, respawn at the server's position
local MAX_BEHIND		= 50;		-- m the server's train may be behind ours (we drove past it)
local PUT_BACK			= 3.0;		-- m a standing train of the server's is behind ours: it was put back
local REAR_ROOM			= 2.5;		-- m its rear stays before a signal behind it
local PUT_BACK_MIN		= 2.0;		-- m a train is put back at least: the signal it passed is ahead of it again
local GAIN				= 0.5;		-- 1/s: speed correction per metre of gap, clearly behind
local GAIN_NEAR			= 1.2;		-- 1/s: near the server's train
local CREEP				= 0.2;		-- m/s: the last centimetres to a standing train
local AT_REST			= 0.02;		-- m: there
local FINAL_APPROACH	= 0.25;		-- m/s: up to here the server's train may stop at once (motion.rs CREEP, 0.2)
local SWITCH_AHEAD		= 25.0;		-- m before a switch it is set (TrainAIController sets it from 25 or 5 m)
local SWITCH_GAP		= 0.1;		-- m before a switch a train is held
local SWITCH_KEPT		= 0.5;		-- s a train on its way to a switch keeps it from others
local UNKNOWN_WAY		= 0.3;		-- s behind the server's train where its way is not known yet: until its next state is here
local UNKNOWN_LATE		= 0.5;		-- s at most more, for states that take long to get here
local LEAD				= 0.1;		-- s: a puppet may get this far ahead of a moving train (it is not held on the spot)
local ACCEL_KEPT		= 0.5;		-- s: a train is taken to accelerate for so long after its state
local MAX_CORRECTION	= 3.0;		-- m/s, slower than the server (catching a train that is behind us)
local MAX_CATCH_UP		= 1.0;		-- m/s, faster than the server: stays within the signals' limits
local CATCH_UP_FLOOR	= 5.0;		-- m/s: not slower than this while clearly behind, also where the server's train stood
local BEHIND			= 5.0;		-- m: clearly behind the server's train
local HISTORY_MAX		= 1500;		-- speeds of the server's train kept per puppet (5 per second, near player trains 25)
local HISTORY_JUMP		= 150.0;	-- m between two states: the server's train was moved
local DUE_STAND			= 8.0;		-- s the doors are open at a stop at least (TrainAIController)
local LEFT_BEHIND		= 20.0;		-- m from the server's position: it stands at another stop
local DUE_RANGE			= 1.0;		-- m: the server's train still stands where it stopped
local EMPTY_INTERVAL	= 2.0;		-- s between looks for passengers on a service run
local NEW_TRIP_WAIT		= 2.0;		-- s after a new trip until a change of ends must have begun
local WALK_SPEED		= 1.3888888888888888;	-- m/s: the driver walks to the other cab (TrainAIController)
local ACCEL_MAX			= 1.0;		-- m/s2: the server drives with 0.7, a little more to catch up
local BRAKE				= 0.8;		-- m/s2: braking curve to the server's position (TrainAIController.deceleration)
local BRAKE_MAX			= 1.3;		-- m/s2: at most, as the server's controller
local BRAKE_RESERVE		= 1.15;		-- brakes this much harder than the server's train may: room to catch up at speed
local PLAYER_ACCEL_MAX	= 2.5;		-- m/s2: the same for a train another player drives, who may drive as they like
local PLAYER_BRAKE		= 1.2;
local PLAYER_BRAKE_MAX	= 3.5;
local ACCEL_SMOOTHING	= 0.5;		-- s: lastAcceleration (engine sound) as TrainAIController smooths it
local RETRY_SPAWN		= 2.0;		-- s until a failed spawn is tried again
local STATE_TIMEOUT		= 3.0;		-- s without a state from the server: stand still
local DOOR_STOP_GAP		= 3.0;		-- m from the server's position: close enough to open the doors
local DOOR_UNLOCK_GIVE_UP = 10.0;	-- s trying to find the platform side
local DOORS_WARNING		= 2.0;		-- s of closing warning (TrainAIController.DOORS_CLOSING_WARNING_TIME)
local DOORS_CLOSE_MAX	= 10.0;		-- s at most holding for the doors to close
local DRIVER_BACK		= 1.0;		-- s until the AI's driver switches a cab on that the player left off (the server may send them to the other one)
local WALK_FAST			= 3.0;		-- s the walk to the other cab takes at most at stops with fastTurnAround
local PARKED_CAB_OFF	= 10.0;		-- s until the driver of a parked train switches the cab off (deactivateCabTimer)
local PARKED_CAB_ON		= 5;		-- min before the departure the driver comes back (updateWalkToOtherCab)
local PIS_AFTER			= 30;		-- m after departure: displays show the next stop
local TIMETABLE_RETRY	= 5.0;		-- s until a trip that wasn't found is looked up again
local INDEX_REBUILD		= 30.0;		-- s between rebuilds of the timetable index
local LIMIT_WARN_OVER	= 5 / 3.6;	-- m/s the server may drive above the game's limit before it is logged
local LIMIT_WARN_TIME	= 3.0;		-- s it has to last
local SAME_LENGTH		= 2.0;		-- m a train coupled or split is longer or shorter at least
local REFORM_MAX		= 10.0;		-- s a puppet may take to couple or split as the server's train did, else it is made anew
local REFORM_NEAR		= 5.0;		-- m between it and the unit at most
local REFORM_HOLD		= 1.0;		-- s it stands afterwards: positions from before may still come in
local PLACE_AFTER		= 5.0;		-- s a train stands at its stop until its place is compared with the server's
local PLACE_LATE		= 30.0;		-- s it may take to get there after the server's train
local PLACE_GAP			= 3.0;		-- m it may be off
local PLACE_LOG_MAX		= 100;		-- lines about places and respawns per game

MP_Puppets.puppets	= MP_Puppets.puppets or {};		-- trainId -> puppet
MP_Puppets.retryAt	= MP_Puppets.retryAt or {};		-- trainId -> time
MP_Puppets.stats	= MP_Puppets.stats or { spawned = 0, failed = 0, respawned = 0, reversed = 0, doorsOpened = 0, tripsAssigned = 0, tripsMissing = 0 };
MP_Puppets.switches	= MP_Puppets.switches or {};		-- segment before a switch -> { trainId, to, at }: who is on the way over it, and where to
MP_Puppets.warned	= MP_Puppets.warned or {};		-- composition name -> true

local function now()
	return MP_Net.now();
end;

local function log(text, ...)
	MP_Net.log("[Puppets] " .. text, ...);
end;

--- "9 (U8 14:32 HMS->PB)": a server train for the log.
local function trainName(trainId)
	local train = MP_World.trains[trainId];
	return train ~= nil and train.service ~= nil and string.format("%s (%s)", tostring(trainId), tostring(train.service)) or tostring(trainId);
end;

--- Logs that a train is not where the server has it, at most PLACE_LOG_MAX times.
local function logPlace(text, ...)
	local count = (MP_Puppets.stats.placeLines or 0) + 1;
	MP_Puppets.stats.placeLines = count;
	if count <= PLACE_LOG_MAX then
		log(text .. (count == PLACE_LOG_MAX and " (no more such lines)" or ""), ...);
	end;
end;

---------------------------------------------------------------------------------------
-- controller (the composition's aiController)

MP_PuppetController = MP_PuppetController or {};
MP_PuppetController.__index = MP_PuppetController;

function MP_PuppetController.new(trainId, composition)
	local self = setmetatable({}, MP_PuppetController);
	self.trainId			= trainId;
	self.trainComposition	= composition;
	-- 1: the composition's front leads, -1: its rear (a train created in platform direction 2)
	self.direction			= (composition:getActiveDirection() or 1) < 0 and -1 or 1;
	self.gap				= 0;		-- m from the leading end to the server's front at the last lookup
	self.gapAt				= 0;		-- time of the last lookup
	self.places				= {};		-- where it changes to another segment next (placesAhead)
	self.pathTimer			= 0;
	self.lastSpeed			= 0;
	self.lastAcceleration	= 0;		-- read by TrainComposition:getCurrentAcceleration()
	self.needsRespawn		= false;
	self.doorPhase			= "closed";	-- closed, open, closing
	self.doorTimer			= 0;
	self.cabChangeAt		= nil;		-- time the driver reaches the other cab after a reversal
	self.way				= 0;		-- m the server's train has covered since we follow it
	self.history			= {};		-- its speeds: { way, speed }, oldest first
	self.due				= {};		-- the server's stops the puppet still has to make, the next one first (updateDue)
	-- read by the game like a TrainAIController's (AnnouncementData.getAIStop for the
	-- vehicles' station announcements, TaskRideAsPassenger, TaskWaitForDeparture)
	self.timetable			= nil;
	self.currentStopIndex	= nil;
	self.currentStop		= nil;
	self.currentStopPhase	= TAIC_StopPhase ~= nil and TAIC_StopPhase.approaching or 1;
	return self;
end;

--- Leading end of the composition when it drives in `direction`, as a position heading
--- the way it drives.
local function leadingEnd(composition, direction)
	if direction > 0 then
		return composition:getTrainFront(true, true);
	end;
	local segment, distance = composition:getTrainRear(true, true);
	return RailwaySystem.flipSegment(segment, distance);
end;

function MP_PuppetController:getLeadingEnd(direction)
	return leadingEnd(self.trainComposition, direction);
end;

--- Way along the track, as the switches are set now: metres and segments, nil if there is none
--- of at most `range` metres. The game's search finds none between two places that are the same.
local function wayTo(segment, distance, toSegment, toDistance, range)
	if segment == toSegment and toDistance >= distance and toDistance - distance <= range then
		return toDistance - distance, { segment };
	end;
	local connected, length, segments = RailwaySystem.getDistanceBetweenSegments(segment, distance, toSegment, toDistance, HOP_LIMIT);
	if connected and length ~= nil and length <= range then
		return length, segments;
	end;
	return nil;
end;

--- The same, but at a switch on a track without signals (OperationMode Independent: Berlin's M10
--- terminus, some of Hamburg's sidings) either way counts: the server sends no routes there, so
--- nobody has set it for its train. Other switches count as they are set.
local function wayWithoutSignals(segment, distance, toSegment, toDistance, range)
	if RailwaySystem.getNextSegments == nil or CCUtils.getOperationMode == nil or CCT_OperationMode == nil then
		return nil;
	end;
	local best, bestPath = nil, nil;
	local path = {};
	-- walked: metres to the start of the segment
	local function walk(id, walked)
		table.insert(path, id);
		if #path > 1 and id == toSegment then
			local length = walked + toDistance;
			if length <= (best or range) then
				best, bestPath = length, {};
				for n, passed in ipairs(path) do
					bestPath[n] = passed;
				end;
			end;
		elseif #path <= HOP_LIMIT then
			local segmentLength = RailwaySystem.getSegmentLength(id) or 0;
			if walked + segmentLength <= (best or range) then
				local nextSegments = RailwaySystem.getNextSegments(id) or {};
				if #nextSegments > 1 and CCUtils.getOperationMode(id, segmentLength) ~= CCT_OperationMode.Independent then
					nextSegments = { RailwaySystem.getNextSegment(id) };
				end;
				for _, nextSegment in ipairs(nextSegments) do
					walk(nextSegment, walked + segmentLength);
				end;
			end;
		end;
		table.remove(path);
	end;
	walk(segment, -distance);
	return best, bestPath;
end;

--- Gap from a leading end to the server's front along the track: positive when the
--- server is ahead, negative when it is a little behind (we drove past it). Also the path
--- to it, for the switches. nil when it is not near on this heading.
---@param search function wayTo or wayWithoutSignals
local function gapTo(segment, distance, state, search)
	if segment == nil then
		return nil;
	end;
	local length, segments = search(segment, distance, state.segment, state.distance, MAX_FOLLOW);
	if length ~= nil then
		return length, segments;
	end;
	length = search(state.segment, state.distance, segment, distance, MAX_BEHIND);
	return length ~= nil and -length or nil, nil;
end;

--- Is the track set from a segment to the next one, for both ways? The game derails a train
--- (TrainComposition._moveAlongSegments) that comes from the branch the switch is not set to.
local function isWaySet(from, to)
	return RailwaySystem.getNextSegment(from) == to
		and RailwaySystem.getNextSegment((RailwaySystem.flipSegment(to, 0))) == (RailwaySystem.flipSegment(from, 0));
end;

--- Does a train stand on the track between the end of a segment and what follows it? From end to
--- end: its bodies reach over the bogies the game's position is about.
local function isOccupied(from)
	local flipped = RailwaySystem.flipSegment(from, 0);
	for composition in pairs(g_controlCenter.trainCompositions or {}) do
		if not composition.killPending and composition.virtualSegment ~= nil then
			local segment, distance = composition:getTrainFront(true, true);
			local segments = RailwaySystem.getPathByLength(segment, distance, -composition:getLength());
			for n = 1, #(segments or {}) - 1 do
				if segments[n] == from or segments[n + 1] == flipped then
					return true;
				end;
			end;
		end;
	end;
	return false;
end;

--- Sets the switch between two segments, unless a train stands on it.
---@return boolean set
local function setSwitch(from, to)
	if isWaySet(from, to) then
		return true;
	end;
	local back = RailwaySystem.flipSegment(to, 0);
	if RailwaySystem.getNextSegment(from) ~= to and isOccupied(from)
			or RailwaySystem.getNextSegment(back) ~= (RailwaySystem.flipSegment(from, 0)) and isOccupied(back) then
		return false;
	end;
	local segments = { from, to };
	RailwaySystem.setSwitchesForPathSegments(segments);
	RailwaySystem.setSwitchesForPathSegments(CCUtils.flipSegments(segments));
	return isWaySet(from, to);
end;

--- Keeps the switch between two segments for a train on its way to it.
---@return boolean kept false: another train needs it set the other way
local function keepSwitch(trainId, from, to)
	local kept = MP_Puppets.switches;
	local ends = { [from] = to, [(RailwaySystem.flipSegment(to, 0))] = (RailwaySystem.flipSegment(from, 0)) };
	for segment, nextSegment in pairs(ends) do
		local by = kept[segment];
		if by ~= nil and by.trainId ~= trainId and by.to ~= nextSegment and now() - by.at < SWITCH_KEPT then
			return false;
		end;
	end;
	for segment, nextSegment in pairs(ends) do
		kept[segment] = { trainId = trainId, to = nextSegment, at = now() };
	end;
	return true;
end;

--- The places ahead where a train changes to another segment, nearest first: { at = m from the
--- start, from, to, beyond }. Without `to` the way is not known there: the server sends no routes
--- on track without signals (OperationMode Independent), so past its train's segment it may take
--- either branch of a switch, or set it first. beyond: the server's train was not there yet, the
--- switch is not ours to set.
---@param path table segments from the start to the server's train
local function placesAhead(path, distance, range)
	local places = {};
	local at = -distance;
	local n, segment = 1, path[1];
	while segment ~= nil and n <= HOP_LIMIT do
		local length = RailwaySystem.getSegmentLength(segment) or 0;
		at = at + length;
		if at > range then
			break;
		end;
		local nextSegment = path[n + 1];
		local beyond = nextSegment == nil;
		if nextSegment == nil then
			if CCUtils.getOperationMode == nil or CCT_OperationMode == nil
					or CCUtils.getOperationMode(segment, math.max(length - 0.01, 0)) ~= CCT_OperationMode.Independent then
				break;		-- signals: its routes are set
			end;
			local nextSegments = RailwaySystem.getNextSegments(segment) or {};
			nextSegment = nextSegments[1];
			if nextSegment == nil then
				break;		-- the end of the track
			end;
			if #nextSegments > 1 or not isWaySet(segment, nextSegment) then
				table.insert(places, { at = at, from = segment });
				break;
			end;
		end;
		table.insert(places, { at = at, from = segment, to = nextSegment, beyond = beyond });
		n, segment = n + 1, nextSegment;
	end;
	return places;
end;

--- How far a train has moved since its state was true, and its speed now.
---@return number way m
---@return number speed m/s
function MP_PuppetController.moved(state)
	local speed = math.max(state.speed or 0, 0);
	local accel = state.accel or 0;
	local time = math.max(now() - (state.validAt or state.updatedAt or now()), 0);
	-- an AI train on its last metres to a stop (the server's CREEP) stands from one tick to the
	-- next: nothing is assumed beyond where it was, a puppet taken past can't back up
	if state.driverId == nil and speed <= FINAL_APPROACH and accel <= 0 then
		return 0, speed;
	end;
	if speed <= 0 or accel == 0 then
		return speed * time, speed;
	end;
	-- until it stands, or for as long as the acceleration can be relied on
	local t = accel < 0 and math.min(time, speed / -accel) or math.min(time, ACCEL_KEPT);
	local way = speed * t + 0.5 * accel * t * t;
	local newSpeed = math.max(speed + accel * t, 0);
	if accel > 0 then
		way = way + newSpeed * (time - t);
	end;
	return way, newSpeed;
end;

--- Finds where the server's train is relative to ours: sets direction and gap, and
--- the switches on the way (clearWay). Marks the puppet for a respawn when it can't be found.
function MP_PuppetController:lookUp(state)
	local best, bestDirection, bestPath, bestStart = nil, nil, nil, nil;
	for _, search in ipairs({ wayTo, wayWithoutSignals }) do
		for _, direction in ipairs({ self.direction, -self.direction }) do
			local segment, distance = self:getLeadingEnd(direction);
			local gap, path = gapTo(segment, distance, state, search);
			if gap ~= nil and (best == nil or math.abs(gap) < math.abs(best)) then
				best, bestDirection, bestPath = gap, direction, path or { segment };
				bestStart = distance;
			end;
		end;
		if best ~= nil then
			break;
		end;
	end;

	if best == nil then
		self.needsRespawn = true;
		local segment, distance = self:getLeadingEnd(self.direction);
		self.respawnReason = string.format("no way of at most %d m from segment %s, %.0f m, to the server's segment %s, %.0f m",
			MAX_FOLLOW, tostring(segment), distance or 0, tostring(state.segment), state.distance or 0);
		return;
	end;

	if bestDirection ~= self.direction then
		self:changeEnds(bestDirection, state.driverId ~= nil, MP_Vehicle.told(state, "cab") ~= nil);
	end;
	self.places		= placesAhead(bestPath, bestStart, SWITCH_AHEAD + 2 * math.abs(self.lastSpeed));
	self.gap		= best;
	self.gapAt		= now();
	self.gapSegment	= state.segment;		-- the state the gap leads to (updateGap)
	self.gapDistance = state.distance;
end;

--- The gap to the state now: looked up every PATH_INTERVAL and when the state is on another
--- segment; in between by what both have covered since.
function MP_PuppetController:updateGap(state, dt)
	local step = self.lastStep or 0;
	self.lastStep = 0;
	self.pathTimer = self.pathTimer - dt;
	if self.pathTimer <= 0 or state.segment ~= self.gapSegment then
		self.pathTimer = PATH_INTERVAL;
		self:lookUp(state);
		if not self.needsRespawn then
			self:followBack(state);
		end;
		return;
	end;
	self.gap = self.gap - step + (state.distance - self.gapDistance);
	self.gapDistance = state.distance;
	for _, place in ipairs(self.places) do
		place.at = place.at - step;
	end;
end;

--- Sets the switches right ahead of the train as the server's train took them.
---@return number|nil held m to a switch it has to wait at: another train is on it or on its way there
---@return number|nil unknown m to where the server's train may take another way than the one set
function MP_PuppetController:clearWay()
	for _, place in ipairs(self.places) do
		if place.to == nil or place.beyond and not isWaySet(place.from, place.to) then
			return nil, math.max(place.at - SWITCH_GAP, 0);
		end;
		if place.beyond then
			-- set, and nobody needs it otherwise so far
		elseif not isWaySet(place.from, place.to) or #(RailwaySystem.getNextSegments(place.from) or {}) > 1
				or #(RailwaySystem.getNextSegments((RailwaySystem.flipSegment(place.to, 0))) or {}) > 1 then
			if not keepSwitch(self.trainId, place.from, place.to) or not setSwitch(place.from, place.to) then
				return math.max(place.at - SWITCH_GAP, 0), nil;
			end;
		end;
	end;
	return nil, nil;
end;

--- How far a train may be put back without passing a signal behind it that counts for the other
--- way: in a siding the one the train leaves by after changing ends. Beyond it the train would
--- get no route from it.
---@param direction integer the way it was going (its active direction)
---@return number metres at most `metres`
function MP_Puppets.roomBehind(composition, direction, metres)
	local ok, room = pcall(function()
		local segment, distance = leadingEnd(composition, -direction);
		local _, signals = g_controlCenter:getNextSignalTriggers(SignalChannel.VisualLocation, segment, distance, nil, nil, metres + REAR_ROOM);
		if signals == nil or signals[1] == nil then
			return metres;
		end;
		local signalSegment, signalDistance = signals[1]:getSegmentAndDistance();
		local connected, length = RailwaySystem.getDistanceBetweenSegments(segment, distance, signalSegment, signalDistance, HOP_LIMIT);
		return connected and length ~= nil and length - REAR_ROOM or metres;
	end);
	if not ok then
		log("Cannot look for signals behind the train: %s", tostring(room));
		return metres;
	end;
	return math.max(PUT_BACK_MIN, math.min(room, metres));
end;

--- Puts a train back along the track it came on, without driving there: no signals are
--- passed on the way. direction: the way it was going (its active direction).
---@return boolean done
function MP_Puppets.putBack(composition, direction, metres)
	local segment, distance = RailwaySystem.walkOnSegment(composition.virtualSegment, composition.virtualDistance, -direction * metres);
	if segment == nil then
		return false;
	end;
	local segments, _, _, missing = RailwaySystem.getPathByLength(segment, distance, -composition.virtualLength);
	if segments == nil or #segments < 1 or (missing or 0) > 0.01 then
		return false;		-- no track for the whole train
	end;
	composition:setCurrentSpeed(0);
	composition:initVirtualTrain(segment, distance, true);
	composition._intersectingRails = nil;		-- the rail joints under it (TrainComposition_BogieEvents)
	composition:_onTrainEndChanged();			-- signals: looks from here on
	composition:updateLocation(0);
	return true;
end;

--- A standing train of the server's is behind ours: another player's was put back before a
--- signal (MP_Takeover), or the server moved one a player left past its exit signal. So is ours.
---@return boolean done
function MP_PuppetController:followBack(state)
	if (state.speed or 0) > 0.1 or self.gap > -PUT_BACK then
		return false;
	end;
	if not MP_Puppets.putBack(self.trainComposition, self.direction, -self.gap) then
		return false;
	end;
	self.gap, self.gapAt, self.lastSpeed = 0, now(), 0;
	self.history = {};
	MP_Puppets.stats.putBack = (MP_Puppets.stats.putBack or 0) + 1;
	return true;
end;

--- The server's train reversed: change ends as the game's AI does at a turnaround
--- (TrainAIController.updateDeactivateCab / updateWalkToOtherCab): the cab in front is
--- switched off (its driver figure goes), the driver walks through the train, and the cab
--- at the other end is switched on (driver figure, lights, displays, announcements). The
--- composition's active direction changes only then as well: the lights of some trains
--- follow it instead of the cab. The server reverses its trains early in the dwell and
--- leaves them the same time to walk.
---@param byPlayer boolean another player drives: their train turns when they switch the other cab on
---@param cabTold boolean and their game says which cab is on (mirrorCab): the other end only leads now
function MP_PuppetController:changeEnds(direction, byPlayer, cabTold)
	local composition = self.trainComposition;
	if cabTold then
		self.direction = direction;
		MP_Puppets.stats.reversed = MP_Puppets.stats.reversed + 1;
		return;
	end;
	local activeCab = composition:getActiveCab();
	local walk = composition:getLength() or 0;
	local newCab = composition:getCabForDirection(direction);
	local walks = activeCab ~= nil or self.cabChangeAt ~= nil or self.mirrorsCab;		-- or turns back on the way, or a player left the cab off
	if activeCab ~= nil then
		if newCab ~= nil and not composition.isVirtual then
			local ok, distance = pcall(function()
				return (activeCab:getTransform().location - newCab:getTransform().location):magnitude();
			end);
			if ok and type(distance) == "number" then
				walk = distance;
			end;
		end;
		composition:deactivateCab(activeCab);
	end;
	self.direction = direction;		-- the leading end: following the server, signals
	MP_Puppets.stats.reversed = MP_Puppets.stats.reversed + 1;
	if walks then
		local time = walk / WALK_SPEED;
		if byPlayer then
			time = 0;
		elseif self.currentStop ~= nil and self.currentStop.fastTurnAround then
			time = math.min(time, WALK_FAST);
		end;
		self.cabChangeAt = now() + time;
	elseif not self.cabOff then
		-- no driver on board yet: the cab comes with the timetable (parked: with the driver)
		composition:setActiveDirection(direction);
	end;
end;

--- The driver is at the leading end: its cab is switched on, the train looks that way.
function MP_PuppetController:activateLeadingCab()
	local composition = self.trainComposition;
	local cab = composition:getCabForDirection(self.direction);
	if cab ~= nil and composition:getActiveCab() == nil then
		composition:activateCab(cab);
	end;
	if composition:getActiveDirection() ~= self.direction then
		composition:setActiveDirection(self.direction);	-- no cab there, or its reverser says otherwise
	end;
end;

--- Another player drives the train: the cab they have switched on is on here, and none while they
--- have none on, whichever end leads. (The driver figure: MP_Avatars.)
---@return boolean known false: nobody drives it, or their game doesn't say
function MP_PuppetController:mirrorCab(state, serverSpeed)
	local told = MP_Vehicle.told(state, "cab");
	local composition = self.trainComposition;
	-- the player is seen where they are, in a cab or not; their local AI sits in the cab in use
	local hidesDriver = told ~= nil and told.num < 1.5;
	if hidesDriver ~= (self.hidesDriver or false) then
		self.hidesDriver = hidesDriver;
		composition:foreachVehicle(function(vehicle)
			for _, cab in ipairs(vehicle.cabs or {}) do
				pcall(cab.updateCharacterVisibility, cab);
			end;
		end);
	end;
	local active = composition:getActiveCab();
	if told == nil then
		if self.mirrorsCab and state.driverId == nil then
			self.mirrorsCab = nil;
			-- the AI drives on: its driver goes to the cab in front, if the player has left another one on, or none
			if self.cabChangeAt == nil and (active == nil or active:getCabOrientation() ~= self.direction) then
				if active ~= nil then
					composition:deactivateCab(active);
				end;
				self.cabChangeAt = now() + DRIVER_BACK;
			end;
		end;
		return false;
	end;
	self.mirrorsCab, self.cabChangeAt = true, nil;
	local frame = MP_Doors.frameFor(self, state);
	if frame == nil then
		return true;		-- which end is which isn't known yet
	end;
	local cab = MP_Vehicle.cabNamed(composition, frame, told.text);
	local changed = false;
	if active ~= cab and (cab ~= nil or told.text == "") then
		if active ~= nil then
			composition:deactivateCab(active);
		end;
		if cab ~= nil then
			composition:activateCab(cab);
		end;
		changed = true;
	end;
	-- driven backwards the train looks the way it goes, as the driver's does with the reverser at R
	if serverSpeed > 0.1 and composition:getActiveDirection() ~= self.direction then
		composition:setActiveDirection(self.direction);
		changed = true;
	end;
	if changed then
		MP_Vehicle.renew(state);
	end;
	return true;
end;

--- Switches the cab at the leading end on once the driver got there, or at once when the
--- train starts to move (the server did not wait).
---@param state table|nil the server's train: another player's has the cab on that they say
function MP_PuppetController:updateCab(serverSpeed, state)
	if state ~= nil and self:mirrorCab(state, serverSpeed) then
		return;
	end;
	if self.cabChangeAt == nil or ((self.cabOff or now() < self.cabChangeAt) and serverSpeed < 0.1) then
		return;
	end;
	self.cabChangeAt = nil;
	if self.trainComposition:getActiveCab() == nil then
		self:activateLeadingCab();
	end;
end;

function MP_PuppetController:update(dt)
	local ok, err = pcall(self.drive, self, dt);
	if not ok then
		log("Error driving train %d: %s", self.trainId, tostring(err));
		self.trainComposition:setCurrentSpeed(0);
		self.needsRespawn = true;
		self.respawnReason = "an error while driving it";
	end;
end;

--- lastAcceleration drives the engine sound (AudioManager) and getCurrentAcceleration:
--- smoothed as TrainAIController does (timeLerp over 0.5 s).
function MP_PuppetController:setAcceleration(acceleration, dt)
	local coeff = math.min(math.max(4 * dt / ACCEL_SMOOTHING, 0), 1);
	self.lastAcceleration = self.lastAcceleration + (acceleration - self.lastAcceleration) * coeff;
end;

--- Keeps the speeds the server's train had along its way, for a puppet behind it.
function MP_PuppetController:recordServer(state)
	if state.updatedAt == self.recordedAt then
		return;
	end;
	self.recordedAt = state.updatedAt;
	local last = self.recorded;
	self.recorded = { segment = state.segment, distance = state.distance };
	local covered = 0;
	if last ~= nil and last.segment == state.segment and state.distance >= last.distance - 0.5 then
		covered = math.max(state.distance - last.distance, 0);
	elseif last ~= nil then
		covered = wayTo(last.segment, last.distance, state.segment, state.distance, MAX_FOLLOW)
			or wayWithoutSignals(last.segment, last.distance, state.segment, state.distance, MAX_FOLLOW);
	end;
	if covered == nil or covered > HISTORY_JUMP then
		-- it changed ends (its front is where its tail was), or was moved
		local segment, distance = RailwaySystem.flipSegment(state.segment, state.distance);
		local near = false;
		if segment ~= nil then
			local connected, length = RailwaySystem.getDistanceBetweenSegments(segment, distance, last.segment, last.distance, HOP_LIMIT);
			near = connected and length <= (self.trainComposition:getLength() or 0) + HISTORY_JUMP;
		end;
		if not near then
			self.due = {};
		end;
		self.history, covered = {}, 0;
	end;
	self.way = self.way + covered;
	local history = self.history;
	local newest = history[#history];
	if newest ~= nil and self.way - newest.way < 0.05 then
		newest.speed = math.max(state.speed or 0, 0);		-- standing
	else
		table.insert(history, { way = self.way, speed = math.max(state.speed or 0, 0) });
		if #history > HISTORY_MAX then
			table.remove(history, 1);
		end;
	end;
end;

--- m/s: the speed the server's train had `behind` metres before where it is now; nil when
--- that isn't known.
function MP_PuppetController:getServerSpeedAt(behind)
	local history = self.history;
	local way = self.way - behind;
	while #history > 2 and history[2].way < way - 50 do
		table.remove(history, 1);		-- passed
	end;
	for i = #history, 1, -1 do
		local a, b = history[i], history[i + 1];
		if a.way <= way then
			if b == nil then
				return a.speed;
			end;
			return a.speed + (b.speed - a.speed) * (way - a.way) / math.max(b.way - a.way, 0.01);
		end;
	end;
	return nil;
end;

--- The state the puppet follows: the server's train, or, while the puppet has not made the
--- server's last stop yet and that train is gone from there, the train as it stood there. So
--- a puppet that comes in late stops as well, instead of running through behind the server's.
function MP_PuppetController:updateDue(state)
	if state.driverId ~= nil then
		self.due = {};		-- a player drives: follow, whatever they do
		return state;
	end;
	-- it stands at a stop with its doors open
	if state.doors == "open" and (state.speed or 0) < 0.05 and state.atStop ~= nil then
		local key = string.format("%s/%s/%s", tostring(state.tripDay), tostring(state.tripKey), tostring(state.atStop));
		if key ~= self.dueKey then
			self.dueKey = key;
			local due = {};
			for name, value in pairs(state) do
				due[name] = value;
			end;
			due.speed	= 0;
			due.accel	= 0;
			due.since	= now();
			due.way		= self.way;
			local last = self.due[#self.due];
			if last ~= nil and self.way - last.way < DUE_RANGE then
				self.due[#self.due] = due;		-- the next trip starts where it stands
			else
				table.insert(self.due, due);
			end;
		end;
	end;
	local due = self.due[1];
	if due ~= nil and state.doors ~= "open" and due.stood == nil then
		due.stood = now() - due.since;		-- as long as the server's doors were open is enough
	end;
	if due ~= nil and self.doorPhase == "open" and now() - (self.openedAt or 0) >= math.min(due.stood or DUE_STAND, DUE_STAND) then
		table.remove(self.due, 1);		-- made it
		due = self.due[1];
	end;
	if due == nil then
		return state;
	end;
	if state.doors == "open" and state.segment == due.segment and math.abs(state.distance - due.distance) < DUE_RANGE then
		due.load = state.load;
		return state;		-- the server's train is still there
	end;
	if self.way - due.way > MAX_FOLLOW then
		self.due = {};		-- too far behind: let it go
		return state;
	end;
	return due;
end;

--- A service run carries no passengers: whoever is still seated once its doors are shut goes.
function MP_PuppetController:keepEmpty(dt)
	self.emptyTimer = (self.emptyTimer or 0) - dt;
	if self.emptyTimer > 0 then
		return;
	end;
	self.emptyTimer = EMPTY_INTERVAL;
	if self.timetable == nil or not self.timetable.isServiceRun or self.doorPhase ~= "closed" then
		return;
	end;
	MP_Puppets.clearPassengers(self.trainComposition);
end;

function MP_PuppetController:drive(dt)
	local composition = self.trainComposition;
	local state = MP_World.trains[self.trainId];
	if state == nil or state.segment == nil or self.needsRespawn or now() - (state.updatedAt or 0) > STATE_TIMEOUT then
		composition:setCurrentSpeed(0);
		return;
	end;
	state = self:followFormation(state);
	if state == nil then
		composition:setCurrentSpeed(0);
		composition:limitDeltaWay(0);
		self.lastSpeed = 0;
		self:setAcceleration(0, dt);
		return;
	end;
	self:recordServer(state);
	local server = state;
	state = self:updateDue(state);

	self:updateGap(state, dt);
	if self.needsRespawn then
		composition:setCurrentSpeed(0);
		return;
	end;

	self:updateTimetable(state, dt);
	self:updateStopInfo(state);
	self:checkPlace(state);
	self:updateCargo(state);
	self:updateParked(state);
	self:lightOnArrival(state);
	self:keepEmpty(dt);
	self:watchDeparture(state);

	if self:updateDoors(state, dt) then
		composition:setCurrentSpeed(0);		-- doors still closing
		composition:limitDeltaWay(0);
		self.lastSpeed = 0;
		self:setAcceleration(0, dt);
		return;
	end;

	-- where the server's train is now: it moved on since its last state
	local covered, serverSpeed = MP_PuppetController.moved(state);
	self:updateCab(serverSpeed, state);
	local target		= self.gap + covered;
	local held, unknown	= self:clearWay();
	if unknown ~= nil then
		-- so the server's next state is here before the train is at the switch
		local late = math.max((state.updatedAt or 0) - (state.validAt or state.updatedAt or 0), 0);
		target = target - (UNKNOWN_WAY + math.min(late, UNKNOWN_LATE)) * serverSpeed;
	end;
	local byPlayer		= state.driverId ~= nil;
	-- a puppet behind drives as the server's train did there, not as it does now: that one
	-- may be braking for a stop, or standing, far ahead
	local there			= serverSpeed;
	if target > BEHIND then
		there = self:getServerSpeedAt(self.gap + self.way - (state == server and self.way or state.way)) or serverSpeed;
	end;
	local pace			= target > BEHIND and math.max(there, CATCH_UP_FLOOR) or there;
	-- the server keeps to the signals' limits; catching up adds only a little on top
	-- (more only to close up to a train that is (almost) standing)
	local catchUp		= (serverSpeed < 2 or byPlayer) and MAX_CORRECTION or MAX_CATCH_UP;
	-- what is left of the gap after this frame at the server's speed
	local rest			= target - serverSpeed * dt;
	local speed			= pace + math.max(-MAX_CORRECTION, math.min(catchUp, (target > BEHIND and GAIN or GAIN_NEAR) * rest));
	-- brake for the server's position as the game's AI brakes for a stop: when the server's
	-- train stops, so does the puppet, smoothly
	local brake			= byPlayer and PLAYER_BRAKE or BRAKE;
	speed = math.min(speed, math.sqrt(BRAKE_RESERVE * (serverSpeed * serverSpeed + 2 * brake * math.max(target, 0))));
	if held ~= nil then
		speed = math.min(speed, math.sqrt(2 * brake * held));
	end;
	local standing		= serverSpeed < 0.1;
	if standing and target > AT_REST then
		speed = math.max(speed, CREEP);
	end;
	-- no jumps when a new state comes in: limited acceleration and braking
	local maxDt = math.max(dt, 1e-3);
	speed = math.max(self.lastSpeed - (byPlayer and PLAYER_BRAKE_MAX or BRAKE_MAX) * maxDt,
		math.min(self.lastSpeed + (byPlayer and PLAYER_ACCEL_MAX or ACCEL_MAX) * maxDt, speed));
	if standing and target <= AT_REST then
		speed = 0;		-- at the server's standing train
	end;
	speed = math.max(speed, 0);
	-- the game's own speed limit here: never above it (the server keeps to the same limits;
	-- following it a little behind or catching up must not push us over them)
	local limit = not byPlayer and self:getLocalSpeedLimit() or nil;
	if limit ~= nil then
		speed = math.min(speed, limit);
		self:checkLimit(there, limit, dt);
	end;

	self:setAcceleration((speed - self.lastSpeed) / maxDt, dt);
	self.lastSpeed			= speed;
	composition:setCurrentSpeed(self.direction * speed);
	-- not ahead of the report on the server's last metres either (MP_PuppetController.moved)
	local final			= not byPlayer and serverSpeed <= FINAL_APPROACH and (state.accel or 0) <= 0;
	local most				= math.max(target, 0) + ((standing or final) and 0 or LEAD * serverSpeed);
	most = math.min(most, held or unknown or most);
	composition:limitDeltaWay(self.direction * most);
	self.lastStep			= math.min(speed * dt, most);
end;

--- m/s: the lowest of the train's speed limits the game keeps (TrainComposition.speedLimits,
--- km/h by SpeedLimitType), or nil. 0 (the last signal passed showed stop: its route from
--- the server is not set locally yet) does not count, nor does the track's limit of a train
--- without bodies: the game only keeps that one up to date for trains with bodies
--- (TrainComposition.updateLocation).
function MP_PuppetController:getLocalSpeedLimit()
	local limits = self.trainComposition.speedLimits;
	if type(limits) ~= "table" then
		return nil;
	end;
	local stale = self.trainComposition.isVirtual and SpeedLimitType ~= nil and SpeedLimitType.TrackElement or nil;
	local lowest = nil;
	for limitType, limit in pairs(limits) do
		if limitType ~= stale and type(limit) == "number" and limit > 0 and limit < 999 and (lowest == nil or limit < lowest) then
			lowest = limit;
		end;
	end;
	return lowest ~= nil and lowest / 3.6 or nil;
end;

--- Logs (once per train and limit) when the server's train ran clearly faster here than the
--- game allows: the server's and the game's limits disagree.
function MP_PuppetController:checkLimit(serverSpeed, limit, dt)
	if serverSpeed <= limit + LIMIT_WARN_OVER then
		self.overLimitTime = 0;
		return;
	end;
	self.overLimitTime = (self.overLimitTime or 0) + dt;
	local kmh = math.floor(limit * 3.6 + 0.5);
	if self.overLimitTime >= LIMIT_WARN_TIME and self.warnedLimit ~= kmh then
		self.warnedLimit = kmh;
		local ok, segment, distance = pcall(self.trainComposition.getTrainFront, self.trainComposition, true, true);
		log("Train %d: the game allows %d km/h here, the server drives %d km/h (segment %s, %.0f m; %s)",
			self.trainId, kmh, math.floor(serverSpeed * 3.6 + 0.5), tostring(ok and segment or "?"), ok and tonumber(distance) or 0,
			self:describeLimits());
	end;
end;

--- The limits checkLimit's message is about: every kind the game keeps for this train, and
--- the signal it passed last.
function MP_PuppetController:describeLimits()
	local parts = {};
	for name, limitType in pairs(SpeedLimitType or {}) do
		local limit = self.trainComposition.speedLimits[limitType];
		if type(limit) == "number" and limit < 999 then
			table.insert(parts, string.format("%s %.0f", tostring(name), limit));
		end;
	end;
	table.sort(parts);
	local passed = MP_Signals ~= nil and MP_Signals.passed ~= nil and MP_Signals.passed[self.trainId] or nil;
	return string.format("%s; last signal %s", table.concat(parts, ", "), tostring(passed));
end;

---------------------------------------------------------------------------------------
-- timetable and displays

--- The game's id of a server trip's timetable, with its date prefix; nil without a trip.
function MP_Puppets.timetableId(tripKey, tripDay)
	if tripKey == nil or tripKey == "" then
		return nil;
	end;
	return os.date("!%y-%m-%d_", (tripDay or 0) * 86400) .. tripKey;
end;

--- The game's timetable for a server trip, or nil.
function MP_Puppets:findTimetable(tripKey, tripDay)
	return self:findTimetableById(MP_Puppets.timetableId(tripKey, tripDay));
end;

--- The game's timetable with this id, or nil. The index maps the ids (date prefix included) to
--- timetables; rebuilt when the ControlCenter's list changes.
function MP_Puppets:findTimetableById(wanted)
	if wanted == nil or wanted == "" or g_controlCenter == nil then
		return nil;
	end;
	local timetables = g_controlCenter:getTimetables() or {};
	local time = now();
	if self.timetableIndex == nil or self.indexSource ~= timetables or time > (self.indexBuiltAt or 0) + INDEX_REBUILD then
		self.timetableIndex	= {};
		self.indexSource	= timetables;
		self.indexBuiltAt	= time;
		for _, timetable in pairs(timetables) do
			local ok, id = pcall(timetable.getLatestUniqueId, timetable);
			if ok and id ~= nil and id ~= "" then
				self.timetableIndex[id] = timetable;
			end;
		end;
	end;
	return self.timetableIndex[wanted];
end;

--- Shows the stop with the game's index stopIndex on the displays. Announced only when
--- `announce` is set, as the game's AI does when the displays move on after a stop
--- (TrainAIController.updatePISStop: never for the first stop).
function MP_PuppetController:showStop(stopIndex, announce)
	local timetable = self.trainComposition.timetable;
	if timetable == nil or stopIndex == nil or stopIndex < 1 then
		return;
	end;
	if self.timetablePIS == nil then
		-- a service run: "not in service" (Berlin: a blank sign), not the last trip's destination
		if self.shownPIS ~= 0 then
			self.shownPIS = 0;
			self.trainComposition:onPISInfoUpdated(nil, 1, true);
		end;
		return;
	end;
	stopIndex = math.min(stopIndex, timetable:getNumStops());
	self.pisStop = stopIndex;
	local indexPIS = timetable:getStopIndexPIS(stopIndex);
	if indexPIS ~= self.shownPIS then
		self.shownPIS = indexPIS;
		self.trainComposition:onPISInfoUpdated(self.timetablePIS, indexPIS, not announce or indexPIS < 2);
	end;
end;

--- The trip the train is to have here: the server's; while another player drives, the one the
--- train has in their game. The server starts the next trip when it is due, its driver when they
--- take it, perhaps later or before that.
---@return string|nil wanted id of the timetable
---@return string|nil served the same of the server's trip
function MP_PuppetController:wantedTrip(state)
	if state.tripKey ~= self.servedKey or state.tripDay ~= self.servedDay then
		self.servedKey, self.servedDay = state.tripKey, state.tripDay;
		self.served = MP_Puppets.timetableId(state.tripKey, state.tripDay);
	end;
	local told = MP_Vehicle.told(state, "trip");
	if told == nil then
		return self.served, self.served;
	elseif told.text == "" then
		return self.trip or self.served, self.served;		-- between two services: the last one stays
	elseif told.text ~= self.trip and MP_Puppets:findTimetableById(told.text) == nil then
		return self.served, self.served;
	end;
	return told.text, self.served;
end;

--- Assigns the train's trip and keeps the displays on its stops.
function MP_PuppetController:updateTimetable(state, dt)
	local composition = self.trainComposition;
	local wanted, served = self:wantedTrip(state);
	self.tripApart = wanted ~= served;
	if wanted ~= self.trip then
		if now() < (self.timetableRetryAt or 0) then
			return;
		end;
		local timetable = MP_Puppets:findTimetableById(wanted);
		if timetable == nil then
			self.timetableRetryAt = now() + TIMETABLE_RETRY;
			if wanted ~= nil and wanted ~= self.missingTrip then
				self.missingTrip = wanted;
				MP_Puppets.stats.tripsMissing = MP_Puppets.stats.tripsMissing + 1;
			end;
			return;
		end;
		self.newTripAt = self.trip ~= nil and self.doorPhase == "open" and now() or nil;
		self.trip = wanted;
		if self.tripApart then
			self.stops = { stopIndex = 1, atStop = 1, departed = false };		-- taken before it is due: at its first stop
		end;
		self.atStop, self.departedFrom, self.pisStop, self.shownPIS = nil, nil, nil, nil;
		composition.timetable = nil;		-- no "unassigned" warning: the ControlCenter never knew it
		-- seeded: components draw here too (the driver's number in Hamburg's IBIS)
		local first = not self.tripApart and state.stopIndex or 1;
		local ok, err = MP_Identity.seeded("trip " .. tostring(self.trainId), composition.assignTimetable, composition,
			timetable, false, math.max(first, 1), true);
		if not ok then
			error(err, 0);
		end;
		MP_Puppets.stats.tripsAssigned = MP_Puppets.stats.tripsAssigned + 1;
		MP_World:writePlatforms(state);
	end;

	-- As the game's AI: the displays move on to the next stop 30 m after the train left a
	-- stop, and that is when the next stop is announced. Arriving changes nothing, unless
	-- the displays are behind (then silently).
	if composition.timetable == nil or self.trip == nil then
		return;
	end;
	local stops = self:stopsOf(state);
	if stops.atStop ~= nil and stops.atStop > 0 and stops.atStop ~= self.atStop then
		self.atStop			= stops.atStop;
		self.departedFrom	= stops.atStop;
		self.sinceDeparture	= 0;
		if self.pisStop == nil or self.pisStop < stops.atStop then
			self:showStop(stops.atStop, false);
		end;
	end;
	if self.departedFrom ~= nil and self.doorPhase == "closed" then
		self.sinceDeparture = self.sinceDeparture + math.abs(self.lastSpeed) * dt;
		if self.sinceDeparture > PIS_AFTER then
			local nextStop = self.departedFrom + 1;
			self.departedFrom = nil;
			if (self.pisStop or 0) < nextStop and nextStop <= composition.timetable:getNumStops() then
				self:showStop(nextStop, true);
			end;
		end;
	end;
end;

--- Where the train is on the trip it has here: stopIndex, atStop, departed. The server's belong
--- to the server's trip: while the driver of the train has another one, the last ones known for it.
function MP_PuppetController:stopsOf(state)
	local stops = self.stops;
	if stops == nil or not self.tripApart then
		stops = stops or {};
		stops.stopIndex, stops.atStop, stops.departed = state.stopIndex, state.atStop, state.departed;
		self.stops = stops;
	end;
	return stops;
end;

--- Keeps timetable, currentStopIndex, currentStop and currentStopPhase as a
--- TrainAIController would have them. The vehicles' announcement systems read them
--- (AnnouncementData.getAIStop: the station announcement when the doors open, the
--- terminus announcement at the last stop); without them the puppets stayed silent.
function MP_PuppetController:updateStopInfo(state)
	local timetable = self.trip ~= nil and self.trainComposition.timetable or nil;
	self.timetable = timetable;
	if timetable == nil then
		self.currentStopIndex, self.currentStop = nil, nil;
		self.currentStopPhase = TAIC_StopPhase ~= nil and TAIC_StopPhase.approaching or 1;
		return;
	end;
	local numStops = timetable:getNumStops();
	local stops = self:stopsOf(state);
	local index = math.max(stops.stopIndex or 1, 1);
	-- the game's AI heads for the next stop once its doors are shut
	if stops.departed and self.doorPhase == "closed" and index < numStops then
		index = index + 1;
	end;
	index = math.min(index, numStops);
	self.currentStopIndex = index;
	self.currentStop = timetable:getStop(index);

	local phases = TAIC_StopPhase or { approaching = 1, waitingForDeparture = 7, closingDoors = 8 };
	if self.doorPhase == "closing" then
		self.currentStopPhase = phases.closingDoors;
	elseif self.doorPhase == "open" or (not stops.departed and stops.atStop == stops.stopIndex and math.abs(self.lastSpeed) < 0.1) then
		self.currentStopPhase = phases.waitingForDeparture;
	else
		self.currentStopPhase = phases.approaching;
	end;
end;

--- Is the train standing at the stop the server names?
function MP_PuppetController:standsAtStop(state)
	local stops = self:stopsOf(state);
	return not stops.departed and stops.atStop ~= nil and stops.atStop == stops.stopIndex and math.abs(self.lastSpeed) < 0.1;
end;

--- Once per stop: does the train stand where the server has it, at the platform its timetable names
--- (with the server's changes, MP_World:writePlatforms)? If not, that goes to the log.
function MP_PuppetController:checkPlace(state)
	local index = state.atStop;
	local key = string.format("%s/%s/%s", tostring(state.tripDay), tostring(state.tripKey), tostring(index));
	if state.departed or index == nil or index ~= state.stopIndex or (state.speed or 0) > 0.1 or self.timetable == nil or state.driverId ~= nil then
		self.standsKey = nil;
		return;
	end;
	if self.standsKey ~= key then
		self.standsKey, self.standsSince = key, now();
	end;
	local arrives = math.abs(self.lastSpeed) > 0.1 or math.abs(self.gap) > PLACE_GAP;
	if self.placeChecked == key or now() - self.standsSince < (arrives and PLACE_LATE or PLACE_AFTER) then
		return;
	end;
	self.placeChecked = key;
	local stats = MP_Puppets.stats;
	local stop = self.timetable:getStop(index);
	local station = stop ~= nil and stop.station or nil;
	if station == nil or station.isAtPlatform == nil or tostring(stop.platform) == "99" then		-- 99: a stop off the map
		return;
	end;
	stats.placesChecked = (stats.placesChecked or 0) + 1;
	local place = string.format("%s/%s", tostring(station.nameShort), tostring(stop.platform));
	local ok, isThere = pcall(station.isAtPlatform, station, self.trainComposition, stop.platform, 0.05);
	if math.abs(self.gap) > PLACE_GAP then
		stats.wrongPlace = (stats.wrongPlace or 0) + 1;
		logPlace("Train %s is %.1f m %s the server's place at stop %s, %s", trainName(self.trainId), math.abs(self.gap),
			self.gap > 0 and "before" or "behind", tostring(index), place);
	elseif not ok or not isThere then
		stats.wrongPlatform = (stats.wrongPlatform or 0) + 1;
		local segment, distance = self:getLeadingEnd(self.direction);
		logPlace("Train %s stands at stop %s, %s, but not at that platform here: segment %s, %.0f m%s", trainName(self.trainId), tostring(index), place,
			tostring(segment), distance or 0, ok and "" or " (" .. tostring(isThere) .. ")");
	end;
end;

--- Works trains are loaded and unloaded at the stops whose timetable says so, as the game's
--- AI does on arrival (TrainAIController.updateCargo). A train that appears here under way
--- (joined later) gets what the last such stop behind it left on it.
function MP_PuppetController:updateCargo(state)
	local timetable = self.timetable;
	if timetable == nil or CargoManager == nil then
		return;
	end;
	local stops = self:stopsOf(state);
	local last = math.min(math.max(stops.stopIndex or 1, 1), timetable:getNumStops());
	if not stops.departed and not self:standsAtStop(state) then
		last = last - 1;		-- still on its way there
	end;
	if self.cargoTimetable == timetable and self.cargoStop == last then
		return;
	end;
	local first = self.cargoTimetable == timetable and (self.cargoStop or 0) + 1 or 1;
	self.cargoTimetable, self.cargoStop = timetable, last;
	for index = last, first, -1 do
		local stop = timetable:getStop(index);
		if stop ~= nil and stop.cargoState ~= nil then
			self.trainComposition:foreachVehicle(function(vehicle)
				local cargoManager = vehicle:getComponent(CargoManager);
				if cargoManager ~= nil then
					cargoManager:setLoadState(stop.cargoState);
				end;
			end);
			return;
		end;
	end;
end;

--- Parked trains are dark, as with the game's AI (TrainAIController.updateDeactivateCab,
--- updateWalkToOtherCab, updateCloseDoors): the lights inside go off, 10 s later the cab; the
--- driver is back 5 min before the departure, the lights are automatic again when it leaves.
--- A unit (MP_Coupling) has no driver and stays dark.
function MP_PuppetController:updateParked(state)
	local timetable = self.timetable;
	local parked = state.unit or timetable ~= nil and timetable.isParking ~= nil and timetable:isParking()
		and state.driverId == nil and self:standsAtStop(state);
	local composition = self.trainComposition;
	if not parked then
		if self.parkedAt ~= nil then
			self.parkedAt = nil;
			composition:callEvent("setInteriorLightState", EInteriorLightState.Auto);
			if self.cabOff then
				self.cabOff = nil;
				if state.driverId == nil then
					self.cabChangeAt = now();		-- it leaves without the usual wait
				end;
			end;
		end;
		return;
	end;
	if self.parkedAt == nil then
		self.parkedAt = now();
		composition:callEvent("setInteriorLightState", EInteriorLightState.Off);
	end;
	if state.unit or (timetable:getTimeUntilDeparture(self.currentStopIndex)) > PARKED_CAB_ON then
		if not self.cabOff and now() - self.parkedAt >= PARKED_CAB_OFF then
			self.cabOff = true;
			local cab = composition:getActiveCab();
			if cab ~= nil then
				composition:deactivateCab(cab);
			end;
		end;
	elseif self.cabOff then
		self.cabOff = nil;
		self.cabChangeAt = now() + (composition:getLength() or 0) / WALK_SPEED;
	end;
end;

---------------------------------------------------------------------------------------
-- doors and passengers

local function foreachDoorManager(composition, func)
	composition:foreachVehicle(function(vehicle)
		local doorManager = vehicle:getComponent(DoorManager);
		if doorManager ~= nil then
			func(vehicle, doorManager);
		end;
	end);
end;

--- Unlocks the doors on the platform side of every car standing at a platform.
---@param nextTrip boolean the doors are open already and the next trip starts: everybody may stay
---@return boolean any car found at a platform
function MP_PuppetController:unlockDoors(state, nextTrip)
	local any = false;
	foreachDoorManager(self.trainComposition, function(vehicle, doorManager)
		local _, platform = vehicle:getCurrentStation();
		if type(platform) ~= "table" or platform.platformSide == nil or platform.vehicles == nil then
			return;
		end;
		local direction = platform.vehicles[vehicle];
		if direction == nil then
			return;
		end;
		doorManager:unlockDoors(platform.platformSide * (direction == 1 and 1 or -1));
		if (state.load or 0) == 0 and not nextTrip then
			doorManager:allPassengersLeave();		-- the trip ends here
		end;
		any = true;
	end);
	return any;
end;

--- Seats passengers in free seats of a car with a body, as the game does when the body
--- is created (RailVehicle:onBodyCreated).
local function seatPassengers(vehicle, count)
	if vehicle.seats == nil or count <= 0 or g_passengerStationManager == nil then
		return;
	end;
	local taken, reserved = vehicle.passengersBySeat or {}, vehicle.reservedSeats or {};
	local free = {};
	for _, seat in ipairs(vehicle.seats) do
		if taken[seat] == nil and reserved[seat] == nil then		-- reserved: somebody is on the way to it
			table.insert(free, seat);
		end;
	end;
	for i = #free, 2, -1 do
		local j = math.random(1, i);
		free[i], free[j] = free[j], free[i];
	end;
	for i = 1, math.min(count, #free) do
		local seat = free[i];
		local transform;
		if seat.instanceIndex == nil then
			transform = SkeletalMeshComponent.getSocketTransform(seat.meshId, seat.socketName);
		else
			transform = StaticMeshComponent.getInstanceSocketTransform(seat.meshId, seat.socketName, seat.instanceIndex);
		end;
		local passenger = transform ~= nil and g_passengerStationManager:borrowAgent(true) or nil;
		if passenger == nil then
			return;
		end;
		Actor.setTransform(passenger, transform);
		passenger:enterState(PAStateSitting:new(passenger, vehicle, seat));
	end;
end;

--- Takes everybody off a train at once (DoorManager.despawnAllPassengers), also those still
--- looking for a seat.
function MP_Puppets.clearPassengers(composition)
	composition:foreachVehicle(function(vehicle)
		if (vehicle.passengerCount or 0) > 0 and vehicle.isVirtual then
			vehicle:boardPassengersVirtual(-vehicle.passengerCount);
		elseif not vehicle.isVirtual then
			local onBoard = {};
			for _, seats in ipairs({ vehicle.passengersBySeat or {}, vehicle.reservedSeats or {} }) do
				for _, passenger in pairs(seats) do
					onBoard[passenger] = true;
				end;
			end;
			for passenger in pairs(onBoard) do
				passenger:returnAgent();
			end;
		end;
	end);
end;

--- Sets the passenger count of every car to the server's load.
function MP_PuppetController:applyLoad(load)
	if load == nil then
		return;
	end;
	if self.timetable ~= nil and self.timetable.isServiceRun then
		MP_Puppets.clearPassengers(self.trainComposition);
		return;
	end;
	self.trainComposition:foreachVehicle(function(vehicle)
		local target = math.floor((vehicle.maxPassengerCount or 0) * load / 100 + 0.5);
		local delta = target - (vehicle.passengerCount or 0);
		if delta == 0 then
			return;
		end;
		if vehicle.isVirtual then
			vehicle:boardPassengersVirtual(delta);
		elseif delta > 0 then
			seatPassengers(vehicle, delta);
		end;		-- too many on a car with a body: they get off at the next stops
	end);
end;

--- The train is about to leave its stop, as the game's AI tells its cars then
--- (TrainAIController.callOnAIReadyForDeparture): Berlin's HK trains release their brakes audibly.
function MP_PuppetController:readyForDeparture()
	self.leavesWithoutDoors = nil;
	self.trainComposition:foreachVehicle(function(vehicle)
		vehicle:callEvent("onAIReadyForDeparture");
	end);
end;

--- The lights inside are automatic again whenever the train is done with a stop, as with the game's
--- AI (TrainAIController.updateCloseDoors). Trains without that automatic have them on from then on
--- (LightManager.setInteriorLightState); by day only lightOnArrival switches them on before that.
--- Not in a train a player drives, nor a parked one.
function MP_PuppetController:resetInteriorLights(state)
	if state.driverId == nil and self.parkedAt == nil then
		self.trainComposition:callEvent("setInteriorLightState", EInteriorLightState.Auto);
	end;
end;

--- Trains without that automatic arrive lit: the lights go on as soon as the train has bodies here, or
--- the AI has it back from a player. Not as in singleplayer, on purpose: there the bodies' scripts
--- switch them off when they first appear by day, and the train is dark until it is done with a stop.
--- After an idea from PaiinzZ's fork.
function MP_PuppetController:lightOnArrival(state)
	if self.trainComposition.isVirtual or state.driverId ~= nil or self.parkedAt ~= nil then
		self.arrivesLit = nil;
		return;
	end;
	if self.arrivesLit then
		return;
	end;
	self.arrivesLit = true;
	self.trainComposition:foreachVehicle(function(vehicle)
		local lightManager = vehicle:getComponent(LightManager);
		if lightManager ~= nil and lightManager.automaticPassengerLight == false
				and lightManager:getInteriorLightState() == EInteriorLightState.Off then
			lightManager:setInteriorLightState(EInteriorLightState.Auto);
		end;
	end);
end;

--- A train that opens no doors at its stop: nobody tells the clients when it leaves, it moves off.
function MP_PuppetController:watchDeparture(state)
	if state.driverId ~= nil or self.doorPhase ~= "closed" then
		self.leavesWithoutDoors = nil;
	elseif state.doors == "closed" and self:standsAtStop(state) then
		self.leavesWithoutDoors = true;
	elseif self.leavesWithoutDoors and math.abs(self.lastSpeed) >= 0.1 then
		self:resetInteriorLights(state);
		self:readyForDeparture();
	end;
end;

--- Door handling at stops.
---@return boolean hold the train is not ready to move (doors closing)
function MP_PuppetController:updateDoors(state, dt)
	if state.driverId ~= nil and state.doorMirror ~= nil then
		return self:mirrorDoors(state, dt);
	end;
	self.doorsApplied = nil;		-- the next driver's doors are applied anew
	-- open at the stop before this one: these doors close first
	local leftBehind = self.doorPhase ~= "closed" and math.abs(self.gap) > LEFT_BEHIND;
	if state.doors == "open" and not leftBehind then
		if self.doorPhase == "closing" then
			self.doorPhase = "closed";		-- they were still closing: open them again
			self.doorTimer = 0;
		end;
		if self.doorPhase == "closed" then
			if math.abs(self.lastSpeed) > 0.05 or math.abs(self.gap) > DOOR_STOP_GAP then
				return false;		-- not there yet
			end;
			self.doorTimer = self.doorTimer + dt;
			if self:unlockDoors(state) or self.doorTimer > DOOR_UNLOCK_GIVE_UP then
				self.doorPhase	= "open";
				self.openedAt	= now();
				self.doorTimer	= 0;
				MP_Puppets.stats.doorsOpened = MP_Puppets.stats.doorsOpened + 1;
			end;
		end;
		-- The next trip starts with the doors open: the game's AI releases them again then
		-- (updateOpenDoors), which announces line and direction. After changing ends, as the
		-- cab in use announces.
		if self.newTripAt ~= nil and self.doorPhase == "open" and now() - self.newTripAt > NEW_TRIP_WAIT
				and self.cabChangeAt == nil and self.trainComposition:getActiveCab() ~= nil then
			self.newTripAt = nil;
			self:resetInteriorLights(state);
			self:readyForDeparture();		-- the trip before is over
			self:unlockDoors(state, true);
		end;
		return false;
	end;
	self.newTripAt = nil;

	if self.doorPhase == "open" then
		self.doorPhase		= "closing";
		self.doorTimer		= 0;
		self.closeTimer		= DOORS_WARNING;
		self.trainComposition:callEvent("onAIDoorsClosingSoon");
	end;

	if self.doorPhase == "closing" then
		self.doorTimer	= self.doorTimer + dt;
		self.closeTimer	= self.closeTimer - dt;
		if self.closeTimer <= 0 then
			self.closeTimer = 1;
			self:resetInteriorLights(state);
			foreachDoorManager(self.trainComposition, function(vehicle, doorManager)
				doorManager:closeDoors();
			end);
		end;
		local closed = self.doorTimer > DOORS_WARNING and self.trainComposition:allDoorsClosed();
		if not closed and self.doorTimer < DOORS_CLOSE_MAX then
			return true;
		end;
		self.doorPhase = "closed";
		self.doorTimer = 0;
		self:applyLoad(state.load);
		if state.driverId == nil then
			self:readyForDeparture();
		end;
	end;

	if state.doors == "closed" then
		self.doorTimer = 0;
	end;
	return false;
end;

--- Another player drives the train: its doors as on the driver's train (MP_Doors).
--- Never holds the train: it moves when the driver's does.
function MP_PuppetController:mirrorDoors(state, dt)
	self.mirrorTimer = (self.mirrorTimer or 0) - dt;
	if self.mirrorTimer > 0 and self.mirrorSeq == state.doorMirror.seq then
		return false;
	end;
	self.mirrorTimer	= MP_Doors.APPLY_INTERVAL;
	self.mirrorSeq		= state.doorMirror.seq;
	local ok, open = pcall(MP_Doors.apply, self, state.doorMirror);
	if not ok then
		if not self.mirrorWarned then
			self.mirrorWarned = true;
			log("Train %d: cannot apply the driver's doors: %s", self.trainId, tostring(open));
		end;
		return false;
	end;
	-- for the server's door handling once the AI drives again, and the load after a stop
	if open then
		self.doorPhase = "open";
	elseif self.doorPhase == "open" then
		self.doorPhase = "closed";
		self:applyLoad(state.load);
	end;
	self.doorTimer = 0;
	return false;
end;

--- Cab doors, cab and train interactions: only where the train may be taken over, or could be
--- with the DLC it needs.
function MP_PuppetController:allowUserInteractions()
	return MP_Takeover ~= nil and MP_Takeover.isFree(self.trainId);
end;

--- Called by the composition when a timetable is assigned (TrainComposition:onTimetableStarted).
function MP_PuppetController:onTimetableChanged(timetable, stopIndex)
	self.timetablePIS = timetable ~= nil and timetable:getTimetablePIS() or nil;
	self.shownPIS = nil;
	-- lights and displays, as the game's AI does; not while the driver walks to the other end, nor
	-- in another player's train
	if timetable ~= nil and self.trainComposition:getActiveCab() == nil and self.cabChangeAt == nil and not self.mirrorsCab then
		self:activateLeadingCab();
	end;
	self.pisStop = nil;
	self:showStop(stopIndex or 1, false);		-- a train appearing doesn't announce
end;

function MP_PuppetController:onTimetableCompleted()
end;

function MP_PuppetController:onDestroy()
end;

---------------------------------------------------------------------------------------
-- puppets

--- Creates the game train with its leading end at the server's front, the same way round as
--- the game would (ControlCenter:_spawn_spawnTrainCompositionInternal): its front always looks
--- in platform direction 1, so in a train that appeared in direction 2 the rear leads.
--- spawnTrainComposition only knows direction 1.
function MP_Puppets.create(controlCenter, train, contentName)
	if not train.rearLeads then
		return controlCenter:spawnTrainComposition(contentName, train.segment, train.distance, nil, true, true);
	end;
	-- the game builds this train from its tail forwards: the switches under it must lead to
	-- the server's front
	local tailSegment, tailDistance = RailwaySystem.walkOnSegment(train.segment, train.distance, -(train.length or 0));
	if tailSegment ~= nil then
		local way, segments = wayTo(tailSegment, tailDistance, train.segment, train.distance, MAX_FOLLOW);
		if way == nil then
			way, segments = wayWithoutSignals(tailSegment, tailDistance, train.segment, train.distance, MAX_FOLLOW);
		end;
		for n = 1, #(segments or {}) - 1 do
			if not setSwitch(segments[n], segments[n + 1]) then
				return nil;		-- a train on the switch: tried again (RETRY_SPAWN)
			end;
		end;
	end;
	return (controlCenter:_spawn_spawnTrainCompositionInternal(contentName, train.segment, train.distance, nil, 2));
end;

--- Would the player's "Density of AI lines" setting leave this timetable's AI train out in
--- singleplayer (TrainAIController.update, ControlCenter.dispatchTrainsAsync)? Never a
--- timetable players can drive (the game's maps give none of those a density priority).
function MP_Puppets.isLeftOutTimetable(timetable)
	return timetable ~= nil and timetable.runAIService == true and timetable.shouldRunForCurrentDensity ~= nil
		and not timetable:shouldRunForCurrentDensity() and timetable.isHidden ~= nil and timetable:isHidden() == true;
end;

--- Has this game no train for the server's train because of that setting? The server runs it
--- all the same. A train with a player driving or aboard is always here.
function MP_Puppets:isLeftOut(train)
	if train == nil or train.driverId ~= nil
		or not MP_Puppets.isLeftOutTimetable(self:findTimetable(train.tripKey, train.tripDay)) then
		return false;
	end;
	return MP_Avatars == nil or not MP_Avatars:isAboard(train.id);
end;

--- Spawns the game train for a server train at its position.
---@return boolean spawned
function MP_Puppets:spawn(train)
	if train.composition == nil or train.composition == "" then
		return false;
	end;
	if RailwaySystem.getSegmentLength(train.segment) == nil then
		return false;
	end;

	local name, base = train.composition, train.baseComposition;
	-- a repaint may take its models from the DLC its train belongs to: without that, the game's stand-in
	if base ~= nil and base ~= name and MP_Dlc.ofContent(base) ~= nil then
		name = base;
	end;
	local ok, composition = MP_Identity.create(train, MP_Puppets.create, g_controlCenter, train, name);
	-- a repaint the server picked but this game does not have: the composition the
	-- timetable asked for
	if (not ok or composition == nil) and base ~= nil and base ~= "" and base ~= name then
		if not self.warned[train.composition] then
			self.warned[train.composition] = true;
			log("Repaint %s not available (%s): using %s", train.composition, tostring(ok and "not found" or composition), base);
		end;
		ok, composition = MP_Identity.create(train, MP_Puppets.create, g_controlCenter, train, base);
	end;
	if not ok or composition == nil then
		if not ok and not self.warned[train.composition] then
			self.warned[train.composition] = true;
			log("Cannot spawn composition %s: %s", train.composition, tostring(composition));
		end;
		self.stats.failed = self.stats.failed + 1;
		return false;
	end;

	local controller = MP_PuppetController.new(train.id, composition);
	controller.lastSpeed = math.max(train.speed or 0, 0);		-- (re)spawned on a moving train: keep up
	composition.aiController = controller;		-- set first: no TrainAIController is created
	composition:setIsAIControlled(true, true);
	composition.mpTrainId = train.id;
	MP_Identity.apply(train, composition);
	MP_Puppets.overrideHandlers(composition, controller);

	self.puppets[train.id] = { id = train.id, composition = composition, controller = controller, formation = train.formation };
	controller:applyLoad(train.load);		-- still without bodies: only numbers
	self.stats.spawned = self.stats.spawned + 1;
	return true;
end;

--- The player takes the train over (MP_Takeover): the controller lets go and the game's
--- own handlers for a player's train apply again (red signal, collision, derailing).
function MP_Puppets:release(trainId)
	local puppet = self.puppets[trainId];
	if puppet == nil then
		return;
	end;
	puppet.driven = true;
	local composition = puppet.composition;
	if puppet.controller ~= nil and composition:getActiveDirection() ~= puppet.controller.direction then
		composition:setActiveDirection(puppet.controller.direction);	-- taken over while its driver walks to the other cab
	end;
	composition.onPassedStopSignal, composition.onIllegalTurnaroundDetected = nil, nil;
	composition.onCollided, composition.onDerailed = nil, nil;
end;

--- The player handed the train back: a new controller follows the server again.
function MP_Puppets:adopt(trainId)
	local puppet = self.puppets[trainId];
	if puppet == nil or puppet.composition.killPending then
		return;
	end;
	local composition = puppet.composition;
	local cab = composition:getActiveCab();
	if cab ~= nil and MP_Takeover.isStanding(composition) and composition:getActiveDirection() ~= cab:getCabOrientation() then
		composition:setActiveDirection(cab:getCabOrientation());		-- the player left the reverser at R
	end;
	local controller = MP_PuppetController.new(trainId, composition);
	controller.lastSpeed = composition:getCurrentSpeed(true);
	composition.aiController = controller;			-- set first: no TrainAIController is created
	composition:setIsAIControlled(true, true);
	if composition.aiController ~= controller then	-- was still AI-controlled
		composition.aiController = controller;
	end;
	MP_Puppets.overrideHandlers(composition, controller);
	puppet.controller = controller;
	puppet.driven = false;
end;

--- The place of one end of a train of this game, and of the server's front.
local function metresApart(composition, direction, train)
	local location = RailwaySystem.getLocation(leadingEnd(composition, direction));
	return (location - RailwaySystem.getLocation(train.segment, train.distance)):magnitude();
end;

--- Is the puppet still to couple or split as the server's train did? The id of the unit, or nil.
function MP_Puppets.unitToReform(puppet, train)
	if train == nil or puppet.driven or puppet.formation == train.formation or puppet.composition.killPending
		or now() - (train.formedAt or 0) > REFORM_MAX then
		return nil;
	end;
	return train.joins or train.leftUnit;
end;

--- The server's train has coupled or left a unit: this one does the same, with the game's own
--- functions, so that the cars stay where they are. Until it can (it may still be on its way there)
--- it follows the server's train as that stood before. If it takes too long or can't be done, the
--- train is made anew (MP_Puppets:isFormedAnew).
---@return table|nil state the one to follow, nil: stand still
function MP_PuppetController:followFormation(state)
	if self.reformedAt ~= nil then
		if now() - self.reformedAt < REFORM_HOLD then
			return nil;
		end;
		self.reformedAt = nil;
	end;
	local puppet = MP_Puppets.puppets[self.trainId];
	local unitId = puppet ~= nil and puppet.controller == self and MP_Puppets.unitToReform(puppet, state) or nil;
	if unitId == nil then
		return state;
	end;
	local change = state.joins ~= nil and MP_Puppets.coupleUnit or MP_Puppets.leaveUnit;
	local ok, done = pcall(change, MP_Puppets, puppet, state, unitId);
	if not ok then
		log("Train %d: cannot %s here, it is made anew: %s", self.trainId, state.joins ~= nil and "couple" or "split", tostring(done));
		state.joins, state.leftUnit = nil, nil;
		return state;
	elseif done then
		state.joins, state.leftUnit = nil, nil;
		self.reformedAt = now();
		return nil;
	end;
	if state.before == nil or state.before.segment == nil then
		return state;
	end;
	return setmetatable({ segment = state.before.segment, distance = state.before.distance, speed = 0, accel = 0 }, { __index = state });
end;

--- Everything the puppet knows about its way and its cars starts anew.
local function onReformed(puppet, train, hadCab)
	local controller, composition = puppet.controller, puppet.composition;
	puppet.formation = train.formation;
	controller.lastSpeed, controller.lastStep = 0, 0;
	controller.pathTimer, controller.gapSegment = 0, nil;
	controller.places, controller.history, controller.due, controller.recorded = {}, {}, {}, nil;
	controller.mpFrame, controller.doorsApplied, controller.arrivesLit = nil, nil, nil;
	if hadCab and composition:getActiveCab() == nil and not controller.mirrorsCab then
		controller.cabChangeAt = now();		-- that cab is at the other end or gone: its driver walks to the leading one (changeEnds)
	end;
	composition:callEvent("setInteriorLightState", controller.parkedAt ~= nil and EInteriorLightState.Off or EInteriorLightState.Auto);
	MP_Identity.apply(train, composition);
	MP_Puppets.stats.reformed = (MP_Puppets.stats.reformed or 0) + 1;
end;

local function endOf(composition, direction)
	return direction > 0 and composition:getFirstVehicle(false) or composition:getLastVehicle(false);
end;

---@return boolean done false: not near enough yet
function MP_Puppets:coupleUnit(puppet, train, unitId)
	local other = self.puppets[unitId];
	if other == nil or other.composition.killPending then
		error("the unit is not here", 0);
	end;
	local composition, unit = puppet.composition, other.composition;
	if math.abs(composition:getLength() + unit:getLength() - train.length) > SAME_LENGTH then
		error("it has other cars", 0);
	end;
	local nearest, ours, theirs = math.huge, nil, nil;
	for _, direction in ipairs({ 1, -1 }) do
		local location = RailwaySystem.getLocation(leadingEnd(composition, direction));
		for _, unitDirection in ipairs({ 1, -1 }) do
			local metres = (location - RailwaySystem.getLocation(leadingEnd(unit, unitDirection))):magnitude();
			if metres < nearest then
				nearest, ours, theirs = metres, direction, unitDirection;
			end;
		end;
	end;
	if nearest > REFORM_NEAR then
		return false;
	end;
	local hadCab = composition:getActiveCab() ~= nil;
	composition:setCurrentSpeed(0);
	composition:coupleCompositions(endOf(composition, ours), ours > 0, endOf(unit, theirs), theirs > 0);
	self:forget(unitId);
	onReformed(puppet, train, hadCab);
	return true;
end;

---@return boolean done false: it doesn't stand there yet
function MP_Puppets:leaveUnit(puppet, train, unitId)
	local unit, whole, controller = MP_World.trains[unitId], puppet.composition, puppet.controller;
	if unit == nil then
		error("the unit is gone", 0);
	end;
	if unit.segment == nil or math.abs(controller.lastSpeed) > 0.1 then
		return false;
	end;
	local front, rear = metresApart(whole, 1, unit), metresApart(whole, -1, unit);
	if math.min(front, rear) > REFORM_NEAR then
		return false;
	end;
	if math.abs(whole:getLength() - unit.length - train.length) > SAME_LENGTH then
		error("it has other cars", 0);
	end;
	-- the last car of the part at the composition's front
	local atFront = front <= rear;
	local length, last = atFront and unit.length or train.length, 0;
	while length > SAME_LENGTH / 2 and last < whole:getVehicleCount() - 1 do
		last = last + 1;
		length = length - whole:getVehicleByIndex(last):getLength();
	end;
	if math.abs(length) > SAME_LENGTH / 2 or last == 0 then
		error("there is no coupling at that place", 0);
	end;
	local cab = whole:getActiveCab();
	if cab ~= nil then
		whole:deactivateCab(cab);		-- its driver goes to the other end now; with a cab on, the game brakes the other part
	end;
	local second = whole:splitComposition(whole:getVehicleByIndex(last), whole:getVehicleByIndex(last + 1));
	local standing, continuing = whole, second;
	if not atFront then
		standing, continuing = second, whole;
	end;
	if continuing ~= whole then
		-- the train goes on as the new composition, with its controller; its trip is assigned anew
		continuing.mpTrainId, continuing.courseNumber = train.id, whole.courseNumber;
		continuing:setIsAIControlled(true, true);
		continuing.aiController = controller;
		controller.trainComposition, controller.trip, controller.timetableRetryAt = continuing, nil, nil;
		puppet.composition = continuing;
		self.overrideHandlers(continuing, controller);
	end;
	standing.timetable = nil;
	self:takeIn(unit, standing);
	onReformed(puppet, train, cab ~= nil);
	return true;
end;

--- A train that is here already is the server's train from now on: the unit the player's train
--- has left (MP_Coupling).
function MP_Puppets:takeIn(train, composition)
	local isFront = metresApart(composition, 1, train) <= metresApart(composition, -1, train);
	composition:setActiveDirection(isFront and 1 or -1);
	composition.mpTrainId = train.id;
	self.puppets[train.id] = { id = train.id, composition = composition, formation = train.formation };
	self:adopt(train.id);
	MP_Identity.apply(train, composition);
end;

--- The train is part of another one now, here too: nothing to remove.
function MP_Puppets:forget(trainId)
	self.puppets[trainId] = nil;
	if MP_Signals ~= nil then
		MP_Signals:onPuppetGone(trainId);
	end;
end;

function MP_Puppets:remove(trainId)
	local puppet = self.puppets[trainId];
	self.puppets[trainId] = nil;
	if puppet ~= nil and MP_Signals ~= nil then
		MP_Signals:onPuppetGone(trainId);		-- no route may keep watching a destroyed train
	end;
	if puppet ~= nil and not puppet.composition.killPending then
		puppet.composition.timetable = nil;		-- no "Cannot unassign timetable" warning: the ControlCenter never knew it
		pcall(puppet.composition.destroy, puppet.composition, true);
	end;
end;

function MP_Puppets:removeAll()
	for id in pairs(self.puppets) do
		self:remove(id);
	end;
	self.retryAt = {};
end;

function MP_Puppets.isActive()
	local scenario = g_scenario;
	return MP_GameMode.isMultiplayerScenario(scenario) and not scenario.isLoading and scenario.hasGameStarted
		and g_controlCenter ~= nil and RailwaySystem ~= nil and RailwaySystem.isRailwaySystemPresent();
end;

--- Was the train coupled or split since the puppet was made? It stays as it is while the player
--- here is aboard, and until the server's position is newer than that.
function MP_Puppets:isFormedAnew(puppet, train)
	if puppet.formation == train.formation or puppet.composition.killPending then
		return false;
	end;
	if math.abs((puppet.composition:getLength() or 0) - (train.length or 0)) < SAME_LENGTH then
		puppet.formation = train.formation;		-- by the player here, who drove it
		return false;
	end;
	return (train.statesAt or 0) > (train.formedAt or 0) and self.unitToReform(puppet, train) == nil and (MP_Avatars == nil or MP_Avatars.ownTrainId ~= train.id);
end;

function MP_Puppets:manage()
	local time = now();

	-- units whose cars are still in use here: coupled or left by a puppet that is to do the same
	local inUse = {};
	local gone = MP_World.unitGone;
	if gone ~= nil and time - gone.at < MP_World.UNIT_GONE then
		inUse[gone.id] = true;		-- the message about the train that took it comes next
	end;
	for id, puppet in pairs(self.puppets) do
		local unitId = MP_Puppets.unitToReform(puppet, MP_World.trains[id]);
		if unitId ~= nil then
			inUse[unitId] = true;
		end;
	end;

	for id, puppet in pairs(self.puppets) do
		local train = MP_World.trains[id];
		if puppet.driven then
			-- the player drives it: hands off (gone on the server: MP_Takeover ends the drive)
			if train == nil and not MP_Takeover.isDriving(id) then
				self:remove(id);
			end;
		elseif MP_Coupling ~= nil and MP_Coupling:keeps(id) then
			-- the unit our train couples: it takes it in
		elseif train == nil and inUse[id] then
			-- the unit another train couples
		elseif train == nil or self:isLeftOut(train) then
			self:remove(id);
		elseif self:isFormedAnew(puppet, train) then
			self:remove(id);		-- made anew below, with its cars of now
		elseif puppet.composition.killPending or puppet.controller.needsRespawn then
			logPlace("Train %s is set down anew where the server has it: %s", trainName(id),
				puppet.controller ~= nil and puppet.controller.respawnReason or "the game took it off the track");
			self:remove(id);
			self.stats.respawned = self.stats.respawned + 1;
		end;
	end;

	for id, train in pairs(MP_World.trains) do
		if self.puppets[id] == nil and train.segment ~= nil and not inUse[id]
			and time - (train.updatedAt or 0) < STATE_TIMEOUT and (self.retryAt[id] or 0) <= time
			and not self:isLeftOut(train) and not (MP_Coupling ~= nil and MP_Coupling:hasUnit(train)) then
			if not self:spawn(train) then
				self.retryAt[id] = time + RETRY_SPAWN;
			end;
		end;
	end;
end;

function MP_Puppets:updateNoPause(dt)
	if not MP_Puppets.isActive() then
		if next(self.puppets) ~= nil then
			self:removeAll();
		end;
		return;
	end;

	self.manageTimer = (self.manageTimer or 0) - dt;
	if self.manageTimer > 0 then
		return;
	end;
	self.manageTimer = MANAGE_INTERVAL;

	local ok, err = pcall(self.manage, self);
	if not ok then
		log("Error: %s", tostring(err));
	end;
end;

--- Debug: puts the player next to the front of the next server train (by id).
function MP_Puppets:teleportToNext()
	if not MP_Puppets.isActive() or g_scenario.freePlay == nil then
		return false;
	end;
	local ids = {};
	for id in pairs(self.puppets) do
		table.insert(ids, id);
	end;
	table.sort(ids);
	if #ids == 0 then
		return false;
	end;
	local nextId = ids[1];
	for _, id in ipairs(ids) do
		if id > (self.lastTeleportId or -1) then
			nextId = id;
			break;
		end;
	end;
	self.lastTeleportId = nextId;

	local composition = self.puppets[nextId].composition;
	local segment, distance = composition:getTrainFront(false, true);
	local location, forward = RailwaySystem.getLocation(segment, distance);
	if location == nil then
		return false;
	end;
	local side = Vector3:new(-forward.y, forward.x, 0);		-- to the left of the train, 4 m away, looking at it
	local spot = Vector3:new(location.x + 4 * side.x, location.y + 4 * side.y, location.z + 1.5);
	local yaw = math.deg(math.atan2(-side.y, -side.x));
	g_scenario.freePlay:_teleportCharacter(Transform:new(spot, Vector3:new(0, 0, yaw)));

	local train = MP_World.trains[nextId];
	MP_Session.notify("At server train %d: %s", nextId, train ~= nil and train.service or "?");
	return true;
end;

function MP_Puppets:getStatusText()
	local count, visible = 0, 0;
	for _, puppet in pairs(self.puppets) do
		count = count + 1;
		if not puppet.composition.isVirtual then
			visible = visible + 1;
		end;
	end;
	local s = self.stats;
	return string.format("puppets %d (%d with bodies), spawned %d, failed %d, respawned %d, coupled or split %d, reversed %d, doors opened %d, trips assigned %d, not found %d; stops checked %d, not at the platform %d, off by more than %d m %d",
		count, visible, s.spawned, s.failed, s.respawned, s.reformed or 0, s.reversed, s.doorsOpened, s.tripsAssigned, s.tripsMissing,
		s.placesChecked or 0, s.wrongPlatform or 0, PLACE_GAP, s.wrongPlace or 0);
end;

MP_Gate.addListener(MP_Puppets);

--- for Patches/
MP_Puppets.internal = {};
