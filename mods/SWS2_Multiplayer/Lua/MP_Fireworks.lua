--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Fireworks.lua
--
-- New Year's Eve on the server's clock. From 31 December 18:00 rockets go up beside
-- outdoor track near the camera, more and more towards midnight, and die down until 02:00.
--
-- Where and when is calculated from the map and the world time alone, so players at the
-- same place see the same fireworks without the server sending anything. The world is
-- split into cells: each cell with a launch place may fire once per time slot, and fires
-- less often the more cells are around it, so a junction of many lines is no louder than
-- a single one. "Outdoor" is the track's Tunnel channel, as the game's own lighting reads
-- it. Rockets start only on a side of a track with no other track close by: beside the
-- outer tracks, never between the tracks of a station or a depot. A probe downwards puts
-- them on the ground, as the track beside them may be on a bridge.
-- The mod's blueprint ends its rockets itself: it stops launching after 30 s, so that
-- those in the air still burst, and is removed 15 s later (Initial Life Span).
--
-- Turned off with MP_Config.FIREWORKS = false: then it never runs, and its setting is hidden.
--
--
-- Author:	divadsn
-- Date:	30/12/2026
--
--

MP_Fireworks = MP_Fireworks or {};

-- { minutes from midnight, seconds between two fireworks within sight }
MP_Fireworks.SCHEDULE = { { -360, 120 }, { -180, 90 }, { -60, 45 }, { -30, 30 }, { -5, 12 }, { -1, 6 }, { 0, 1 },
	{ 10, 1 }, { 20, 2.5 }, { 30, 6 }, { 45, 15 }, { 60, 30 }, { 90, 60 }, { 120, 120 } };

-- A rocket battery. Actor.spawn returns nil for the game's firework blueprint, which is a
-- plain actor: the mod's own is a LuaActor that carries it as a child actor.
MP_Fireworks.BLUEPRINT	= "/SWS2_Multiplayer/Fireworks/BP_MP_FireworkRocket.BP_MP_FireworkRocket";
MP_Fireworks.LIFE		= 45;		-- s, the blueprint's Initial Life Span: it launches for 30 of them
MP_Fireworks.NEAR		= 30;		-- m from the track
MP_Fireworks.FAR		= 120;
MP_Fireworks.CLEAR		= 25;		-- m kept from the next track beyond
MP_Fireworks.BESIDE		= 30;		-- m along the track that are looked at for other tracks
MP_Fireworks.PROBE_UP		= 2;		-- m above the track where the probe for the ground starts
MP_Fireworks.PROBE_DOWN		= 80;		-- m below the track where it gives up
MP_Fireworks.NO_GROUND		= 10;		-- m below the track then: underground a rocket only rises out

MP_Fireworks.CELL			= 100;		-- m
MP_Fireworks.RANGE			= 600;		-- m around the camera
MP_Fireworks.SLOT			= 2;		-- s of world time
MP_Fireworks.SAMPLE			= 25;		-- m between places on the track
MP_Fireworks.TRACK_SAMPLE	= 10;		-- m between the points other tracks are known by
MP_Fireworks.MOUTH			= 30;		-- m kept away from tunnel mouths
MP_Fireworks.MAX_ALIVE		= 70;
MP_Fireworks.MAX_STEP		= 10;		-- s of world time: after a longer jump nothing is caught up

local function log(fmt, ...)
	MP_Net.log("[Fireworks] " .. fmt, ...);
end;

--- Minutes from the midnight that begins 1 January, nil on any other day than 31.12 / 1.1.
function MP_Fireworks.fromMidnight(day, minute)
	local date = os.date("!*t", day * 86400);
	if date.month == 12 and date.day == 31 then
		return minute - 1440;
	elseif date.month == 1 and date.day == 1 then
		return minute;
	end;
	return nil;
end;

