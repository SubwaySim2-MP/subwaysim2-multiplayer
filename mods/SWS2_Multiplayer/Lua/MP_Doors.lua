--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Doors.lua
--
-- The doors of a train a player drives, as everybody else sees them.
--
-- The driver's game runs the doors: the player unlocks a side, passengers (or the player)
-- open single doors, the doors close by themselves or when the side is locked. Every
-- 0.1 s the driver's client reads them and, when something changed (else once a second),
-- sends PLAYER_DOORS; the server passes it on to everyone as TRAIN_DOORS and repeats the
-- last one every second (lost packets, players who join later).
--
-- Every client may have spawned the train from the other end (puppets spawn at the
-- server's front, which changes when the train reverses), so cars and doors are counted
-- in a frame both can find on the track:
--   * cars from the end at `segment`/`distance` (the driver's composition front; the
--     receiver takes its end nearest to that point)
--   * sides as seen facing away from that end: bit 0 left, bit 1 right of `unlocked`
--   * per side the car's doors from front to back (by their place along the train), a
--     bit each in `left` / `right`: set while the door opens or is open
--
-- The receiving puppet unlocks and locks the sides as the driver's train does, and keeps
-- the driver's open doors open. It closes a door when its bit changes (or when the car gets
-- a body): passengers on the receiving side may still open a door of an unlocked side by
-- themselves. What the player there does with a door goes to the driver's game: MP_Use.
--
-- A driver who goes far from their standing train: the game takes its bodies, and the doors
-- with them (the unlocked sides stay, in DoorManager), and builds the cars anew with closed
-- doors. The doors as they were are kept meanwhile, sent as before, and opened again when
-- the bodies are back (keep, kept, restore; hooked in Patches/TrainComposition.lua).
-- PaiinzZ's fork (https://github.com/PaiinzZ) found and first fixed this; written anew here.
--
--
-- Author:	divadsn
-- Date:	19/12/2026
--
--

MP_Doors = MP_Doors or {};

MP_Doors.REPEAT_INTERVAL	= 1.0;		-- s: the driver sends its doors at least this often
MP_Doors.APPLY_INTERVAL		= 0.2;		-- s between applying a received state to a puppet
MP_Doors.MAX_DOORS			= 16;		-- per car and side (u16 masks)

MP_Doors.stats = MP_Doors.stats or { sent = 0, received = 0, opened = 0, closed = 0, unlocked = 0, locked = 0 };

local LEFT, RIGHT = -1, 1;			-- RVDM_DoorSide

local function hasBit(mask, k)
	return math.floor((mask or 0) / 2 ^ (k - 1)) % 2 == 1;
end;

local function sideBit(side)
	return side == LEFT and 1 or 2;
end;

local function location(segment, distance)
	if segment == nil then
		return nil;
	end;
	local ok, loc = pcall(RailwaySystem.getLocation, segment, distance);
	return ok and loc or nil;
end;

--- The composition's ends: front (vehicle 1's end) and rear, as track positions.
local function ends(composition)
	local fs, fd = composition:getTrainFront(true, true);
	local rs, rd = composition:getTrainRear(true, true);
	return fs, fd, rs, rd;
end;

