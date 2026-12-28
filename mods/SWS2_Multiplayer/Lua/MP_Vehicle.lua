--
--
-- U-Bahn Sim Berlin
-- Module MP_Vehicle.lua
--
-- What else of a train a player drives everybody else sees: lights, horn,
-- cab doors, destination displays and announcements outside; switches, buttons (and
-- their lamps), levers and gauges in the cabs. Doors are MP_Doors'.
--
-- Only what a player can see is sent to them. Every client tells the server, for each
-- train another player drives, how close it is (INTEREST, on change):
--   0  nothing of the train has a body here: nothing
--   1  the train is near (a car has a body): level 1, outside
--   2  the camera is within CAB_DISTANCE of a car: level 2 as well, the cabs
-- The server keeps the driver's last values of levels 1 and 2 and passes changes on to
-- the players who see that level (TRAIN_VEHICLE), and all of the newly seen levels when
-- a player comes closer. Level 3 are events (announcements): passed on to everyone who
-- sees the train, never kept.
--
-- The driver's client compares the train with what it sent every REPORT_INTERVAL and
-- sends the changes (PLAYER_VEHICLE, reliable): the outside and the cab in use; the other
-- cabs and the gauges every GAUGE_INTERVAL, gauges when they moved more than GAUGE_STEP.
-- The others show a change on their next frame.
--
-- The horn is an instrument: every press counts, and its length. The driver's client
-- notes each one as the vehicle's own scripts sound the horn (hookHorn) and sends it in
-- the same frame, the release with the length of the press. The others play the presses
-- one after the other, each as long as it was (applyHorns), also when a hiccup of the
-- network delivers several at once.
--
-- Entries are { car, key, num, text }: cars counted from the driver's composition front
-- (the frame of MP_Doors, so a puppet spawned from the other end finds the same cars);
-- keys name a thing in the car the same way on every client. Things that belong to an
-- end of the car (head, tail and cab lights, cabs) are named by the end they face in
-- that frame (F towards the counted-from end, R away) and their number among those, so
-- a car the other way round in the puppet finds the right one:
--   h<end><n> / h<end><n>d	head lights: state / dim value
--   t<end><n>, c<end><n>		tail lights, cab lights: dim value, 0 off
--   x<n>					other exterior lights: dim value, 0 off
--   il						passenger light switch (EInteriorLightState)
--   horn					1 pressed, 0 released: text = ms it was pressed ("": not known)
--   d<n>					cab door: its step (doorStateIndex)
--   pis					destination display: num = EDestinationDisplayData, text = line \n text
--   cab (car 1)			the cab in use: text = car:k<end><n>, "" none; num = 1 the player drives, 2 their local AI
--   trip (car 1)			the timetable the train has there: text = its id, "" none
--   k<end><n>:i:<name>		cab interactable: switch position, button down (1/0), lever value
--   k<end><n>:e:<name>		cab button lamp (emissive value)
--   k<end><n>:g:<path>		cab gauge, 0..1 (AnalogGauge._valueLast)
--   ann (level 3)			announcement: text = audio paths joined by |, num = 1 skip bell + 2 first in queue
--
-- On the puppets (AI-controlled, follow the server) the values are set as they are
-- missing: changes on the next frame, and everything every APPLY_INTERVAL, so the game's own
-- AI light handling cannot undo them.
-- Which cab is in use and which timetable the train has is not set here: MP_Puppets asks for
-- it (MP_Vehicle.told), so that a puppet changes ends and service when its driver does.
-- Its own announcements stay silent while another player drives. When the AI drives
-- again the lights are the AI's again.
--
-- Not sent: screens drawn by widgets (vehicle specific), sounds of control callbacks,
-- microphone announcements.
--
--
-- Author:	divadsn
-- Date:	19/12/2026
--
--

MP_Vehicle = MP_Vehicle or {};

MP_Vehicle.REPORT_INTERVAL		= 0.05;		-- s between comparisons on the driver's side
MP_Vehicle.GAUGE_INTERVAL		= 0.25;		-- s: gauges and the cabs not in use at most this often
MP_Vehicle.GAUGE_STEP			= 0.01;		-- of the scale: smaller moves are not sent
MP_Vehicle.APPLY_INTERVAL		= 0.2;		-- s between applying to puppets
MP_Vehicle.INTEREST_INTERVAL	= 0.5;		-- s between interest checks
MP_Vehicle.CAB_DISTANCE			= 40;		-- m from a car's middle: its cabs are seen
MP_Vehicle.HORN_MIN				= 0.08;		-- s a press of the horn is heard at least
MP_Vehicle.HORN_GAP				= 0.04;		-- s between two presses at least, to hear two
MP_Vehicle.HORN_LATE			= 2.0;		-- s after which a press that is over is not sounded any more
MP_Vehicle.HORN_QUEUE			= 8;		-- presses waiting at most
MP_Vehicle.CHUNK_BYTES			= 900;		-- entries per message at most this big
MP_Vehicle.EVENT_TIMEOUT		= 5.0;		-- s an event waits for the puppet
MP_Vehicle.MAX_TEXT				= 1000;