--- Seconds between two fireworks within sight at that time, nil outside the schedule.
function MP_Fireworks.interval(minutes)
	local schedule = MP_Fireworks.SCHEDULE;
	for i = 1, #schedule - 1 do
		local from, to = schedule[i], schedule[i + 1];
		if minutes >= from[1] and minutes < to[1] then
			local part = (minutes - from[1]) / (to[1] - from[1]);
			return 1 / (1 / from[2] + (1 / to[2] - 1 / from[2]) * part);	-- the rate changes evenly
		end;
	end;
	return nil;
end;

local PRIME = 2147483647;

local function mulmod(a, b)		-- exact in doubles for a, b < PRIME
	local low = b % 65536;
	return ((a * ((b - low) / 65536)) % PRIME * 65536 + a * low) % PRIME;
end;

--- A number in [0, 1), the same in every game for the same arguments.
function MP_Fireworks.random(a, b, c, d)
	local h = 2166136;
	for _, v in ipairs({ a, b, c, d, 7919 }) do
		h = (h + v % PRIME) % PRIME;
		h = mulmod(mulmod(h, h), 48271);
		h = (h + 12345) % PRIME;
	end;
	return h / PRIME;
end;

local function isOutdoors(segment, distance)
	return RailwaySystem.getChannelValueInt("Tunnel", segment, distance) == 0;
end;

--- Every track segment once (one of its two directions), sorted: the same list everywhere.
local function trackSegments()
	local worldMin, worldMax = RailwaySystem.getBounds();
	local ids = RailwaySystem.getSegmentIds(Vector2:new(worldMin.x - 1000, worldMin.y - 1000),
		Vector2:new(worldMax.x + 1000, worldMax.y + 1000)) or {};
	local seen, list = {}, {};
	for _, id in ipairs(ids) do
		local reverse = RailwaySystem.flipSegment(id, 0);
		local key = (reverse ~= nil and reverse < id) and reverse or id;
		if not seen[key] then
			seen[key] = true;
			table.insert(list, key);
		end;
	end;
	table.sort(list);
	return list;
end;

local TRACK_BUCKET = 50;		-- m

