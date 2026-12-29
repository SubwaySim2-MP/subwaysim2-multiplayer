--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Avatars.lua
--
-- Every player sees the other players as characters in the world.
--
-- The own player: every SEND_INTERVAL the client looks where its player is and reports it
-- (PLAYER_AVATAR, unreliable): at once when it moved or turned, else every IDLE_INTERVAL.
-- States:
--   0 none		no place: loading, not in the multiplayer world, in a train no one else knows
--   1 on foot	world position of the feet and heading
--   2 riding	standing or walking in a car of a server train (also the own one): the train,
--				the car and the place in the car, so the avatar rides along without jitter
--   3 in a cab	in a cab of a server train: the train, the car and the cab's place
--   4 seated	on a seat of a car (MP_Seats): as riding, the place is the seat's
-- The world position goes along in every state: the server passes a report on only to
-- players near it (AVATAR_RANGE in mp-server/src/avatars.rs).
--
-- Cars are counted as in MP_Doors: from the end at segment/distance (the sender's
-- composition front); the receiver takes its own end nearest to that point. A place in a
-- car is given facing away from that end: x along the car, y to the side, z up, yaw. Both
-- clients find which way a car body faces that end by itself (the body's forward vector
-- against the direction to that end), so a car the other way round in a puppet still
-- gets the avatar on the right seat row.
--
-- The others: each report is kept with the time it came in; the avatar is shown
-- INTERP_DELAY behind, between the two reports around that time (in the world on foot,
-- in the car riding). A new place far away (teleport), another train, car or state:
-- snapped. Without reports for TIMEOUT the avatar is hidden; it is removed when the
-- player is no longer in the player list.
-- The figure is the game's career-mode companion (SSB_Companion: a MetaHuman that the
-- game's own code spawns, turns and animates) with the player's character, attached to the
-- car body while riding (as seated passengers are). In a cab the figure is hidden: the
-- cab's own driver figure shows the player's character instead (BaseCab.createDriverActor). It is
-- seen in the cab the player sits in, whether that one is in use or not, and in no other cab of a
-- train a player drives: the game itself puts a figure into the cab in use.
--
-- The character is the player's career persona (SSB_BaseScenario sets it from the career
-- profile), sent once per connection (PLAYER_LOOK, reliable); the server gives it to
-- players who join later.
--
-- Name tags: the mod's widget WBP_MP_NameTag (a full-screen CanvasPanel "Root" with a
-- Border "Tag" holding a TextBlock "Name"; LuaClassName SWS2_Multiplayer.MP_NameTag), one
-- per avatar within NAME_RANGE; "Tag" is placed on the screen
-- above the head (Widget.projectLocation, as the game's objective marker). Without the
-- widget (loose Lua without the mod's pak) there are no tags; everything else works.
--
--
-- Author:	divadsn
-- Date:	20/12/2026
--
--

MP_Avatars = MP_Avatars or {};

MP_Avatars.SEND_INTERVAL	= 0.1;		-- s between looks at the own player (10 Hz while moving)
MP_Avatars.IDLE_INTERVAL	= 1.0;		-- s: sent at least this often
MP_Avatars.MOVE_STEP		= 0.03;		-- m: a smaller move is no move
MP_Avatars.TURN_STEP		= 2;		-- degrees: a smaller turn is no turn
MP_Avatars.INTERP_DELAY		= 0.15;		-- s the others are shown behind
MP_Avatars.MAX_GAP			= 0.3;		-- s: a report after a longer pause starts from the last place
MP_Avatars.SNAP_DISTANCE	= 10;		-- m: a longer jump is a teleport
MP_Avatars.MAX_EXTRAPOLATE	= 0.25;		-- s a pose may run ahead of the newest report
MP_Avatars.TIMEOUT			= 3.0;		-- s without reports: hidden
MP_Avatars.MAX_SAMPLES		= 8;
MP_Avatars.NAME_RANGE		= 60;		-- m: name tags of avatars this close
MP_Avatars.HEAD_HEIGHT		= 2.05;		-- m above the feet: where the tag is
MP_Avatars.SEATED_HEAD_HEIGHT = 1.55;	-- m: the same for a seated player
MP_Avatars.SEARCH_DISTANCE	= 40;		-- m: cars further from the player are not checked
MP_Avatars.FEET_BELOW_LOCATION = 0.87;	-- m: the player's location above its feet (measured in game)

-- the inside of a car (body coordinates, m), a little more than the game's own check
-- (TaskRideAsPassenger.isPlayerInTrain), so the doorways count as inside
MP_Avatars.CAR_HALF_WIDTH	= 1.8;
MP_Avatars.CAR_END_MARGIN	= 0.3;
MP_Avatars.CAR_Z_MIN		= -1.0;
MP_Avatars.CAR_Z_MAX		= 4.0;

MP_Avatars.STATE_NONE	= 0;
MP_Avatars.STATE_FOOT	= 1;
MP_Avatars.STATE_RIDING	= 2;
MP_Avatars.STATE_CAB	= 3;
MP_Avatars.STATE_SEATED	= 4;

MP_Avatars.NAME_TAG_BLUEPRINT = "/SWS2_Multiplayer/UI/WBP_MP_NameTag.WBP_MP_NameTag";

MP_Avatars.remotes	= MP_Avatars.remotes or {};		-- playerId -> remote avatar
MP_Avatars.looks	= MP_Avatars.looks or {};		-- playerId -> character content name
MP_Avatars.stats	= MP_Avatars.stats or { sent = 0, received = 0, spawned = 0, removed = 0, snapped = 0, failed = 0 };

local STATE_NONE, STATE_FOOT, STATE_RIDING, STATE_CAB, STATE_SEATED = 0, 1, 2, 3, 4;

--- States with a place in a car, not in the world.
local IN_CAR = { [STATE_RIDING] = true, [STATE_CAB] = true, [STATE_SEATED] = true };

local function now()
	return MP_Net.now();
end;

local function log(text, ...)
	MP_Net.log("[Avatars] " .. text, ...);
end;

local function myPlayerId()
	return MP_Session.server ~= nil and MP_Session.server.playerId or nil;
end;

--- Degrees in -180..180.
local function wrapYaw(a)
	return (a + 180) % 360 - 180;
end;

local function lerp(a, b, t)
	return a + (b - a) * t;
end;

local function lerpYaw(a, b, t)
	return a + wrapYaw(b - a) * t;
end;

local function vec(x, y, z)
	return Vector3:new(x, y, z);
end;

local function dist3(a, b)
	local dx, dy, dz = a.x - b.x, a.y - b.y, a.z - b.z;
	return math.sqrt(dx * dx + dy * dy + dz * dz);
end;

local function trackLocation(segment, distance)
	if segment == nil or segment == 0 then
		return nil;
	end;
	local ok, loc = pcall(RailwaySystem.getLocation, segment, distance);
	return ok and loc or nil;
end;

local function hasBody(vehicle)
	return vehicle ~= nil and not vehicle.isVirtual and vehicle.vehicleBody ~= nil;
end;

---------------------------------------------------------------------------------------
-- cars: counting, and places in them

--- The end of a composition the cars are counted from: 1 its front, -1 its rear, the one
--- nearest to segment/distance (none given: the front). Also that end's location.
function MP_Avatars.frameEnd(composition, segment, distance)
	local fs, fd = composition:getTrainFront(true, true);
	local rs, rd = composition:getTrainRear(true, true);
	local a, b = trackLocation(fs, fd), trackLocation(rs, rd);
	local target = trackLocation(segment, distance);
	if target ~= nil and a ~= nil and b ~= nil and dist3(b, target) < dist3(a, target) then
		return -1, b;
	end;
	return 1, a;
end;

--- The vehicles counted from end f (1 front, -1 rear).
function MP_Avatars.carsFrom(composition, f)
	local vehicles = composition:getVehicles();
	local cars = {};
	for i = 1, #vehicles do
		cars[i] = vehicles[f > 0 and i or #vehicles + 1 - i];
	end;
	return cars;
end;

--- 1 when the car body faces the end at endLoc, else -1.
function MP_Avatars.facing(body, endLoc)
	if endLoc == nil then
		return 1;
	end;
	local forward = Actor.getForwardVector(body);
	local at = Actor.getLocation(body);
	local d = (endLoc.x - at.x) * forward.x + (endLoc.y - at.y) * forward.y + (endLoc.z - at.z) * forward.z;
	return d >= 0 and 1 or -1;
end;

--- A world place in the body's frame: x, y, z, yaw (body coordinates, turned by s).
function MP_Avatars.toCar(body, s, loc, yaw)
	local at = Actor.getLocation(body);
	local rotation = Actor.getRotation(body);
	local rel = Rotator.inverseTransformVector(rotation, vec(loc.x - at.x, loc.y - at.y, loc.z - at.z));
	return rel.x * s, rel.y * s, rel.z, wrapYaw((yaw or 0) - rotation.z + (s < 0 and 180 or 0));
end;

--- Back: body-relative location and yaw (for an attached actor) and the world place.
function MP_Avatars.fromCar(body, s, x, y, z, yaw)
	local rel = vec(x * s, y * s, z);
	local relYaw = wrapYaw(yaw + (s < 0 and 180 or 0));
	local at = Actor.getLocation(body);
	local rotation = Actor.getRotation(body);
	local offset = Rotator.transformVector(rotation, rel);
	return rel, relYaw, vec(at.x + offset.x, at.y + offset.y, at.z + offset.z), wrapYaw(relYaw + rotation.z);
end;

--- Whether a place in body coordinates (not turned) is inside the car.
local function isInside(vehicle, x, y, z)
	local half = (vehicle:getLength() or 20) * 0.5 + MP_Avatars.CAR_END_MARGIN;
	return math.abs(x) <= half and math.abs(y) <= MP_Avatars.CAR_HALF_WIDTH
		and z >= MP_Avatars.CAR_Z_MIN and z <= MP_Avatars.CAR_Z_MAX;
end;

--- The car of a server train a world place is in: trainId, car number, vehicle, composition.
function MP_Avatars.findCar(loc)
	for trainId, puppet in pairs(MP_Puppets.puppets) do
		local composition = puppet.composition;
		if composition ~= nil and not composition.killPending and not composition.isVirtual then
			local cars = MP_Avatars.carsFrom(composition, 1);
			for i, vehicle in ipairs(cars) do
				if hasBody(vehicle) then
					local body = vehicle.vehicleBody;
					local at = Actor.getLocation(body);
					if dist3(at, loc) <= MP_Avatars.SEARCH_DISTANCE then
						local x, y, z = MP_Avatars.toCar(body, 1, loc, 0);
						if isInside(vehicle, x, y, z) then
							return trainId, i, vehicle, composition;
						end;
					end;
				end;
			end;
		end;
	end;
	return nil;
end;

---------------------------------------------------------------------------------------
-- the own player

--- The feet of the player character: the floor straight below it. The character's location
--- is the middle of its capsule (FEET_BELOW_LOCATION above the floor). Not the game's
--- SSB_Companion.getPlayerFeet: its getCurrentFloor z was 0.77 m above the floor in game.
local function playerFeet(character)
	local loc = character:getLocation();
	local ok, isHit, hit = pcall(Interactable.checkForCollision, loc, vec(loc.x, loc.y, loc.z - 3), 0, { character });
	if ok and isHit and hit ~= nil and hit.z ~= nil and hit.z <= loc.z then
		return vec(loc.x, loc.y, hit.z);
	end;
	return vec(loc.x, loc.y, loc.z - MP_Avatars.FEET_BELOW_LOCATION);
end;

local function playerYaw(character)
	local ok, rotation = pcall(character.getRotation, character);
	return ok and rotation ~= nil and wrapYaw(rotation.z or 0) or 0;
end;

MP_Avatars.playerFeet, MP_Avatars.playerYaw = playerFeet, playerYaw;		-- also for MP_Seats

--- Where the own player is now: a PLAYER_AVATAR table without seq and speed.
function MP_Avatars.capture()
	local scenario = g_scenario;
	if not MP_Puppets.isActive() or scenario == nil or scenario.playerCharacter == nil then
		return { state = STATE_NONE };
	end;

	local cab = scenario:getLocalPlayerCab();
	if cab ~= nil then
		local vehicle = cab:getVehicle();
		local composition = vehicle ~= nil and vehicle:getTrainComposition() or nil;
		local trainId = composition ~= nil and composition.mpTrainId or nil;
		if trainId == nil or not hasBody(vehicle) then
			return { state = STATE_NONE };
		end;
		local f, endLoc = MP_Avatars.frameEnd(composition);
		local carIndex = 1;
		for i, v in ipairs(MP_Avatars.carsFrom(composition, f)) do
			if v == vehicle then
				carIndex = i;
			end;
		end;
		local loc = cab:getTransform().location;
		local s = MP_Avatars.facing(vehicle.vehicleBody, endLoc);
		local lx, ly, lz, lyaw = MP_Avatars.toCar(vehicle.vehicleBody, s, loc, 0);
		local seg, dis = composition:getTrainFront(true, true);
		return { state = STATE_CAB, x = loc.x, y = loc.y, z = loc.z, yaw = 0,
			trainId = trainId, car = carIndex, segment = seg, distance = dis, lx = lx, ly = ly, lz = lz, lyaw = lyaw };
	end;

	local seated = MP_Seats ~= nil and MP_Seats.report() or nil;
	if seated ~= nil then
		return seated;
	end;

	local character = scenario.playerCharacter;
	local feet = playerFeet(character);
	local yaw = playerYaw(character);
	local report = { state = STATE_FOOT, x = feet.x, y = feet.y, z = feet.z, yaw = yaw };

	local trainId, carIndex, vehicle, composition = MP_Avatars.findCar(feet);
	if trainId ~= nil then
		local _, endLoc = MP_Avatars.frameEnd(composition);		-- the front: counted as findCar did
		local s = MP_Avatars.facing(vehicle.vehicleBody, endLoc);
		report.state = STATE_RIDING;
		report.trainId, report.car = trainId, carIndex;
		report.segment, report.distance = composition:getTrainFront(true, true);
		report.lx, report.ly, report.lz, report.lyaw = MP_Avatars.toCar(vehicle.vehicleBody, s, feet, yaw);
	end;
	return report;
end;

--- The key of the reference a report's place is given in: places in different references
--- cannot be compared or blended.
local function frameKey(r)
	if IN_CAR[r.state] then
		return r.state .. ":" .. tostring(r.trainId) .. ":" .. tostring(r.car);
	end;
	return tostring(r.state);
end;

--- The place of a report in its reference (car or world).
local function placeOf(r)
	if IN_CAR[r.state] then
		return { x = r.lx or 0, y = r.ly or 0, z = r.lz or 0 }, r.lyaw or 0;
	end;
	return { x = r.x or 0, y = r.y or 0, z = r.z or 0 }, r.yaw or 0;
end;

--- Fills seq and speed and decides whether to send now. Returns the report or nil.
function MP_Avatars:prepareReport(report, time)
	local last = self.lastSent;
	local place, yaw = placeOf(report);
	local key = frameKey(report);
	local due = last == nil or time - last.time >= self.IDLE_INTERVAL - 1e-6;
	local speed = 0;
	if last ~= nil and last.key == key then
		local moved = dist3(place, last.place);
		local dt = time - last.time;
		if dt > 0 and dt < self.MAX_GAP + 0.05 then
			speed = math.sqrt((place.x - last.place.x) ^ 2 + (place.y - last.place.y) ^ 2) / dt;
		end;
		if moved >= self.MOVE_STEP or math.abs(wrapYaw(yaw - last.yaw)) >= self.TURN_STEP then
			due = true;
		end;
		if speed < 0.05 and (last.speed or 0) > 0 then
			due = true;		-- stopped: the others should stop walking at once
		end;
	else
		due = true;
	end;
	if not due then
		return nil;
	end;
	self.seq = ((self.seq or 0) + 1) % 65536;
	report.seq = self.seq;
	report.speed = speed;
	self.lastSent = { time = time, key = key, place = place, yaw = yaw, speed = speed };
	return report;
end;

function MP_Avatars:sendOwn(connection)
	local ok, report = pcall(self.capture);
	if not ok then
		if not self.captureWarned then
			self.captureWarned = true;
			log("Cannot tell where the player is: %s", tostring(report));
		end;
		report = { state = STATE_NONE };
	end;
	report = self:prepareReport(report, now());
	if report ~= nil then
		MP_Net:send(connection, MP_Msg.PLAYER_AVATAR, report);
		self.stats.sent = self.stats.sent + 1;
	end;
end;

--- The own character's content name (career persona), or nil.
function MP_Avatars.ownCharacter()
	local scenario = g_scenario;
	local player = scenario ~= nil and scenario.player or nil;
	local data = player ~= nil and player.characterData or nil;
	return data ~= nil and data.contentName or nil;
end;

--- Sends the own character once per connection (and again when it changes).
function MP_Avatars:sendLook(connection)
	local character = self.ownCharacter();
	if character == nil then
		return;
	end;
	local key = tostring(connection) .. "|" .. tostring(myPlayerId()) .. "|" .. character;
	if self.lookSent == key then
		return;
	end;
	self.lookSent = key;
	MP_Net:sendReliable(connection, MP_Msg.PLAYER_LOOK, { playerId = 0, character = character });
end;

---------------------------------------------------------------------------------------
-- receiving

--- AVATARS from the server.
function MP_Avatars:receive(data)
	local me = myPlayerId();
	local time = now();
	for _, a in ipairs(data.avatars or {}) do
		if a.id ~= me then
			self:addSample(a.id, a, time);
		end;
	end;
end;

--- PLAYER_LOOK from the server.
function MP_Avatars:receiveLook(data)
	if data.playerId ~= nil and data.playerId ~= 0 and data.playerId ~= myPlayerId() then
		self.looks[data.playerId] = data.character;
	end;
end;

--- Keeps a report of a player. Reports in another reference, or far from the last one,
--- start over (snap).
function MP_Avatars:addSample(id, r, time)
	local remote = self.remotes[id];
	if remote == nil then
		remote = { id = id, samples = {} };
		self.remotes[id] = remote;
	end;
	if remote.seq ~= nil then
		local delta = (r.seq - remote.seq) % 65536;
		if delta == 0 or delta >= 32768 then
			return;		-- older (reordered) or the same
		end;
	end;
	remote.seq = r.seq;
	remote.lastRecv = time;
	self.stats.received = self.stats.received + 1;

	local place, yaw = placeOf(r);
	local sample = { time = time, state = r.state, key = frameKey(r), place = place, yaw = yaw, speed = r.speed or 0,
		world = { x = r.x or 0, y = r.y or 0, z = r.z or 0 }, worldYaw = r.yaw or 0,
		trainId = r.trainId, car = r.car, segment = r.segment, distance = r.distance };

	local samples = remote.samples;
	local last = samples[#samples];
	if last ~= nil and (last.key ~= sample.key or dist3(last.place, place) > self.SNAP_DISTANCE) then
		samples = {};
		remote.samples = samples;
		remote.snapped = true;
		self.stats.snapped = self.stats.snapped + 1;
	elseif last ~= nil and time - last.time > self.MAX_GAP then
		-- after a pause (standing still: 1 Hz) the move starts now, not at the last report
		local hold = {};
		for k, v in pairs(last) do
			hold[k] = v;
		end;
		hold.time = time - self.SEND_INTERVAL;
		table.insert(samples, hold);
	end;
	table.insert(samples, sample);
	while #samples > self.MAX_SAMPLES do
		table.remove(samples, 1);
	end;
end;

--- The pose of a remote at `time`: a sample-like table with the blended place, or nil.
function MP_Avatars.poseAt(remote, time)
	local samples = remote.samples;
	local n = #samples;
	if n == 0 then
		return nil;
	end;
	local t = time - MP_Avatars.INTERP_DELAY;
	local a, b = nil, nil;
	if t <= samples[1].time then
		a, b = samples[1], samples[1];
	else
		for i = n, 1, -1 do
			if samples[i].time <= t then
				a, b = samples[i], samples[i + 1] or samples[i];
				break;
			end;
		end;
	end;
	if a == b and n >= 2 and a == samples[n] then
		-- behind the newest report: run on with the last movement, a little
		local p = samples[n - 1];
		local span = a.time - p.time;
		local ahead = math.min(t - a.time, MP_Avatars.MAX_EXTRAPOLATE);
		if span > 0 and ahead > 0 and a.speed > 0.05 then
			local k = ahead / span;
			return { state = a.state, key = a.key, speed = a.speed, sample = a,
				place = { x = a.place.x + (a.place.x - p.place.x) * k, y = a.place.y + (a.place.y - p.place.y) * k,
					z = a.place.z + (a.place.z - p.place.z) * k },
				yaw = a.yaw };
		end;
	end;
	local k = 0;
	if b.time > a.time then
		k = math.max(0, math.min(1, (t - a.time) / (b.time - a.time)));
	end;
	return { state = b.state, key = b.key, speed = lerp(a.speed, b.speed, k), sample = b,
		place = { x = lerp(a.place.x, b.place.x, k), y = lerp(a.place.y, b.place.y, k), z = lerp(a.place.z, b.place.z, k) },
		yaw = lerpYaw(a.yaw, b.yaw, k) };
end;

---------------------------------------------------------------------------------------
-- the figures

--- The character a player appears as: its look, else the first driver character.
function MP_Avatars.characterFor(id)
	local look = MP_Avatars.looks[id];
	if look ~= nil and look ~= "" and g_contentManager:getDataTable("character", "", look) ~= nil then
		return look;
	end;
	if MP_Avatars.defaultCharacter == nil then
		local names = {};
		for _, c in ipairs(g_contentManager:getDataTables("character") or {}) do
			if c.isDriver and c.contentName ~= nil then
				table.insert(names, c.contentName);
			end;
		end;
		table.sort(names);
		MP_Avatars.defaultCharacter = names[1] or false;
	end;
	return MP_Avatars.defaultCharacter or nil;
end;

local function actorValid(actor)
	return actor ~= nil and not actor.killPending and Object.isValid(actor.id);
end;

local function setHidden(remote, hidden)
	if remote.hidden == hidden or not actorValid(remote.actor) then
		remote.hidden = hidden;
		return;
	end;
	remote.hidden = hidden;
	Actor.setHiddenInGame(remote.actor, hidden);
end;

local function detach(remote)
	if remote.body ~= nil and actorValid(remote.actor) then
		pcall(Actor.detachFromActor, remote.actor);
	end;
	remote.body, remote.bodyFacing = nil, nil;
end;

function MP_Avatars:despawn(remote)
	detach(remote);
	if actorValid(remote.actor) then
		pcall(remote.actor.remove, remote.actor);
	end;
	remote.actor, remote.character, remote.anim, remote.hidden = nil, nil, nil, nil;
	self:removeTag(remote);
end;

function MP_Avatars:spawn(remote, location, yaw)
	local character = self.characterFor(remote.id);
	if character == nil or SSB_Companion == nil or SSB_Companion.spawn == nil then
		return false;
	end;
	if (remote.retryAt or 0) > now() then
		return false;
	end;
	local rad = math.rad(yaw or 0);
	local ok, actor = pcall(SSB_Companion.spawn, character, location, vec(math.cos(rad), math.sin(rad), 0));
	if not ok or actor == nil then
		remote.retryAt = now() + 5;
		self.stats.failed = self.stats.failed + 1;
		log("Cannot spawn the avatar of player %d (%s): %s", remote.id, tostring(character), tostring(actor));
		return false;
	end;
	actor.locationOverride = true;		-- NPCAgent: we place it
	actor.mpPlayerId = remote.id;
	remote.actor, remote.character, remote.hidden, remote.anim = actor, character, false, nil;
	self.stats.spawned = self.stats.spawned + 1;
	return true;
end;

--- Walk or stand by speed; the play rate follows the speed.
function MP_Avatars.animationFor(speed)
	if speed < 0.25 then
		return ENPC_Animation.IDLE, 1;
	elseif speed < 2.2 then
		return ENPC_Animation.WALKING, math.max(0.6, math.min(1.6, speed / 1.2));
	elseif speed < 4 then
		return ENPC_Animation.FAST_WALKING, math.max(0.8, math.min(1.6, speed / 1.8));
	end;
	return ENPC_Animation.RUNNING, math.max(0.8, math.min(1.5, speed / 3.5));
end;

local function animate(remote, speed, isSeated)
	local anim, rate = ENPC_Animation.SITTING, 1;
	if not isSeated then
		anim, rate = MP_Avatars.animationFor(speed);
	end;
	rate = math.floor(rate * 10 + 0.5) / 10;
	if remote.anim == anim and math.abs((remote.animRate or 0) - rate) < 0.15 then
		return;
	end;
	remote.anim, remote.animRate = anim, rate;
	local actor = remote.actor;
	actor.speedCoeff = rate / ((NPCAgent.movementConfigs[anim] or {}).animationSpeedCoeff or 1);
	pcall(actor.setAnimation, actor, anim);
end;

--- The car a pose is in on this client: vehicle, body facing (s) or nil.
function MP_Avatars.locateCar(sample)
	local puppet = sample.trainId ~= nil and MP_Puppets.puppets[sample.trainId] or nil;
	local composition = puppet ~= nil and puppet.composition or nil;
	if composition == nil or composition.killPending or composition.isVirtual then
		return nil;
	end;
	local f, endLoc = MP_Avatars.frameEnd(composition, sample.segment, sample.distance);
	local vehicle = MP_Avatars.carsFrom(composition, f)[sample.car or 0];
	if not hasBody(vehicle) then
		return nil;
	end;
	return vehicle, MP_Avatars.facing(vehicle.vehicleBody, endLoc);
end;

--- The cab of a car nearest to a place in it.
local function nearestCab(vehicle, loc)
	local best, bestDistance = nil, nil;
	for _, cab in ipairs(vehicle.cabs or {}) do
		local ok, transform = pcall(cab.getTransform, cab);
		if ok and transform ~= nil then
			local d = dist3(transform.location, loc);
			if bestDistance == nil or d < bestDistance then
				best, bestDistance = cab, d;
			end;
		end;
	end;
	return best;
end;

--- Is a driver to be seen in this cab? true: a remote player sits in it; false: not in a train
--- another player drives (MP_PuppetController.mirrorCab); nil: as the game has it.
function MP_Avatars.showsDriver(cab)
	if cab.mpDriverCharacter ~= nil then
		return true;
	end;
	local vehicle = cab:getVehicle();
	local composition = vehicle ~= nil and vehicle:getTrainComposition() or nil;
	local controller = composition ~= nil and composition.aiController or nil;
	if controller ~= nil and controller.hidesDriver then
		return false;
	end;
	return nil;
end;

--- The remote player has left the cab: their figure goes with them.
local function freeCab(cab)
	cab.mpDriverCharacter = nil;
	if cab.currentUser == nil then
		pcall(function()
			cab:despawnDriverActor();
			cab:updateCharacterVisibility();		-- the game's own driver, if one is to be seen there
		end);
	end;
end;

--- A remote player sits in a cab here: its driver figure shows that player's character.
local function useCab(remote, cab)
	if remote.cab ~= nil and remote.cab ~= cab then
		freeCab(remote.cab);
	end;
	remote.cab = cab;
	if cab == nil then
		return;
	end;
	local data = g_contentManager:getDataTable("character", "", MP_Avatars.characterFor(remote.id) or "");
	if data ~= nil and cab.mpDriverCharacter ~= data then
		cab.mpDriverCharacter = data;
		pcall(cab.updateCharacterVisibility, cab);
	end;
end;

--- A remote player sits on a seat of a car here (vehicle nil: on none).
local function useSeat(remote, vehicle, loc)
	if MP_Seats == nil then
		return;
	end;
	if vehicle ~= nil then
		MP_Seats.holdRemote(remote, vehicle, loc);
	else
		MP_Seats.releaseRemote(remote);
	end;
end;

--- The remote player is not shown in a car: its cab and its seat are free again.
local function leaveCar(remote)
	useCab(remote, nil);
	useSeat(remote, nil);
end;

--- Places a remote's figure for this frame. Returns the head's world location (tag) or nil.
function MP_Avatars:render(remote, time)
	if remote.lastRecv == nil or time - remote.lastRecv > self.TIMEOUT then
		setHidden(remote, true);
		leaveCar(remote);
		return nil;
	end;
	local pose = self.poseAt(remote, time);
	if pose == nil or pose.state == STATE_NONE then
		setHidden(remote, true);
		leaveCar(remote);
		return nil;
	end;

	local sample = pose.sample;
	local vehicle, s = nil, nil;
	if IN_CAR[pose.state] then
		vehicle, s = self.locateCar(sample);
		if vehicle == nil then
			setHidden(remote, true);	-- the train is not here (yet), or far away
			leaveCar(remote);
			return nil;
		end;
	end;

	if pose.state == STATE_CAB then
		local body = vehicle.vehicleBody;
		local _, _, world = self.fromCar(body, s, pose.place.x, pose.place.y, pose.place.z, 0);
		local cab = nearestCab(vehicle, world);
		useCab(remote, cab);
		useSeat(remote, nil);
		setHidden(remote, true);
		local driver = cab ~= nil and cab.driverActor or nil;
		if driver ~= nil and Object.isValid(driver.id) then
			local at = Actor.getLocation(driver);
			return vec(at.x, at.y, at.z + 1.3);
		end;
		return vec(world.x, world.y, world.z + 1.5);
	end;
	useCab(remote, nil);

	local isSeated = pose.state == STATE_SEATED;
	local worldLoc, worldYaw;
	if vehicle ~= nil then
		local body = vehicle.vehicleBody;
		local rel, relYaw;
		rel, relYaw, worldLoc, worldYaw = self.fromCar(body, s, pose.place.x, pose.place.y, pose.place.z, pose.yaw);
		useSeat(remote, isSeated and vehicle or nil, worldLoc);
		if not actorValid(remote.actor) and not self:spawn(remote, worldLoc, worldYaw) then
			return nil;
		end;
		if remote.body ~= body or remote.bodyFacing ~= s then
			detach(remote);
			local root = Actor.getRootComponent(body);
			if root == nil or not pcall(Actor.attachToComponent, remote.actor, root) then
				return nil;
			end;
			remote.body, remote.bodyFacing = body, s;
		end;
		Actor.setRelativeLocation(remote.actor, rel);
		Actor.setRelativeRotation(remote.actor, vec(0, 0, relYaw));
	else
		useSeat(remote, nil);
		worldLoc = vec(pose.place.x, pose.place.y, pose.place.z);
		worldYaw = pose.yaw;
		if not actorValid(remote.actor) and not self:spawn(remote, worldLoc, worldYaw) then
			return nil;
		end;
		if remote.body ~= nil then
			detach(remote);
		end;
		Actor.setLocation(remote.actor, worldLoc);
		Actor.setRotation(remote.actor, vec(0, 0, worldYaw));
		remote.actor.location = worldLoc;		-- NPCAgent keeps its own copy
	end;

	if remote.character ~= self.characterFor(remote.id) then
		self:despawn(remote);		-- the look came later: next frame with the right one
		return nil;
	end;
	setHidden(remote, false);
	animate(remote, pose.speed, isSeated);
	return vec(worldLoc.x, worldLoc.y, worldLoc.z + (isSeated and self.SEATED_HEAD_HEIGHT or self.HEAD_HEIGHT));
end;

function MP_Avatars:remove(id)
	local remote = self.remotes[id];
	if remote == nil then
		return;
	end;
	leaveCar(remote);
	self:despawn(remote);
	self.remotes[id] = nil;
	self.stats.removed = self.stats.removed + 1;
end;

function MP_Avatars:removeAll()
	for id in pairs(self.remotes) do
		self:remove(id);
	end;
	self.looks = {};
	self.lastSent, self.lookSent = nil, nil;
end;

--- Players no longer in the player list are gone.
function MP_Avatars:prune()
	local listed = {};
	for _, p in ipairs(MP_Session.players or {}) do
		listed[p.id] = true;
	end;
	for id in pairs(self.remotes) do
		if not listed[id] then
			self:remove(id);
		end;
	end;
	for id in pairs(self.looks) do
		if not listed[id] then
			self.looks[id] = nil;
		end;
	end;
end;

---------------------------------------------------------------------------------------
-- name tags

if BaseWidget ~= nil and Class ~= nil then
	MP_NameTag = Class("MP_NameTag", MP_NameTag, BaseWidget);

	function MP_NameTag.getBlueprintFilename()
		return MP_Avatars.NAME_TAG_BLUEPRINT;
	end;

	function MP_NameTag.new(self, id)
		self = MP_NameTag:emptyNew(id);
		self.tbName = Widget.getChild(self.id, "Name");
		-- the widget is a full-screen canvas (a widget in the viewport has no panel slot
		-- to place); the tag in it is placed, by its bottom middle (alignment in the asset)
		self.box = Widget.getChild(self.id, "Tag");
		return self;
	end;

	function MP_NameTag.setName(self, name)
		if self.name ~= name and self.tbName ~= nil then
			self.name = name;
			TextBlock.setText(self.tbName, name);
		end;
	end;
end;

function MP_Avatars:removeTag(remote)
	local tag = remote.tag;
	remote.tag = nil;
	if tag ~= nil and Object.isValid(tag.id) then
		pcall(Object.destroy, tag.id);
	end;
end;

local function showTag(tag, shown)
	if tag.shown ~= shown then
		tag.shown = shown;
		Widget.setVisibility(tag.id, shown and ESlateVisibility.HitTestInvisible or ESlateVisibility.Hidden);
	end;
end;

--- Places a remote's name tag above `head` (nil: none).
function MP_Avatars:updateTag(remote, head)
	local scenario = g_scenario;
	local visible = head ~= nil and g_cameraLocation ~= nil and (scenario == nil or scenario.hudVisibility ~= false);
	local distance = visible and dist3(head, g_cameraLocation) or nil;
	if not visible or distance > self.NAME_RANGE then
		if remote.tag ~= nil then
			showTag(remote.tag, false);
		end;
		return;
	end;
	if remote.tag == nil or not Object.isValid(remote.tag.id) then
		if self.noTags or MP_NameTag == nil then
			return;
		end;
		local ok, tag = pcall(Widget.createWidgetInWorld, self.NAME_TAG_BLUEPRINT, "MP_NameTag_" .. remote.id, 5);
		if not ok or tag == nil or tag.id == nil then
			self.noTags = true;		-- no widget (loose Lua without the pak): no tags
			log("No name tags: widget %s not found (%s)", self.NAME_TAG_BLUEPRINT, tostring(tag));
			return;
		end;
		remote.tag = tag;
		tag.shown = nil;
	end;
	local tag = remote.tag;
	if tag.setName ~= nil then
		tag:setName(MP_Session:getPlayerNameById(remote.id));
	end;
	local ok, screen, inFront = pcall(Widget.projectLocation, head);
	if not ok or screen == nil or inFront == false then
		showTag(tag, false);
		return;
	end;
	local dpi = Widget.getDPIScale() or 1;
	Widget.setDesiredPosition(tag.box or tag.id, Vector2:new(screen.x / dpi, screen.y / dpi));
	Widget.setRenderOpacity(tag.id, math.max(0.35, math.min(1, 1.2 - distance / self.NAME_RANGE)));
	showTag(tag, true);
end;

---------------------------------------------------------------------------------------
-- the cab's driver figure: a remote player's character

local function patchCabDriver()
	if BaseCab == nil or BaseCab.mpOriginalCharacterVisibility ~= nil then
		return;
	end;
	local original = BaseCab.updateCharacterVisibility;
	BaseCab.mpOriginalCharacterVisibility = original;
	BaseCab.updateCharacterVisibility = function(self, isPlayerEntered)
		local want = self.mpDriverCharacter;
		if want ~= nil and self.currentUser == nil and self.driverCharacter ~= nil and self._driverDataTable ~= want then
			local mapName = g_scenario ~= nil and g_scenario.mapName or nil;
			local ok = pcall(function()
				self:despawnDriverActor();
				self:createDriverActor(want, mapName);
			end);
			if ok then
				-- what the original keeps as long as no player uses the cab
				self._driverDataTable, self._driverClothingOverride, self._driverIsRandom = want, mapName, true;
			end;
		end;
		original(self, isPlayerEntered);
		if self.currentUser ~= nil or self.driverActor == nil or not Object.isValid(self.driverActor.id) then
			return;
		end;
		local ok, shown = pcall(MP_Avatars.showsDriver, self);
		if ok and shown ~= nil then
			Actor.setHiddenInGame(self.driverActor, not shown);
			SceneComponent.setVisibility(self.driverCharacter, shown);
		end;
	end;
end;

---------------------------------------------------------------------------------------
-- update

function MP_Avatars:updateNoPause(dt)
	if MP_Session == nil or MP_Session.state ~= "connected" or MP_Session.server == nil then
		if next(self.remotes) ~= nil or self.lastSent ~= nil then
			self:removeAll();
		end;
		return;
	end;
	local connection = MP_Session.server.connection;

	self.sendTimer = (self.sendTimer or 0) - dt;
	if self.sendTimer <= 1e-6 then
		-- on the beat (frames do not divide the interval), but never more than one behind
		self.sendTimer = math.max(self.sendTimer + self.SEND_INTERVAL, 0);
		self:sendOwn(connection);
		self:sendLook(connection);
		self:prune();
	end;

	if not MP_Puppets.isActive() then
		for _, remote in pairs(self.remotes) do
			if remote.actor ~= nil or remote.tag ~= nil then
				self:despawn(remote);		-- the map goes: figures with it
			end;
		end;
		return;
	end;

	local time = now();
	for id, remote in pairs(self.remotes) do
		local ok, head = pcall(self.render, self, remote, time);
		if not ok then
			if not remote.warned then
				remote.warned = true;
				log("Cannot show player %d: %s", id, tostring(head));	-- head is the error here
			end;
			head = nil;
		end;
		local done, err = pcall(self.updateTag, self, remote, ok and head or nil);
		if not done and not self.tagWarned then
			self.tagWarned = true;
			log("Name tag error: %s", tostring(err));
		end;
	end;
end;

function MP_Avatars.getStatusText()
	local s = MP_Avatars.stats;
	local shown = 0;
	for _, remote in pairs(MP_Avatars.remotes) do
		if remote.actor ~= nil and not remote.hidden then
			shown = shown + 1;
		end;
	end;
	return string.format("avatars: %d shown, sent %d, received %d, spawned %d, removed %d, snapped %d, failed %d",
		shown, s.sent, s.received, s.spawned, s.removed, s.snapped, s.failed);
end;

pcall(patchCabDriver);

MP_Gate.addListener(MP_Avatars);