--- Cars counted from one end (f = 1: the composition's front, -1: its rear). Per car:
--- vehicle, doorManager, o (the vehicle's orientation in this frame) and per side (LEFT,
--- RIGHT, facing away from that end) its doors from front to back.
function MP_Doors.layout(composition, f)
	local vehicles = composition:getVehicles();
	local fs, fd, rs, rd = ends(composition);
	local a, b = location(fs, fd), location(rs, rd);
	local axis = (a ~= nil and b ~= nil) and (a - b) or nil;	-- along the composition, rear to front
	local cars = {};
	for i = 1, #vehicles do
		local vehicle = vehicles[f > 0 and i or #vehicles + 1 - i];
		local doorManager = vehicle:getComponent(DoorManager);
		local car = { vehicle = vehicle, doorManager = doorManager, o = (vehicle:getOrientation() or 1) * f,
					  sides = { [LEFT] = {}, [RIGHT] = {} } };
		if doorManager ~= nil then
			for index, door in ipairs(doorManager.passengerDoors or {}) do
				local side = (door.side or LEFT) * car.o;
				local x = index * car.o;		-- without a track position: the car's list order
				if axis ~= nil then
					local ok, loc = pcall(door.getExteriorLocation, door);
					if ok and loc ~= nil then
						x = Vector3.dotProduct(loc, axis) * f;
					end;
				end;
				table.insert(car.sides[side], { door = door, x = x });
			end;
			for _, list in pairs(car.sides) do
				table.sort(list, function(p, q) return p.x > q.x; end);
			end;
		end;
		cars[i] = car;
	end;
	return cars;
end;

--- whether a door opens or is open (its animation target), as the driver's game has it
local function doorWantsOpen(door)
	return (door.animTimeTarget or 0) > 0.5;
end;

--- The doors of a composition, in the frame of its front: { segment, distance, cars }.
---@param kept table|nil the doors kept for a composition without bodies (MP_Doors.kept)
function MP_Doors.capture(composition, kept)
	local segment, distance = ends(composition);
	local out = { segment = segment, distance = distance, cars = {} };
	for i, car in ipairs(MP_Doors.layout(composition, 1)) do
		local unlocked, masks = 0, { [LEFT] = 0, [RIGHT] = 0 };
		local dm = car.doorManager;
		if dm ~= nil then
			for _, localSide in ipairs({ LEFT, RIGHT }) do
				if dm.doorsUnlocked ~= nil and dm.doorsUnlocked[localSide] then
					unlocked = unlocked + sideBit(localSide * car.o);
				end;
			end;
			for side, list in pairs(car.sides) do
				for k, entry in ipairs(list) do
					if k <= MP_Doors.MAX_DOORS and doorWantsOpen(entry.door) then
						masks[side] = masks[side] + 2 ^ (k - 1);
					end;
				end;
			end;
		end;
		if composition.isVirtual then
			-- no doors, or only those of the cars built so far (spread spawning): as they were
			local was = kept ~= nil and kept.cars[car.vehicle] or nil;
			for _, side in ipairs({ LEFT, RIGHT }) do
				masks[side] = was ~= nil and was.masks[side * car.o] or 0;
			end;
		end;
		out.cars[i] = { unlocked = unlocked, left = masks[LEFT], right = masks[RIGHT] };
	end;
	return out;
end;

local function stateKey(state)
	local parts = {};
	for i, car in ipairs(state.cars) do
		parts[i] = car.unlocked .. ":" .. car.left .. ":" .. car.right;
	end;
	return table.concat(parts, ",");
end;

---------------------------------------------------------------------------------------
-- the driver's train without bodies

--- Keeps the doors of the train the player drives, right before its bodies go. Per car,
--- sides as the vehicle's own: unlocked, the doors' masks and the open doors by their index
--- (-> whether they stay open, or close by themselves).
function MP_Doors.keep(driving)
	local kept = { cars = {}, cabDoorOpen = false };
	for _, car in ipairs(MP_Doors.layout(driving.composition, 1)) do
		local dm = car.doorManager;
		if dm ~= nil then
			local was = { unlocked = {}, masks = { [LEFT] = 0, [RIGHT] = 0 }, open = {} };
			for _, side in ipairs({ LEFT, RIGHT }) do
				was.unlocked[side] = dm.doorsUnlocked ~= nil and dm.doorsUnlocked[side] or nil;
			end;
			for side, list in pairs(car.sides) do
				for k, entry in ipairs(list) do
					if k <= MP_Doors.MAX_DOORS and doorWantsOpen(entry.door) then
						was.masks[side * car.o] = was.masks[side * car.o] + 2 ^ (k - 1);
					end;
				end;
			end;
			for index, door in ipairs(dm.passengerDoors or {}) do
				if doorWantsOpen(door) then
					was.open[index] = { side = door.side or LEFT, stays = door.autoCloseEnabled == false };
				end;
			end;
			-- a cab door that keeps the train from moving counts as an open door (allDoorsClosed);
			-- the game builds it closed again, as in singleplayer
			for _, door in ipairs(dm.cabDoors or {}) do
				if door.canPreventTraction ~= nil and door:canPreventTraction()
					and not door:isInStatus(ERVDM_DoorStatus.Closed) then
					kept.cabDoorOpen = true;
				end;
			end;
			kept.cars[car.vehicle] = was;
		end;
	end;
	driving.keptDoors = kept;
end;

--- What is kept of the driver's doors, or nil. A side locked since (the local AI leaving a
--- stop) stays locked with its doors shut; a train that moves since has nothing kept.
function MP_Doors.kept(driving)
	local kept = driving.keptDoors;
	if kept == nil then
		return nil;
	end;
	if not MP_Takeover.isStanding(driving.composition) then
		driving.keptDoors = nil;
		return nil;
	end;
	for vehicle, was in pairs(kept.cars) do
		local dm = vehicle:getComponent(DoorManager);
		for _, side in ipairs({ LEFT, RIGHT }) do
			if was.unlocked[side] and not dm.doorsUnlocked[side] then
				was.unlocked[side], was.masks[side] = nil, 0;
				for index, door in pairs(was.open) do
					if door.side == side then
						was.open[index] = nil;
					end;
				end;
			end;
		end;
	end;
	return kept;
end;

--- Whether the standing train without bodies has doors released or open: PLAYER_TRAIN's
--- "doors", which with bodies is `not allDoorsClosed()`.
function MP_Doors.openWithoutBodies(driving)
	for _, vehicle in ipairs(driving.composition:getVehicles()) do
		local dm = vehicle:getComponent(DoorManager);
		if dm ~= nil and dm.doorsUnlocked ~= nil and (dm.doorsUnlocked[LEFT] or dm.doorsUnlocked[RIGHT]) then
			return true;
		end;
	end;
	local kept = MP_Doors.kept(driving);
	if kept == nil then
		return false;
	end;
	for _, was in pairs(kept.cars) do
		if next(was.open) ~= nil then
			return true;		-- open although not released
		end;
	end;
	return kept.cabDoorOpen;
end;

--- The bodies are back: the sides and doors as they were.
function MP_Doors.restore(driving, kept)
	driving.keptDoors = nil;
	for vehicle, was in pairs(kept.cars) do
		local dm = vehicle:getComponent(DoorManager);
		for _, side in ipairs({ LEFT, RIGHT }) do
			if was.unlocked[side] and not dm.doorsUnlocked[side] then
				dm:unlockDoors(side * (vehicle:getOrientation() or 1));
			end;
		end;
		for index, open in pairs(was.open) do
			local door = dm.passengerDoors[index];
			if door ~= nil and not doorWantsOpen(door) then
				-- open at once and without its sound, as if it had been there all along
				local before = door.animTimeCurrent;
				door.animTimeCurrent = 1;
				door:openDoor(open.stays);
				if not doorWantsOpen(door) then
					door.animTimeCurrent = before;		-- it may not open
				end;
			end;
		end;
	end;
end;

---------------------------------------------------------------------------------------
-- the driver's side

--- Sends the doors of the train the player drives when they changed, else every
--- REPEAT_INTERVAL: send(data, changed). `driving` is MP_Takeover's { trainId, composition }.
function MP_Doors.report(driving, send)
	local state = MP_Doors.capture(driving.composition, MP_Doors.kept(driving));
	if state.segment == nil then
		return;
	end;
	local key = stateKey(state);
	local time = MP_Net.now();
	if key == driving.doorsKey and time - (driving.doorsSentAt or 0) < MP_Doors.REPEAT_INTERVAL then
		return;
	end;
	local changed = key ~= driving.doorsKey;
	driving.doorsKey	= key;
	driving.doorsSentAt	= time;
	driving.doorsSeq	= ((driving.doorsSeq or 0) + 1) % 65536;
	send({
		trainId		= driving.trainId,
		seq			= driving.doorsSeq,
		segment		= state.segment,
		distance	= state.distance,
		cars		= state.cars,
	}, changed);
	MP_Doors.stats.sent = MP_Doors.stats.sent + 1;
end;

---------------------------------------------------------------------------------------
-- everybody else

--- TRAIN_DOORS: keeps the newest state of a train another player drives.
function MP_Doors.receive(train, data, myPlayerId)
	if train == nil or train.driverId == nil or train.driverId == myPlayerId then
		return;
	end;
	local old = train.doorMirror;
	if old ~= nil then
		local delta = (data.seq - old.seq) % 65536;
		if delta == 0 or delta >= 32768 then
			return;		-- the same or an older state
		end;
	end;
	train.doorMirror = { seq = data.seq, segment = data.segment, distance = data.distance, cars = data.cars,
						 receivedAt = MP_Net.now() };
	MP_Doors.stats.received = MP_Doors.stats.received + 1;
end;

--- Which end of our composition the driver counted from: the one nearest to its point.
local function frameOf(composition, mirror)
	local target = location(mirror.segment, mirror.distance);
	if target == nil then
		return 1;
	end;
	local fs, fd, rs, rd = ends(composition);
	local a, b = location(fs, fd), location(rs, rd);
	if a ~= nil and b ~= nil and Vector3.distanceTo(b, target) < Vector3.distanceTo(a, target) then
		return -1;
	end;
	return 1;
end;

--- The frame of the driver's cars on a puppet (1: counted from our front, -1: from our
--- rear), or nil while it cannot be told. Found from the newest door state while the
--- train has not moved far since (else its end may have passed ours), then kept for the
--- puppet as long as the same player drives: both compositions keep their ends.
function MP_Doors.frameFor(controller, train)
	local mirror = train ~= nil and train.doorMirror or nil;
	if controller.mpFrame ~= nil and controller.mpFrameDriver == train.driverId then
		return controller.mpFrame;
	end;
	if mirror == nil then
		return nil;
	end;
	local composition = controller.trainComposition;
	local fs, fd, rs, rd = ends(composition);
	local a, b = location(fs, fd), location(rs, rd);
	local length = (a ~= nil and b ~= nil) and Vector3.distanceTo(a, b) or 0;
	local moved = math.abs(train.speed or 0) * (MP_Net.now() - (mirror.receivedAt or 0) + 0.3);
	if moved > 0.4 * length then
		return nil;		-- too far since: ask again with a newer state
	end;
	controller.mpFrame			= frameOf(composition, mirror);
	controller.mpFrameDriver	= train.driverId;
	return controller.mpFrame;