--- Points of all outdoor track: points[x][y] = { x1, y1, x2, y2, ... } in buckets.
function MP_Fireworks:trackPoints(segments)
	local points = {};
	for _, id in ipairs(segments) do
		local length = RailwaySystem.getSegmentLength(id) or 0;
		local steps = math.ceil(length / self.TRACK_SAMPLE);
		for i = 0, steps do
			local distance = steps > 0 and i * length / steps or 0;
			local at = isOutdoors(id, distance) and RailwaySystem.getLocation(id, distance) or nil;
			if at then
				local x, y = math.floor(at.x / TRACK_BUCKET), math.floor(at.y / TRACK_BUCKET);
				points[x] = points[x] or {};
				points[x][y] = points[x][y] or {};
				local bucket = points[x][y];
				bucket[#bucket + 1] = at.x;
				bucket[#bucket + 1] = at.y;
			end;
		end;
	end;
	return points;
end;

--- How far from the track a rocket may go on each side of a place: nil where another
--- track is too close. The side is that of (-fy, fx) for left.
function MP_Fireworks:room(points, x, y, fx, fy)
	local length = math.sqrt(fx * fx + fy * fy);
	if length == 0 then
		return nil, nil;
	end;
	fx, fy = fx / length, fy / length;
	local widest = self.FAR + self.CLEAR;
	local reach = math.ceil((widest + self.BESIDE) / TRACK_BUCKET);
	local bx, by = math.floor(x / TRACK_BUCKET), math.floor(y / TRACK_BUCKET);
	local left, right = widest, widest;		-- m to the next track on that side
	for i = bx - reach, bx + reach do
		local column = points[i];
		for j = by - reach, by + reach do
			local bucket = column ~= nil and column[j] or nil;
			for k = 1, bucket ~= nil and #bucket or 0, 2 do
				local dx, dy = bucket[k] - x, bucket[k + 1] - y;
				if math.abs(dx * fx + dy * fy) <= self.BESIDE then
					local side = dy * fx - dx * fy;
					if side > 2 then		-- less: the track itself
						left = math.min(left, side);
					elseif side < -2 then
						right = math.min(right, -side);
					end;
				end;
			end;
		end;
	end;
	left, right = math.min(self.FAR, left - self.CLEAR), math.min(self.FAR, right - self.CLEAR);
	return left >= self.NEAR and left or nil, right >= self.NEAR and right or nil;
end;

--- The places beside which fireworks may go off: cells[x][y] = { { x, y, z, fx, fy, left, right } }.
function MP_Fireworks:findPlaces()
	local cells = {};
	local mouth = self.MOUTH;
	local segments = trackSegments();
	local points = self:trackPoints(segments);
	for _, id in ipairs(segments) do
		local length = RailwaySystem.getSegmentLength(id) or 0;
		local steps = math.ceil(length / self.SAMPLE);
		for i = 1, steps do
			local distance = (i - 0.5) * length / steps;
			if isOutdoors(id, distance) and isOutdoors(id, math.max(0, distance - mouth))
					and isOutdoors(id, math.min(length, distance + mouth)) then
				local at, forward = RailwaySystem.getLocation(id, distance);
				if at ~= nil and forward ~= nil then
					local left, right = self:room(points, at.x, at.y, forward.x, forward.y);
					if left ~= nil or right ~= nil then
						local x, y = math.floor(at.x / self.CELL), math.floor(at.y / self.CELL);
						cells[x] = cells[x] or {};
						cells[x][y] = cells[x][y] or {};
						table.insert(cells[x][y], { x = at.x, y = at.y, z = at.z, fx = forward.x, fy = forward.y,
							left = left, right = right });
					end;
				end;
			end;
		end;
	end;
	-- how many cells are in view around each one
	local reach = math.ceil(self.RANGE / self.CELL);
	local within = (self.RANGE / self.CELL) ^ 2;
	for x, column in pairs(cells) do
		for y, places in pairs(column) do
			local around = 0;
			for dx = -reach, reach do
				local other = cells[x + dx];
				for dy = -reach, reach do
					if other ~= nil and other[y + dy] ~= nil and dx * dx + dy * dy <= within then
						around = around + 1;
					end;
				end;
			end;
			places.around = around;
		end;
	end;
	return cells;
end;

--- The height to launch from: the ground (or roof) below, found as the game's camera finds
--- what is in its way. Nothing there (water, scenery not loaded): below the track.
function MP_Fireworks:ground(x, y, height)
	local ok, hit = pcall(World.sweepSphereProbe, Vector3:new(x, y, height + self.PROBE_UP),
		Vector3:new(x, y, height - self.PROBE_DOWN), 0.5);
	if not ok and not self.noProbe then
		self.noProbe = true;
		log("can't probe for the ground: %s", tostring(hit));
	end;
	if ok and hit ~= nil then
		return hit.z;
	end;
	return height - self.NO_GROUND;
end;

function MP_Fireworks:spawn(x, y, slot, places)
	local random = self.random;
	local place = places[1 + math.floor(random(x, y, slot, 3) * #places)];
	local onLeft = place.left ~= nil and (place.right == nil or random(x, y, slot, 5) < 0.5);
	local away = self.NEAR + ((onLeft and place.left or place.right) - self.NEAR) * random(x, y, slot, 4);
	if not onLeft then
		away = -away;
	end;
	local length = math.sqrt(place.fx * place.fx + place.fy * place.fy);
	local atX, atY = place.x - place.fy / length * away, place.y + place.fx / length * away;
	local location = Vector3:new(atX, atY, self:ground(atX, atY, place.z));
	local ok, actor = pcall(Actor.spawn, self.BLUEPRINT, Transform:new(location, Vector3:new(0, 0, 0)));
	if not ok or actor == nil then
		self.cannotSpawn = true;
		log("can't spawn %s (%s), no more fireworks.", self.BLUEPRINT, tostring(actor));
		return;
	end;
	table.insert(self.alive, MP_Net.now() + self.LIFE);
end;

--- Forgets the fireworks that are over: only for the limit, the game removes them.
function MP_Fireworks:forget()
	local now = MP_Net.now();
	for i = #self.alive, 1, -1 do
		if now >= self.alive[i] then
			table.remove(self.alive, i);
		end;
	end;
end;

--- Fires what is due between the two world times (s since 1970) within range of the camera.
function MP_Fireworks:fire(from, to, camera)
	local random, cell, slotLength = self.random, self.CELL, self.SLOT;
	local reach = math.ceil(self.RANGE / cell);
	local cameraX, cameraY = math.floor(camera.x / cell), math.floor(camera.y / cell);
	for slot = math.floor(from / slotLength), math.floor(to / slotLength) do
		-- the chance follows the slot's time, not the frame's: it is the same for everybody
		local day = math.floor(slot * slotLength / 86400);
		local minutes = self.fromMidnight(day, (slot * slotLength - day * 86400) / 60);
		local interval = minutes ~= nil and self.interval(minutes) or nil;
		if interval ~= nil then
			for x = cameraX - reach, cameraX + reach do
				local column = self.cells[x];
				for y = cameraY - reach, cameraY + reach do
					local places = column ~= nil and column[y] or nil;
					if places ~= nil and random(x, y, slot, 0) < slotLength / (interval * places.around) then
						local time = (slot + random(x, y, slot, 1)) * slotLength;
						local dx, dy = (x + 0.5) * cell - camera.x, (y + 0.5) * cell - camera.y;
						if time > from and time <= to and dx * dx + dy * dy <= self.RANGE * self.RANGE
								and #self.alive < self.MAX_ALIVE and not self.cannotSpawn then
							self:spawn(x, y, slot, places);
						end;
					end;
				end;
			end;
		end;
	end;
end;

--- No session (any more): nothing is kept for the next map. Rockets still there end by
--- themselves.
function MP_Fireworks:clear()
	self.last, self.cells, self.cannotSpawn = nil, nil, nil;
	self.noProbe = nil;
	self.alive = {};
end;

function MP_Fireworks:update()
	if MP_Session.state ~= "connected" or not MP_Puppets.isActive() then
		self:clear();
		return;
	end;
	self:forget();
	-- turned off in the settings: nothing new, the ones there end by themselves
	if not MP_Settings.get("MP_showFireworks") then
		self.last = nil;		-- switched on again, nothing is caught up
		return;
	end;

	local day, minute = MP_World:getTime();
	if day == nil then
		return;
	end;
	local minutes = self.fromMidnight(day, minute);

	local time = day * 86400 + minute * 60;
	local from = self.last;
	if minutes == nil or self.interval(minutes) == nil or from == nil or math.abs(time - from) > self.MAX_STEP then
		self.last = time;		-- also after joining, or when the clock was set
		return;
	end;
	if time <= from or g_cameraLocation == nil or self.cannotSpawn then
		return;
	end;
	self.last = time;
	-- an error here ends the fireworks, logged once
	local ok, err = pcall(function()
		self.cells = self.cells or self:findPlaces();
		self:fire(from, time, g_cameraLocation);
	end);
	if not ok then
		self.cannotSpawn = true;
		log("no more fireworks after an error: %s", tostring(err));
	end;
end;

function MP_Fireworks:updateNoPause(dt)
	if self.failed then
		return;
	end;
	local ok, err = pcall(self.update, self);
	if not ok then
		self.failed = true;
		log("stopped by an error: %s", tostring(err));
		pcall(self.clear, self);
	end;
end;

MP_Fireworks.alive = MP_Fireworks.alive or {};

if MP_Config.FIREWORKS then
	MP_Gate.addListener(MP_Fireworks);
end;