MP_Vehicle.LEVEL_EXTERIOR	= 1;
MP_Vehicle.LEVEL_CAB		= 2;
MP_Vehicle.LEVEL_EVENT		= 3;

MP_Vehicle.stats = MP_Vehicle.stats or { sent = 0, entriesSent = 0, events = 0, received = 0, applied = 0, played = 0, interest = 0, restored = 0 };

local LEVELS = { MP_Vehicle.LEVEL_EXTERIOR, MP_Vehicle.LEVEL_CAB };

local function now()
	return MP_Net.now();
end;

local function log(text, ...)
	MP_Net.log("[Vehicle] " .. text, ...);
end;

local function myPlayerId()
	return MP_Session.server ~= nil and MP_Session.server.playerId or nil;
end;

local function quantize(v)
	v = tonumber(v) or 0;
	if v ~= v then
		return 0;
	end;
	v = math.max(-2000000, math.min(2000000, v));
	return math.floor(v * 1000 + 0.5) / 1000;
end;

--- Whether `v` is an instance of the game class `class` (or of a class derived from it).
local function isA(v, class)
	if type(v) ~= "table" or class == nil or v == class or rawget(v, "_mt") ~= nil then
		return false;
	end;
	local mt = getmetatable(v);
	if mt == nil then
		return false;
	end;
	if mt == class._mt then
		return true;
	end;
	local ok, inherits = pcall(function() return v:inheritsFrom(class); end);
	return ok and inherits == true;
end;

local function component(vehicle, class)
	if class == nil or vehicle.getComponent == nil then
		return nil;
	end;
	-- getComponent only finds the very class; most vehicles have their own ones derived from
	-- the game's (HK_AudioComponent, Berlin_PIS)
	local ok, c = pcall(vehicle.getComponent, vehicle, class);
	if (not ok or c == nil) and vehicle.getComponentOfType ~= nil then
		ok, c = pcall(vehicle.getComponentOfType, vehicle, class);
	end;
	return ok and c or nil;
end;

--- A car's horn and the component that sounds it.
local function hornOf(vehicle)
	local audio = component(vehicle, AudioManager);
	return audio ~= nil and audio.audioHorn ~= nil and audio.audioHorn[1] or nil, audio;
end;

--- Is it pressed? (isActive stays true while the sound fades after the release.)
local function hornSounds(horn, audio)
	if audio ~= nil and audio.isHornPressed ~= nil then
		return audio.isHornPressed == true;		-- the DT4's own component (DT4_AudioComponent)
	end;
	return horn.isActive == true and not horn.wasReleased;
end;

--- Notes every press and release of a car's horn from now on: the vehicle's scripts call
--- setHornState of its component. Looking at the horn once a frame would miss a press that
--- starts and ends in between.
local function hookHorn(audio)
	local state = rawget(audio, "mpHorn");
	if state == nil then
		state = { edges = {}, pressed = false };
		local original = audio.setHornState;
		rawset(audio, "mpHorn", state);
		rawset(audio, "setHornState", function(component, isActive, ...)
			local pressed = isActive == true;
			if state.owner ~= nil and state.owner == MP_Takeover.driving and pressed ~= state.pressed then
				state.pressed = pressed;
				table.insert(state.edges, { pressed = pressed, at = now() });
			end;
			return original(component, isActive, ...);
		end);
	end;
	return state;
end;

local function hasBody(vehicle)
	return not vehicle.isVirtual and vehicle.vehicleBody ~= nil;
end;