end;

--- Applies a received state to a puppet (MP_PuppetController). Returns whether any side
--- is unlocked or any door open.
function MP_Doors.apply(controller, mirror)
	local composition = controller.trainComposition;
	local applied = controller.doorsApplied;
	if applied == nil then
		applied = setmetatable({}, { __mode = "k" });		-- door -> the bit last applied
		controller.doorsApplied = applied;
	end;
	local stats = MP_Doors.stats;
	local any = false;
	for i, car in ipairs(MP_Doors.layout(composition, frameOf(composition, mirror))) do
		local m, dm = mirror.cars[i], car.doorManager;
		if m ~= nil and dm ~= nil then
			local orientation = car.vehicle:getOrientation() or 1;
			for _, side in ipairs({ LEFT, RIGHT }) do
				-- the side: unlocked or locked as on the driver's train
				local localSide = side * car.o;
				local want = hasBit(m.unlocked, sideBit(side));
				local is = (dm.doorsUnlocked ~= nil and dm.doorsUnlocked[localSide])
					or (dm.doorsToUnlock ~= nil and dm.doorsToUnlock[localSide]) or false;
				if want and not is then
					dm:unlockDoors(localSide * orientation);		-- DoorManager sides are the composition's
					stats.unlocked = stats.unlocked + 1;
				elseif is and not want then
					dm:lockDoors(localSide * orientation);
					stats.locked = stats.locked + 1;
				end;
				any = any or want;
				-- the doors: opened or closed when the driver's changed
				local mask = side == LEFT and m.left or m.right;
				for k, entry in ipairs(car.sides[side]) do
					if k > MP_Doors.MAX_DOORS then
						break;
					end;
					local open = hasBit(mask, k);
					any = any or open;
					local waiting, refused = false, false;
					if entry.door.mpAsked ~= nil then		-- the player here just opened or closed it
						waiting, refused = MP_Use.isWaiting(entry.door, open and 1 or 0);
					end;
					if refused then
						applied[entry.door] = nil;
					end;
					if waiting then
						-- the driver's game hasn't answered yet
					elseif open then
						-- by the door itself, not by what was applied last: it may have been shut
						-- here since (by the server's AI before this driver, or by itself)
						if not doorWantsOpen(entry.door) then
							entry.door:openDoor(true);
							if doorWantsOpen(entry.door) then		-- else not unlocked yet: again next time
								stats.opened = stats.opened + 1;
							end;
						elseif applied[entry.door] ~= true then
							entry.door:openDoor(true);		-- a passenger opened it: it stays open now
						end;
						applied[entry.door] = doorWantsOpen(entry.door) or nil;
					elseif applied[entry.door] ~= false then
						if doorWantsOpen(entry.door) then
							entry.door:closeDoor();
							stats.closed = stats.closed + 1;
						end;
						applied[entry.door] = false;
					end;
				end;
			end;
		end;
	end;
	return any;
end;

function MP_Doors.getStatusText()
	local s = MP_Doors.stats;
	return string.format("doors: sent %d, received %d, unlocked %d, locked %d, opened %d, closed %d",
		s.sent, s.received, s.unlocked, s.locked, s.opened, s.closed);
end;