--- Cars counted from one end of the composition (f = 1: its front): { vehicle, o } with o
--- the vehicle's orientation in that frame.
function MP_Vehicle.cars(composition, f)
	local vehicles = composition:getVehicles();
	local cars = {};
	for i = 1, #vehicles do
		local vehicle = vehicles[f > 0 and i or #vehicles + 1 - i];
		cars[i] = { vehicle = vehicle, o = (vehicle:getOrientation() or 1) * f };
	end;
	return cars;
end;

--- Names things by the end of the car they face: prefix .. F/R .. their number.
local function namer(o)
	local counts = {};
	return function(prefix, direction)
		local tag = prefix .. (((tonumber(direction) or 1) * o) >= 0 and "F" or "R");
		counts[tag] = (counts[tag] or 0) + 1;
		return tag .. counts[tag];
	end;
end;

---------------------------------------------------------------------------------------
-- gauges: a mirrored value wins over the puppet's own

local function patchGauges()
	if AnalogGauge == nil or AnalogGauge.mpOriginalUpdate ~= nil then
		return;
	end;
	local original = AnalogGauge.updateGauge;
	AnalogGauge.mpOriginalUpdate = original;
	AnalogGauge.updateGauge = function(self, targetValue, dt, debug)
		local mirrored = self.mpMirror;
		if mirrored == nil then
			return original(self, targetValue, dt, debug);
		end;
		self.mpUpdatedAt = MP_Net.now();
		self._valueLast = timeLerp(self._valueLast or 0, mirrored, self._delay or 0.5, dt or 0);
		AnimInstance.setBoneTransform(self.animInstance, self.boneName, Transform.lerp(self.poseMin, self.poseMax, self._valueLast));
	end;
end;

local function snapGauge(gauge, value)
	gauge._valueLast = value;
	AnimInstance.setBoneTransform(gauge.animInstance, gauge.boneName, Transform.lerp(gauge.poseMin, gauge.poseMax, value));
end;

--- The gauges of a cab by path: its own fields, its modules' fields and tables in them.
--- Kept until the cab's interactables change (a new body).
local gaugeCache = setmetatable({}, { __mode = "k" });

local function gaugesOf(cab)
	local cached = gaugeCache[cab];
	if cached ~= nil and cached.interactables == cab.interactables then
		return cached.gauges;
	end;
	local gauges = {};
	local function scan(tbl, prefix, depth)
		for k, v in pairs(tbl) do
			if type(k) == "string" or type(k) == "number" then
				if isA(v, AnalogGauge) then
					gauges[prefix .. tostring(k)] = v;
				elseif depth > 0 and type(v) == "table" and getmetatable(v) == nil then
					scan(v, prefix .. tostring(k) .. ".", depth - 1);
				end;
			end;
		end;
	end;
	scan(cab, "", 0);
	for n, module in ipairs(cab.modules or {}) do
		if type(module) == "table" then
			scan(module, "m" .. n .. ".", 1);
		end;
	end;
	gaugeCache[cab] = { interactables = cab.interactables, gauges = gauges };
	return gauges;
end;

---------------------------------------------------------------------------------------
-- what there is: visit(key, get, set, kind) for each thing of a car on a level

local function visitLight(lm, light, key, visit)
	visit(key,
		function() return light.isOn and math.max(tonumber(light.dimValue) or 1, 0.001) or 0; end,
		function(v) lm:_setLight(light, v > 0, v > 0 and v or 1); end);
end;

--- Plays the cab door's steps without its 2D sound (it would be heard anywhere).
local function silently(fn)
	local statics = GameplayStatics;
	local original = statics ~= nil and statics.playSound2D or nil;
	local muted = original ~= nil and pcall(function() statics.playSound2D = function() end; end);
	local ok, err = pcall(fn);
	if muted then
		pcall(function() statics.playSound2D = original; end);
	end;
	if not ok then
		error(err, 0);
	end;
end;

local function stepCabDoor(door, target)
	silently(function()
		for _ = 1, #(door.cabAnimSequences or {}) do
			if door.doorStateIndex == target then
				return;
			end;
			local before = door.doorStateIndex;
			door:evaluateInteraction();
			if door.doorStateIndex == before then
				return;		-- still moving: again next time
			end;
		end;
	end);
end;

local function walkExterior(car, visit)
	local vehicle, name = car.vehicle, namer(car.o);
	local lm = component(vehicle, LightManager);
	if lm ~= nil then
		for n, headlight in ipairs(lm.headLights or {}) do
			local key = name("h", headlight.direction);
			visit(key,
				function() return tonumber(headlight.state) or 0; end,
				function(v) lm:setHeadLightState(headlight.direction, v, headlight.dimValue, n); end);
			visit(key .. "d",
				function() return tonumber(headlight.dimValue) or 1; end,
				function(v) lm:setHeadLightState(headlight.direction, headlight.state, v, n); end);
		end;
		for _, light in ipairs(lm.tailLights or {}) do
			visitLight(lm, light, name("t", light.direction), visit);
		end;
		for _, light in ipairs(lm.interiorCabLights or {}) do
			visitLight(lm, light, name("c", light.direction), visit);
		end;
		for n, light in ipairs(lm.exteriorLights or {}) do
			visitLight(lm, light, "x" .. n, visit);
		end;
		visit("il",
			function() return tonumber(lm.interiorLightState) or 0; end,
			function(v) if v > 0 then lm:setInteriorLightState(v); end; end);
	end;

	local horn, audio = hornOf(vehicle);
	if horn ~= nil then
		visit("horn", function() return hornSounds(horn, audio) and 1 or 0; end, nil, "horn");		-- see watchHorn, applyHorns
	end;

	local doorManager = component(vehicle, DoorManager);
	if doorManager ~= nil then
		for n, door in ipairs(doorManager.cabDoors or {}) do
			visit("d" .. n,
				function() return tonumber(door.doorStateIndex) or 1; end,
				function(v) stepCabDoor(door, v); end);
		end;
	end;

	local pis = component(vehicle, PIS);
	if pis ~= nil and pis.destinationData ~= nil then
		visit("pis",
			function()
				local d = pis.destinationData;
				return tonumber(d[1]) or 0, tostring(d[2] or "") .. "\n" .. tostring(d[3] or "");
			end,
			function(v, text)
				local line, rest = string.match(text or "", "^(.-)\n(.*)$");
				pis:setDestination(v, line or "", rest or text or "");
			end);
	end;
end;

--- wanted (optional): only the cabs for which it returns true.
local function walkCabs(car, visit, wanted)
	local name = namer(car.o);
	for _, cab in ipairs(car.vehicle.cabs or {}) do
		local prefix = name("k", cab.cabOrientation);
		if wanted == nil or wanted(cab) then
			for itemName, item in pairs(cab.interactables or {}) do
				if type(itemName) == "string" then
					local key = prefix .. ":i:" .. itemName;
					if isA(item, InteractableSwitch) then
						visit(key,
							function() return tonumber(item.positionCurrent) or 1; end,
							function(v)
								item:setPosition(math.floor(v + 0.5), true, true);
								item:updatePose(nil);
							end);
					elseif isA(item, InteractableButton) then
						visit(key,
							function() return item.isButtonDown and 1 or 0; end,
							function(v)
								item.isButtonDown = v > 0.5;
								if not item._isStaticMesh and item.posePressed ~= nil and item.poseReleased ~= nil then
									item.poseCurrent = item.isButtonDown and item.posePressed or item.poseReleased;
									AnimInstance.setBoneTransform(item.animInstance, item.boneName, item.poseCurrent);
								end;
							end);
						if item.lightMaterial ~= nil then
							visit(prefix .. ":e:" .. itemName,
								function()
									if item.mpEmissive ~= nil then
										return item.mpEmissive;		-- a puppet: what was set
									end;
									local ok, value = pcall(item.getEmissiveState);
									if type(value) == "boolean" then
										value = value and 1 or 0;
									end;
									return ok and tonumber(value) or 0;
								end,
								function(v)
									item.mpEmissive = v;
									Utils.setMaterialParameterNumber(item.lightMaterial, item.materialParameterSlots, v);
								end);
						end;
					elseif isA(item, AnalogInputDevice) then
						visit(key,
							function() return tonumber(item.valueCurrent) or 0; end,
							function(v)
								item.valueCurrent	= v;
								item.valueVisual	= v;
								item:updatePose(nil);
							end);
					end;
				end;
			end;
			for path, gauge in pairs(gaugesOf(cab)) do
				visit(prefix .. ":g:" .. path,
					function() return tonumber(gauge._valueLast) or 0; end,
					function(v)
						gauge.mpMirror = v;
						if now() - (gauge.mpUpdatedAt or 0) > 0.5 then
							snapGauge(gauge, v);	-- the cab does not update its gauges now
						end;
					end,
					"gauge");
			end;
		end;
	end;
end;

function MP_Vehicle.walk(car, level, visit, wantedCab)
	if level == MP_Vehicle.LEVEL_EXTERIOR then
		walkExterior(car, visit);
	elseif level == MP_Vehicle.LEVEL_CAB then
		walkCabs(car, visit, wantedCab);
	end;
end;

---------------------------------------------------------------------------------------
-- the cab in use and the timetable

--- Calls visit(cab, name) for the cabs of a composition, counted from end f, until it returns
--- true. name: "car:k<end><n>", the same on every client.
local function eachCab(composition, f, visit)
	for i, car in ipairs(MP_Vehicle.cars(composition, f)) do
		local name = namer(car.o);
		for _, cab in ipairs(car.vehicle.cabs or {}) do
			if visit(cab, i .. ":" .. name("k", cab.cabOrientation)) then
				return;
			end;
		end;
	end;
end;

--- The cab with this name on a puppet, or nil.
function MP_Vehicle.cabNamed(composition, f, wanted)
	local found = nil;
	eachCab(composition, f, function(cab, name)
		found = name == wanted and cab or nil;
		return found ~= nil;
	end);
	return found;
end;

--- "cab" and "trip" of the train the player drives: key -> function returning num, text.
local function driverThings(driving)
	local composition = driving.composition;
	return {
		cab = function()
			local active, text = composition:getActiveCab(), "";
			if active ~= nil then
				eachCab(composition, 1, function(cab, name)
					text = cab == active and name or "";
					return cab == active;
				end);
			end;
			return driving.mode == "ai" and 2 or 1, text;
		end,
		trip = function()
			local timetable = composition.timetable;
			return 0, timetable ~= nil and timetable:getLatestUniqueId() or "";
		end,
	};
end;

--- What the player who drives a train says about its "cab" or "trip": { num, text }. nil when
--- nobody drives it, or it isn't known here (nothing of the train to be seen, an older mod).
function MP_Vehicle.told(train, key)
	local mirror = train.driverId ~= nil and train.vehicleMirror or nil;
	local car = mirror ~= nil and mirror[MP_Vehicle.LEVEL_EXTERIOR][1] or nil;
	return car ~= nil and car[key] or nil;
end;

--- The puppet's own scripts may have changed its lights: the driver's again on the next frame.
function MP_Vehicle.renew(train)
	local mirror = train.vehicleMirror;
	if mirror == nil then
		return;
	end;
	train.vehicleChanged = train.vehicleChanged or { {}, {} };
	for car in pairs(mirror[MP_Vehicle.LEVEL_EXTERIOR]) do
		train.vehicleChanged[MP_Vehicle.LEVEL_EXTERIOR][car] = true;
	end;
end;

---------------------------------------------------------------------------------------
-- messages

local function entrySize(e)
	return 1 + #e.key + 1 + 4 + #e.text + 1;
end;

--- Splits entries into messages of at most CHUNK_BYTES (and 255 entries).
function MP_Vehicle.chunks(entries)
	local out, current, size = {}, {}, 0;
	for _, e in ipairs(entries) do
		local s = entrySize(e);
		if #current > 0 and (size + s > MP_Vehicle.CHUNK_BYTES or #current >= 255) then
			table.insert(out, current);
			current, size = {}, 0;
		end;
		table.insert(current, e);
		size = size + s;
	end;
	if #current > 0 then
		table.insert(out, current);
	end;
	return out;
end;

---------------------------------------------------------------------------------------
-- the driver's side

--- What changed since the last report, per level: { [level] = { entries } }.
---@param everything boolean also the gauges and the cabs nobody uses
function MP_Vehicle.capture(driving, everything)
	local sent = driving.vehicleSent;
	if sent == nil then
		sent = { {}, {} };
		driving.vehicleSent = sent;
		everything = true;
	end;
	local wantedCab = nil;
	if not everything then
		local active = driving.composition.getActiveCab ~= nil and driving.composition:getActiveCab() or nil;
		wantedCab = function(cab)
			return cab == active or cab.currentUser ~= nil;
		end;
	end;
	local changes = {};
	for _, level in ipairs(LEVELS) do
		local changed = {};
		local function look(i, key, get, kind)
			local ok, num, text = pcall(get);
			if not ok then
				return;
			end;
			num, text = quantize(num), string.sub(tostring(text or ""), 1, MP_Vehicle.MAX_TEXT);
			local id = i .. "|" .. key;
			local old = sent[level][id];
			local step = kind == "gauge" and MP_Vehicle.GAUGE_STEP or 0;
			if old == nil or math.abs(old.num - num) > step or old.text ~= text then
				sent[level][id] = { num = num, text = text };
				table.insert(changed, { car = i, key = key, num = num, text = text });
			end;
		end;
		if level == MP_Vehicle.LEVEL_EXTERIOR then
			for key, get in pairs(driverThings(driving)) do
				look(1, key, get);
			end;
		end;
		for i, car in ipairs(MP_Vehicle.cars(driving.composition, 1)) do
			MP_Vehicle.walk(car, level, function(key, get, set, kind)
				if kind == "gauge" and not everything
					or kind == "horn" and sent[level][i .. "|" .. key] ~= nil then		-- from then on watchHorn
					return;
				end;
				look(i, key, get, kind);
			end, wantedCab);
		end;
		changes[level] = changed;
	end;
	return changes;
end;

--- Every frame: each press and release of the horns of the train the player drives since
--- the last one, in order. The first report says whether one is pressed at the start.
function MP_Vehicle.watchHorn(driving, send)
	local entries = {};
	for i, car in ipairs(MP_Vehicle.cars(driving.composition, 1)) do
		local horn, audio = hornOf(car.vehicle);
		if horn ~= nil then
			local state = hookHorn(audio);
			if state.owner ~= driving then
				state.owner, state.edges, state.pressedAt = driving, {}, nil;
				state.pressed = hornSounds(horn, audio);
			end;
			if #state.edges > 0 then
				for _, edge in ipairs(state.edges) do
					local text = "";
					if edge.pressed then
						state.pressedAt = edge.at;
					elseif state.pressedAt ~= nil then
						text = tostring(math.floor((edge.at - state.pressedAt) * 1000 + 0.5));
					end;
					table.insert(entries, { car = i, key = "horn", num = edge.pressed and 1 or 0, text = text });
				end;
				state.edges = {};
			end;
		end;
	end;
	if #entries > 0 then
		send({ trainId = driving.trainId, level = MP_Vehicle.LEVEL_EXTERIOR, entries = entries });
		MP_Vehicle.stats.sent = MP_Vehicle.stats.sent + 1;
		MP_Vehicle.stats.entriesSent = MP_Vehicle.stats.entriesSent + #entries;
	end;
end;

--- Sends what changed on the train the player drives (MP_Takeover's `driving`).
--- send(data) sends one PLAYER_VEHICLE reliably.
function MP_Vehicle.report(driving, send)
	local time = now();
	if time < (driving.vehicleNext or 0) then
		return;
	end;
	driving.vehicleNext = time + MP_Vehicle.REPORT_INTERVAL;
	local everything = time >= (driving.gaugesNext or 0);
	if everything then
		driving.gaugesNext = time + MP_Vehicle.GAUGE_INTERVAL;
	end;

	local changes = MP_Vehicle.capture(driving, everything);
	changes[MP_Vehicle.LEVEL_EVENT] = driving.vehicleEvents or {};
	driving.vehicleEvents = nil;
	for level = 1, 3 do
		for _, entries in ipairs(MP_Vehicle.chunks(changes[level] or {})) do
			send({ trainId = driving.trainId, level = level, entries = entries });
			MP_Vehicle.stats.sent = MP_Vehicle.stats.sent + 1;
			MP_Vehicle.stats.entriesSent = MP_Vehicle.stats.entriesSent + #entries;
		end;
	end;
end;

---------------------------------------------------------------------------------------
-- announcements: the driver's are sent, the puppets' own stay silent

local function splitPaths(text)
	local paths = {};
	for path in string.gmatch(text or "", "[^|]+") do
		table.insert(paths, path);
	end;
	return paths;
end;

--- Called for every PIS:enqueueAnnouncement. Returns true to keep it silent.
function MP_Vehicle.onAnnouncement(pis, announcement, skipQueue)
	if MP_Vehicle.applying or type(announcement) ~= "table" then
		return false;
	end;
	local vehicle = pis.vehicle;
	local composition = vehicle ~= nil and vehicle.getTrainComposition ~= nil and vehicle:getTrainComposition() or nil;
	if composition == nil then
		return false;
	end;

	local driving = MP_Takeover ~= nil and MP_Takeover.driving or nil;
	if driving ~= nil and driving.composition == composition then
		local paths = {};
		for _, path in ipairs(announcement.audioPaths or {}) do
			if type(path) == "string" and not string.find(path, "MicRecording", 1, true) then
				table.insert(paths, path);
			end;
		end;
		if #paths > 0 then
			for i, v in ipairs(composition:getVehicles()) do
				if v == vehicle then
					driving.vehicleEvents = driving.vehicleEvents or {};
					table.insert(driving.vehicleEvents, {
						car = i, key = "ann",
						num = (announcement.skipBell and 1 or 0) + (skipQueue and 2 or 0),
						text = string.sub(table.concat(paths, "|"), 1, MP_Vehicle.MAX_TEXT),
					});
					MP_Vehicle.stats.events = MP_Vehicle.stats.events + 1;
					break;
				end;
			end;
		end;
		return false;
	end;

	-- a puppet another player drives: only what that player's train announces
	local trainId = composition.mpTrainId;
	local train = trainId ~= nil and MP_World.trains[trainId] or nil;
	local puppet = trainId ~= nil and MP_Puppets.puppets[trainId] or nil;
	return train ~= nil and train.driverId ~= nil and train.driverId ~= myPlayerId()
		and puppet ~= nil and not puppet.driven and puppet.composition == composition;
end;

local function patchAnnouncements()
	if PIS == nil or PIS.mpOriginalEnqueue ~= nil then
		return;
	end;
	local original = PIS.enqueueAnnouncement;
	PIS.mpOriginalEnqueue = original;
	PIS.enqueueAnnouncement = function(self, announcement, skipQueue)
		local ok, silent = pcall(MP_Vehicle.onAnnouncement, self, announcement, skipQueue);
		if ok and silent then
			return;
		end;
		return original(self, announcement, skipQueue);
	end;
end;

---------------------------------------------------------------------------------------
-- everybody else

--- The driver pressed or released the horn of a car: another press to play, or the end of
--- the last one.
local function receiveHorn(train, e)
	train.horns = train.horns or {};
	local horn = train.horns[e.car];
	if horn == nil then
		horn = { queue = {} };
		train.horns[e.car] = horn;
	end;
	local last = horn.last;		-- the newest press, waiting or playing
	if e.num > 0 then
		if last == nil or last.length ~= nil then
			last = { at = now() };
			horn.last = last;
			table.insert(horn.queue, last);
			if #horn.queue > MP_Vehicle.HORN_QUEUE then
				table.remove(horn.queue, 1);
			end;
		end;
	elseif last ~= nil and last.length == nil then
		local ms = tonumber(e.text);
		last.length = ms ~= nil and math.max(ms, 0) / 1000 or now() - last.at;
		last.over = now();
	end;
end;

--- TRAIN_VEHICLE: keeps the driver's values of a train another player drives.
function MP_Vehicle.receive(train, data, myId)
	if train == nil or train.driverId == nil or train.driverId == myId then
		return;
	end;
	MP_Vehicle.stats.received = MP_Vehicle.stats.received + 1;
	local level = data.level;
	if level == MP_Vehicle.LEVEL_EVENT then
		train.vehicleEvents = train.vehicleEvents or {};
		for _, e in ipairs(data.entries or {}) do
			table.insert(train.vehicleEvents, { car = e.car, key = e.key, num = e.num, text = e.text, receivedAt = now() });
		end;
		return;
	end;
	if level ~= MP_Vehicle.LEVEL_EXTERIOR and level ~= MP_Vehicle.LEVEL_CAB then
		return;
	end;
	local mirror = train.vehicleMirror;
	if mirror == nil then
		mirror = { { }, { } };
		train.vehicleMirror = mirror;
	end;
	for _, e in ipairs(data.entries or {}) do
		local car = mirror[level][e.car];
		if car == nil then
			car = {};
			mirror[level][e.car] = car;
		end;
		car[e.key] = { num = e.num, text = e.text or "" };
		if e.key == "horn" then
			receiveHorn(train, e);
		else
			-- set on the next frame (updateNoPause)
			train.vehicleChanged = train.vehicleChanged or { {}, {} };
			train.vehicleChanged[level][e.car] = true;
		end;
	end;
end;

--- Every frame: sounds the horns of a train another player drives as that player does, press
--- by press, each as long as it was. When the next one waits already, a press is cut short:
--- the presses don't fall behind.
function MP_Vehicle.applyHorns(controller, train, f)
	local cars = MP_Vehicle.cars(controller.trainComposition, f);
	local time = now();
	for i, state in pairs(train.horns) do
		local car = cars[i];
		local horn, audio = nil, nil;
		if car ~= nil and hasBody(car.vehicle) then
			horn, audio = hornOf(car.vehicle);
		end;
		if horn ~= nil then
			local playing = state.playing;
			if playing ~= nil and playing.length ~= nil then
				local length = #state.queue > 0 and MP_Vehicle.HORN_MIN or math.max(playing.length, MP_Vehicle.HORN_MIN);
				if time - state.startedAt >= length - 0.001 then
					playing, state.playing, state.endedAt = nil, nil, time;
				end;
			elseif playing == nil and time - (state.endedAt or -1000) >= MP_Vehicle.HORN_GAP then
				while #state.queue > 0 and playing == nil do
					playing = table.remove(state.queue, 1);
					if playing.over ~= nil and time - playing.over > MP_Vehicle.HORN_LATE then
						playing = nil;		-- long over
					end;
				end;
				state.playing, state.startedAt = playing, time;
			end;
			local want = playing ~= nil;
			if want ~= hornSounds(horn, audio) then
				audio:setHornState(want);
				MP_Vehicle.stats.applied = MP_Vehicle.stats.applied + 1;
			end;
		end;
	end;
end;

local function playEvents(composition, cars, train)
	local events = train.vehicleEvents;
	train.vehicleEvents = nil;
	for _, e in ipairs(events or {}) do
		local car = cars[e.car];
		if e.key == "ann" and car ~= nil and now() - e.receivedAt < MP_Vehicle.EVENT_TIMEOUT then
			local pis = component(car.vehicle, PIS);
			local flags = math.floor(e.num + 0.5);
			if pis ~= nil then
				MP_Vehicle.applying = true;
				local ok, err = pcall(pis.enqueueAnnouncement, pis,
					{ audioPaths = splitPaths(e.text), skipBell = flags % 2 == 1 }, math.floor(flags / 2) % 2 == 1);
				MP_Vehicle.applying = false;
				if ok then
					MP_Vehicle.stats.played = MP_Vehicle.stats.played + 1;
				elseif not train.vehicleWarned then
					train.vehicleWarned = true;
					log("Train %d: cannot play an announcement: %s", train.id, tostring(err));
				end;
			end;
		end;
	end;
end;

--- Sets the driver's values on a puppet where they differ.
---@param changed table|nil { [level] = { [car] = true } }: only these; nil: all
function MP_Vehicle.apply(controller, train, f, changed)
	local composition = controller.trainComposition;
	local cars = MP_Vehicle.cars(composition, f);
	local mirror = train.vehicleMirror;
	local stats = MP_Vehicle.stats;
	controller.vehicleMirrored = true;
	if mirror ~= nil then
		for _, level in ipairs(LEVELS) do
			for i, car in ipairs(cars) do
				local want = mirror[level][i];
				if want ~= nil and (changed == nil or changed[level][i]) and hasBody(car.vehicle) then
					MP_Vehicle.walk(car, level, function(key, get, set, kind)
						local w = want[key];
						if w == nil or kind == "horn" then
							return;
						end;
						local ok, num, text = pcall(get);
						if kind == "gauge" or not ok or math.abs((tonumber(num) or 0) - w.num) > 0.0015
							or (text ~= nil and text ~= w.text) then
							local done, err = pcall(set, w.num, w.text);
							if done then
								if kind ~= "gauge" then
									stats.applied = stats.applied + 1;
								end;
							elseif not train.vehicleWarned then
								train.vehicleWarned = true;
								log("Train %d: cannot set %s: %s", train.id, key, tostring(err));
							end;
						end;
					end);
				end;
			end;
		end;
	end;
	playEvents(composition, cars, train);
end;

--- The AI drives again: its lights, no horn, the cab's own gauges.
function MP_Vehicle.restore(controller)
	controller.vehicleMirrored = false;
	MP_Vehicle.stats.restored = MP_Vehicle.stats.restored + 1;
	for _, vehicle in ipairs(controller.trainComposition:getVehicles()) do
		local lm = component(vehicle, LightManager);
		if lm ~= nil then
			pcall(lm._updateHeadTailLights, lm, true);
		end;
		local horn, audio = hornOf(vehicle);
		if horn ~= nil and hornSounds(horn, audio) then
			pcall(audio.setHornState, audio, false);
		end;
		for _, cab in ipairs(vehicle.cabs or {}) do
			for _, gauge in pairs(gaugesOf(cab)) do
				gauge.mpMirror = nil;
			end;
			for _, item in pairs(cab.interactables or {}) do
				if type(item) == "table" then
					item.mpEmissive = nil;
				end;
			end;
		end;
	end;
end;

---------------------------------------------------------------------------------------
-- interest: how much of each train another player drives can be seen here

--- { [trainId] = level } for the trains other players drive.
function MP_Vehicle.interests()
	local me = myPlayerId();
	local out = {};
	for id, train in pairs(MP_World.trains) do
		if train.driverId ~= nil and train.driverId ~= me then
			local level = 0;
			local puppet = MP_Puppets.puppets[id];
			if puppet ~= nil and not puppet.driven and not puppet.composition.killPending then
				for _, vehicle in ipairs(puppet.composition:getVehicles()) do
					if hasBody(vehicle) then
						level = math.max(level, MP_Vehicle.LEVEL_EXTERIOR);
						local ok, near = pcall(vehicle.isCameraWithin, vehicle, MP_Vehicle.CAB_DISTANCE);
						if ok and near then
							level = MP_Vehicle.LEVEL_CAB;
							break;
						end;
					end;
				end;
			end;
			out[id] = level;
		end;
	end;
	return out;
end;

--- Sends INTEREST when it changed; forgets mirrored levels that are no longer seen (the
--- server sends them again when they are).
function MP_Vehicle:updateInterest(connection)
	local levels = self.interests();
	if self.interestConnection ~= connection then
		self.interestConnection = connection;
		self.interestKey = nil;
	end;
	local ids, list = {}, {};
	for id in pairs(levels) do
		table.insert(ids, id);
	end;
	table.sort(ids);
	local parts = {};
	for _, id in ipairs(ids) do
		if levels[id] > 0 and #list < 255 then
			table.insert(list, { id = id, level = levels[id] });
			table.insert(parts, id .. ":" .. levels[id]);
		end;
	end;
	for id, level in pairs(levels) do
		local train = MP_World.trains[id];
		if train ~= nil and train.vehicleMirror ~= nil then
			if level == 0 then
				train.horns = nil;
			end;
			for l = level + 1, 2 do
				if l >= 1 then
					train.vehicleMirror[l] = {};
				end;
			end;
		end;
	end;
	local key = table.concat(parts, ",");
	if key ~= self.interestKey then
		self.interestKey = key;
		MP_Net:sendReliable(connection, MP_Msg.INTEREST, { trains = list });
		self.stats.interest = self.stats.interest + 1;
	end;
end;

---@param onlyChanges boolean|nil what came in since the last time; nil: everything
function MP_Vehicle:applyAll(onlyChanges)
	local me = myPlayerId();
	for id, puppet in pairs(MP_Puppets.puppets) do
		local controller = puppet.controller;
		local train = MP_World.trains[id];
		if puppet.driven or controller == nil or puppet.composition.killPending then
			-- the player here drives it, or it is going
		elseif train ~= nil and train.driverId ~= nil and train.driverId ~= me then
			local changed = train.vehicleChanged;
			local wanted = train.vehicleMirror ~= nil and (not onlyChanges or changed ~= nil) or train.vehicleEvents ~= nil;
			if wanted then
				local f = MP_Doors.frameFor(controller, train);
				if f ~= nil then
					train.vehicleChanged = nil;
					local ok, err = pcall(self.apply, controller, train, f, onlyChanges and (changed or { {}, {} }) or nil);
					if not ok and not train.vehicleWarned then
						train.vehicleWarned = true;
						log("Train %d: cannot apply the driver's train: %s", id, tostring(err));
					end;
				end;
			end;
		elseif controller.vehicleMirrored then
			pcall(self.restore, controller);
		end;
	end;
end;

--- The horns of the trains other players drive (every frame).
function MP_Vehicle:applyAllHorns()
	local me = myPlayerId();
	for id, train in pairs(MP_World.trains) do
		local puppet = train.horns ~= nil and train.driverId ~= nil and train.driverId ~= me and MP_Puppets.puppets[id] or nil;
		if puppet ~= nil and not puppet.driven and puppet.controller ~= nil and not puppet.composition.killPending then
			local f = MP_Doors.frameFor(puppet.controller, train);
			if f ~= nil then
				local ok, err = pcall(self.applyHorns, puppet.controller, train, f);
				if not ok and not train.vehicleWarned then
					train.vehicleWarned = true;
					log("Train %d: cannot sound the horn: %s", id, tostring(err));
				end;
				puppet.controller.vehicleMirrored = true;
			end;
		end;
	end;
end;

function MP_Vehicle:updateNoPause(dt)
	if MP_Session == nil or MP_Session.state ~= "connected" or MP_Session.server == nil
		or not MP_Puppets.isActive() then
		self.interestConnection = nil;
		return;
	end;
	self.interestTimer = (self.interestTimer or 0) - dt;
	if self.interestTimer <= 0 then
		self.interestTimer = self.INTEREST_INTERVAL;
		local ok, err = pcall(self.updateInterest, self, MP_Session.server.connection);
		if not ok and not self.interestWarned then
			self.interestWarned = true;
			log("Error checking what can be seen: %s", tostring(err));
		end;
	end;
	self:applyAllHorns();
	self.applyTimer = (self.applyTimer or 0) - dt;
	if self.applyTimer <= 0 then
		self.applyTimer = self.APPLY_INTERVAL;
		self:applyAll();
	else
		self:applyAll(true);
	end;
end;

function MP_Vehicle.getStatusText()
	local s = MP_Vehicle.stats;
	return string.format("vehicle: sent %d (%d entries, %d events), received %d, applied %d, played %d, interest %d, restored %d",
		s.sent, s.entriesSent, s.events, s.received, s.applied, s.played, s.interest, s.restored);
end;

pcall(patchGauges);
pcall(patchAnnouncements);

MP_Gate.addListener(MP_Vehicle);
