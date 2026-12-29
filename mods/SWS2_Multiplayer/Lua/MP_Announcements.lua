--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Announcements.lua
--
-- Announcements of a train a player drives: everybody near it hears what the driver's train
-- announces, at that moment, and nothing else. AI trains announce by themselves.
--
-- Vehicles announce in three ways, each is caught where it starts to sound:
--   AnnouncementSpeakers.playOnTrain		A3L92, A3E, G1E, HK, DT4, DT5
--   PIS.enqueueAnnouncement				trains without such speakers (vehicles of mods)
--   AudioComponent							vehicles of mods with devices of their own (such as the PCM8000):
--											whatever plays an "AnnouncementArray" on a component of the train.
--											No mod is named here; its devices need no change.
--
-- Sent is what is announced, not which files are played: players can have different
-- announcement mods, sets (the voice chosen in the cab) and versions of them. Each game looks
-- it up in its own data (AnnouncementData): the driver's set if that set of the same mod is
-- there, else the game's own set (0), else nothing is played and the log says so once.
-- A set's number alone doesn't say which mod it is from, so the mod is sent as well.
--
-- No path from another player is ever played unchecked. Paths are sent only for what has no
-- place in the data (the PIS' own lists, stops with an announcement of their own, devices of
-- mods), and are played only if every one of them is in this game's own data or from the folder
-- of a mod that is installed here.
--
-- Events (level 3 of MP_Vehicle, { car, key, num, text }); car: where the driver's cab is, 0 none
--   say	text = speaker|content type|set|mod of the set|exit side (L, R or "")|place...[\n clips]
--			num = 1 skip bell + 2 first in queue (both for the PIS) + 4 interrupts
--			place (AnnouncementData):
--				g|<field>								zpAnn, endAnn, etAnn, ...
--				r|<route code>|<field>|<A or B>			cabAnn, etAnn, doorAnn of a route
--				s|<route code>|<station>|<n>|<A or B>	a station of a route, the n-th with that key
--				b|<line>|<branch>|<station>|<n>|<A, B, terminusA, terminusB>	Hamburg
--				m|<id>									Hamburg's extra announcements
--			clips: paths joined by |, if the stop changed the list
--   ann	text = paths joined by |, num as above: a list of the PIS without a place in the data
--   snd	a device of a mod plays: text = component\npaths joined by |\nsettings joined by |
--			num = the cars whose component of that name plays it, 1 + 2 + 4 + ... (car: the first)
--			setting = f (float), i (integer) or b (true/false), its name, "=", its value
--   snp	its settings change while it plays (volume, ...): text = component\nsettings, num as snd
--   snx	it is stopped before its end: text = component, num as snd
--
-- Not sent: microphone recordings (a sound only the driver's game has), messages of the
-- scenario to the own player on the train's speakers, the cab loudspeaker repeating what the
-- others play (the game does that only for the own train).
-- Passengers leave at the terminus because the trip ends there (MP_Puppets), not because of
-- the announcement.
--
--
-- Author:	divadsn
-- Date:	28/12/2026
--
--

MP_Announcements = MP_Announcements or {};

MP_Announcements.LOG_MAX		= 20;		-- announcements this game lacks: logged at most
MP_Announcements.MAX_CARS		= 21;		-- that fit into num (fix: i32 in 1/1000)
MP_Announcements.MAX_CLIPS		= 30;		-- of one announcement of a device
MP_Announcements.MAX_SETTINGS	= 16;
MP_Announcements.MAX_SETTING	= 24;		-- limit of a value another player sends: volume, pitch in semitones, s
MP_Announcements.SETTINGS_INTERVAL	= 0.2;	-- s between looks at what changed while it plays
MP_Announcements.STOP_EARLY		= 0.5;		-- s before its end: stopping it later isn't sent

-- the content types the game has (mods can't add any)
local CONTENT_TYPES	= { "fb7Routes", "ibisRoutes", "hhaIbisRoutes" };
local PIS_LISTS		= { "announcementBell", "announcementTerminusBell", "announcementNextStop", "announcementTerminus",
						"announcementExitLeft", "announcementExitRight" };
local function log(text, ...)
	MP_Net.log("[Announcements] " .. text, ...);
end;

--- Mods run in a sandbox; the game's globals are behind its metatable. Other mods' sandboxes
--- are kept there under the mod's name.
local function gameGlobals()
	local mt = getmetatable(_G);
	return mt ~= nil and type(mt.__index) == "table" and mt.__index or _G;
end;

--- Is this the name of a mod that is loaded here (and so of the folder of its files)?
local function isMod(name)
	local globals = gameGlobals();
	local mod = globals[name];
	return type(mod) == "table" and mod ~= globals and rawget(mod, "_G") == mod and rawget(mod, "g_contentManager") ~= nil;
end;

--- What this game lacks: one line per announcement, and not endlessly many.
local function lacks(text)
	MP_Vehicle.stats.lacking = (MP_Vehicle.stats.lacking or 0) + 1;
	local logged = MP_Announcements.logged or { count = 0, texts = {} };
	MP_Announcements.logged = logged;
	text = string.sub((string.gsub(tostring(text), "%c", " ")), 1, 160);
	if logged.texts[text] or logged.count >= MP_Announcements.LOG_MAX then
		return;
	end;
	logged.texts[text] = true;
	logged.count = logged.count + 1;
	log("Silent, this game doesn't have the driver's announcement: %s", text);
end;

---------------------------------------------------------------------------------------
-- whose train

--- MP_Takeover's `driving` if the player here drives this train.
local function drivingOf(composition)
	local driving = MP_Takeover ~= nil and MP_Takeover.driving or nil;
	return driving ~= nil and composition ~= nil and driving.composition == composition and driving or nil;
end;

--- A puppet another player drives: only what that player's train announces is heard.
function MP_Announcements.isSilent(composition)
	local trainId = composition ~= nil and composition.mpTrainId or nil;
	local train = trainId ~= nil and MP_World.trains[trainId] or nil;
	local puppet = trainId ~= nil and MP_Puppets.puppets[trainId] or nil;
	local me = MP_Session.server ~= nil and MP_Session.server.playerId or nil;
	return train ~= nil and train.driverId ~= nil and train.driverId ~= me
		and puppet ~= nil and not puppet.driven and puppet.composition == composition;
end;

--- isSilent, and false when that fails: better an announcement too many than an error.
local function silent(composition)
	local ok, result = pcall(MP_Announcements.isSilent, composition);
	return ok and result == true;
end;

--- The number of a car of the driver's train (as MP_Vehicle.cars counts them), 0 for none.
local function carNumber(composition, vehicle)
	for i, v in ipairs(composition:getVehicles()) do
		if v == vehicle then
			return i;
		end;
	end;
	return 0;
end;

local function addEvent(driving, car, key, num, text)
	if #text > MP_Vehicle.MAX_TEXT then
		-- cut off it would be something else
		if not MP_Announcements.lengthWarned then
			MP_Announcements.lengthWarned = true;
			log("Not sent, too long (%d bytes): %s", #text, string.sub(text, 1, 160));
		end;
		return nil;
	end;
	local event = { car = car, key = key, num = num, text = text };
	driving.vehicleEvents = driving.vehicleEvents or {};
	table.insert(driving.vehicleEvents, event);
	MP_Vehicle.stats.events = MP_Vehicle.stats.events + 1;
	return event;
end;

--- "a|b||c" -> { "a", "b", "", "c" }
local function split(text)
	local out = {};
	for part in string.gmatch(text .. "|", "([^|]*)|") do
		table.insert(out, part);
	end;
	return out;
end;

---------------------------------------------------------------------------------------
-- the announcement data: places of the sequences

--- tbl[key] with a key that came as text: route codes and set ids are numbers.
local function at(tbl, key)
	if type(tbl) ~= "table" or key == nil then
		return nil;
	end;
	local value = tbl[key];
	if value == nil and tonumber(key) ~= nil then
		value = tbl[tonumber(key)];
	end;
	return value;
end;

local function isSequence(v)
	if type(v) ~= "table" or #v == 0 then
		return false;
	end;
	for _, part in ipairs(v) do
		if type(part) ~= "string" then
			return false;
		end;
	end;
	return true;
end;

--- Is this field of the data itself a sequence? (Others are lists of names as well.)
local function isAnnField(field)
	return type(field) == "string" and string.find(field, "Ann$") ~= nil;
end;

--- Calls visit(sequence, station..., n, field) for a list of stations until it returns true.
local function eachOfStations(stations, visit)
	local seen = {};
	for _, station in ipairs(type(stations) == "table" and stations or {}) do
		local key = tostring(station.key);
		seen[key] = (seen[key] or 0) + 1;
		for field, sequence in pairs(station) do
			if type(sequence) == "table" and visit(sequence, key, seen[key], field) then
				return true;
			end;
		end;
	end;
	return false;
end;

--- Calls visit(sequence, place...) for every sequence of the data until it returns true.
local function eachSequence(data, visit)
	for field, v in pairs(data) do
		if type(v) == "table" and isAnnField(field) and visit(v, "g", field) then
			return true;
		end;
	end;
	for code, route in pairs(data.routes or {}) do
		for field, byDirection in pairs(route) do
			if type(byDirection) == "table" and isAnnField(field) then
				for direction, sequence in pairs(byDirection) do
					if type(sequence) == "table" and visit(sequence, "r", code, field, direction) then
						return true;
					end;
				end;
			end;
		end;
		if eachOfStations(route.stations, function(sequence, ...) return visit(sequence, "s", code, ...); end) then
			return true;
		end;
	end;
	for line, entry in pairs(data.lines or {}) do
		for n, branch in ipairs(entry.branches or {}) do
			if eachOfStations(branch, function(sequence, ...) return visit(sequence, "b", line, n, ...); end) then
				return true;
			end;
		end;
	end;
	for id, announcement in pairs(data.manualAnnouncements or {}) do
		if type(announcement.parts) == "table" and visit(announcement.parts, "m", id) then
			return true;
		end;
	end;
	return false;
end;

--- The n-th station with this key, or the last one there is.
local function stationOf(stations, key, n)
	local found, count = nil, 0;
	for _, station in ipairs(type(stations) == "table" and stations or {}) do
		if tostring(station.key) == key then
			found, count = station, count + 1;
			if count == n then
				break;
			end;
		end;
	end;
	return found;
end;

--- The sequence at a place another game named, or nil.
local function sequenceAt(data, place)
	local kind, sequence = place[1], nil;
	if kind == "g" then
		sequence = isAnnField(place[2]) and data[place[2]] or nil;
	elseif kind == "r" then
		local route = at(data.routes, place[2]);
		sequence = route ~= nil and isAnnField(place[3]) and at(route[place[3]], place[4]) or nil;
	elseif kind == "s" then
		local route = at(data.routes, place[2]);
		sequence = route ~= nil and at(stationOf(route.stations, place[3], tonumber(place[4])), place[5]) or nil;
	elseif kind == "b" then
		local line = at(data.lines, place[2]);
		local branches = line ~= nil and line.branches or {};
		local station = stationOf(at(branches, place[3]), place[4], tonumber(place[5]));
		if station == nil then
			-- another version may count the branches in another way
			for _, branch in ipairs(branches) do
				station = station or stationOf(branch, place[4], tonumber(place[5]));
			end;
		end;
		sequence = at(station, place[6]);
	elseif kind == "m" then
		local announcement = at(data.manualAnnouncements, place[2]);
		sequence = announcement ~= nil and announcement.parts or nil;
	end;
	return isSequence(sequence) and sequence or nil;
end;

--- The mod a set comes from: the last one that gives it a voice of its own ("" the game). A
--- mod that only adds clips to another one's set doesn't count.
local function modOfSet(contentType, setId)
	local mod = "";
	for _, dataTable in ipairs(AnnouncementData._getSortedTables(contentType, g_scenario.mapName)) do
		local set = at(dataTable.announcementSets, setId);
		if type(set) == "table" and (set.inside ~= nil or set.outside ~= nil or set.cab ~= nil or set.overrides ~= nil) then
			mod = tostring(dataTable.modName or "");
		end;
	end;
	return mod;
end;

--- The merged data of a content type (not one of its variants), nil if this map has none.
local function dataOf(contentType)
	for _, known in ipairs(CONTENT_TYPES) do
		if known == contentType then
			local data = AnnouncementData.get(contentType);
			return data ~= nil and (data.variantOf or data) or nil;
		end;
	end;
	return nil;
end;

---------------------------------------------------------------------------------------
-- which clips this game's own data has

local function addClips(known, list)
	for _, path in ipairs(type(list) == "table" and list or {}) do
		if type(path) == "string" then
			known[path] = true;
		end;
	end;
end;

local function findClips()
	local known = {};
	for _, contentType in ipairs(CONTENT_TYPES) do
		local data = AnnouncementData ~= nil and dataOf(contentType) or nil;
		for setId, set in pairs(data ~= nil and data.announcementSets or {}) do
			local variant = AnnouncementData._getVariant(data, setId);
			local parts = {};
			addClips(parts, variant.exitLeft);
			addClips(parts, variant.exitRight);
			eachSequence(variant, function(sequence) addClips(parts, sequence); end);
			parts[AnnouncementData.EXIT_SIDE] = nil;
			for part in pairs(parts) do
				for _, speaker in pairs(EAnnouncementSpeaker) do
					known[AnnouncementData._resolvePart(set, part, speaker)] = true;
				end;
			end;
		end;
	end;
	-- the lists of the PIS (PIS.announceStop)
	for _, station in pairs(g_scenario.map ~= nil and g_scenario.map.stations or {}) do
		local pisData = type(station) == "table" and station.pisData or nil;
		if type(pisData) == "table" then
			addClips(known, pisData.announcements);
			for _, list in pairs(pisData.announcementsByLine or {}) do
				addClips(known, list);
			end;
		end;
	end;
	return known;
end;

--- Does this game's own data have all these clips? (The data of the map, and the car's PIS.)
local function hasClips(paths, vehicle)
	if MP_Announcements.clipsOf ~= g_scenario or MP_Announcements.clips == nil then
		MP_Announcements.clips = findClips();
		MP_Announcements.clipsOf = g_scenario;
	end;
	local own = {};
	local pisData = vehicle ~= nil and vehicle.dataTable ~= nil and vehicle.dataTable.PIS or {};
	for _, name in ipairs(PIS_LISTS) do
		addClips(own, pisData[name]);
	end;
	for _, path in ipairs(paths) do
		if not MP_Announcements.clips[path] and not own[path] then
			return false;
		end;
	end;
	return #paths > 0;
end;

--- May another player's train play this here? A clip of a mod that is installed, or one this
--- game's own data has.
local function mayPlay(path, vehicle)
	local mod, file = string.match(path, "^/([%w_]+)/[^%c|]*[^%c|/]$"), string.match(path, "([^/]+)$");
	if mod == nil or string.find(path, "..", 1, true) or string.find(path, "//", 1, true) then
		return false;
	end;
	local name, object = string.match(file, "^([^.]+)%.(.+)$");
	return isMod(mod) and (name == object) or hasClips({ path }, vehicle);
end;

local function mayPlayAll(paths, vehicle)
	for _, path in ipairs(paths) do
		if not mayPlay(path, vehicle) then
			return false;
		end;
	end;
	return #paths > 0;
end;

---------------------------------------------------------------------------------------
-- the driver's side

--- What the path lists stand for: AnnouncementData.resolve makes them from a sequence, and
--- only the list reaches the speakers, for some vehicles a copy of it, long after.
local function remember(data, sequence, speaker, exitSide, paths)
	if sequence == nil or #paths == 0 then
		return;
	end;
	local memory = MP_Announcements.memory;
	if memory == nil or memory.scenario ~= g_scenario then
		memory = { scenario = g_scenario, byList = setmetatable({}, { __mode = "k" }), byText = {} };
		MP_Announcements.memory = memory;
	end;
	local entry = { data = data, sequence = sequence, speaker = speaker, exitSide = exitSide, text = table.concat(paths, "|") };
	memory.byList[paths] = entry;
	memory.byText[entry.text] = entry;
end;

--- "content type|set|mod|exit side|place..." of a remembered sequence, or nil.
local function describe(entry)
	local place = nil;
	eachSequence(entry.data, function(sequence, ...)
		if sequence == entry.sequence then
			place = { ... };
		end;
		return place ~= nil;
	end);
	if place == nil then
		return nil;
	end;
	local setId = entry.data.activeSetId;
	local exitSide = "";
	if entry.exitSide ~= nil then
		exitSide = entry.exitSide == RVDM_DoorSide.Left and "L" or entry.exitSide == RVDM_DoorSide.Right and "R" or "";
	end;
	local fields = { entry.data.contentType, setId, modOfSet(entry.data.contentType, setId), exitSide };
	for _, v in ipairs(place) do
		table.insert(fields, v);
	end;
	for i, v in ipairs(fields) do
		fields[i] = tostring(v);
		if string.find(fields[i], "[|%c]") ~= nil then
			return nil;
		end;
	end;
	return table.concat(fields, "|");
end;

--- key and text of the event for a list of paths.
---@param speaker string|nil nil: the PIS plays it
local function eventFor(paths, speaker)
	local clips = table.concat(paths, "|");
	local memory = MP_Announcements.memory;
	local entry = memory ~= nil and memory.scenario == g_scenario and (memory.byList[paths] or memory.byText[clips]) or nil;
	local what = entry ~= nil and describe(entry) or nil;
	if what == nil then
		if speaker == nil then
			return "ann", clips;
		end;
		return "say", speaker .. "|\n" .. clips;
	end;
	local text = (speaker or entry.speaker) .. "|" .. what;
	if entry.text ~= clips and #text + 1 + #clips <= MP_Vehicle.MAX_TEXT then
		text = text .. "\n" .. clips;		-- the stop has its own announcement (pisCustomAnnouncement)
	end;
	return "say", text;
end;

--- The player's train starts an announcement on its speakers: returns the function that sends
--- it, to be called when it begins to sound (it may have to wait for the one before).
local function announcing(driving, composition, speaker, audioPaths, cabVehicle, priority)
	if cabVehicle == nil then
		local cab = composition:getActiveCab();
		cabVehicle = cab ~= nil and cab:getVehicle() or nil;
	end;
	local car = carNumber(composition, cabVehicle);
	local key, text = eventFor(audioPaths, speaker);
	local interrupts = priority == true or priority == EAnnouncementPriority.Interrupt;
	return function()
		if MP_Takeover.driving == driving then
			addEvent(driving, car, key, 1 + (interrupts and 4 or 0), text);
		end;
	end;
end;

--- Called for every PIS:enqueueAnnouncement of the player's train.
local function enqueued(driving, composition, pis, announcement, skipQueue)
	if announcement == pis.abortedAnnouncement then
		return;		-- goes on after a message to the player: the others have heard it
	end;
	for _, waiting in ipairs(pis._enqueuedAnnouncements or {}) do
		if waiting == announcement then
			return;		-- the PIS ignores it as well
		end;
	end;
	local paths = announcement.audioPaths or {};
	for _, path in ipairs(paths) do
		if type(path) ~= "string" or string.find(path, "MicRecording", 1, true) then
			return;
		end;
	end;
	if #paths > 0 then
		local key, text = eventFor(paths, nil);
		addEvent(driving, carNumber(composition, pis.vehicle), key, (announcement.skipBell and 1 or 0) + (skipQueue and 2 or 0), text);
	end;
end;

---------------------------------------------------------------------------------------
-- devices of mods: they play on the train's components themselves

-- the engine's functions, without what patchEngine does
local ENGINE = {};

--- Components that announce, of the player's train and of puppets other players drive:
--- id -> { vehicle, body, name, settings, paths, sounding, till, ... }
local known = {};
--- Components another player's announcement plays on: id -> { till }
local playing = {};

--- The car of the trains that matter here which this component belongs to, or nil.
local function carOf(id)
	local actor = SceneComponent.getActor(id);
	if actor == nil then
		return nil;
	end;
	local function search(composition)
		for _, vehicle in ipairs(composition:getVehicles()) do
			if vehicle.vehicleBody == actor then
				return vehicle;
			end;
		end;
		return nil;
	end;
	local driving = MP_Takeover ~= nil and MP_Takeover.driving or nil;
	local vehicle = driving ~= nil and driving.composition ~= nil and search(driving.composition) or nil;
	if vehicle == nil then
		for _, puppet in pairs(MP_Puppets ~= nil and MP_Puppets.puppets or {}) do
			if vehicle == nil and silent(puppet.composition) then
				vehicle = search(puppet.composition);
			end;
		end;
	end;
	return vehicle;
end;

--- Can this name of a component or setting be sent?
local function isName(name)
	return type(name) == "string" and #name <= 100 and string.find(name, "^[^%c|=]+$") ~= nil;
end;

--- What is known of a component that announces; nil: not on a train that matters here.
local function learn(id)
	local entry = known[id];
	if entry ~= nil and entry.vehicle.vehicleBody == entry.body then
		return entry;
	end;
	known[id] = nil;
	local vehicle = carOf(id);
	if vehicle == nil then
		return nil;
	end;
	local name = Object.getName(id);
	if not isName(name) or Actor.getSceneComponent(vehicle.vehicleBody, name) ~= id then
		if not MP_Announcements.nameWarned then
			MP_Announcements.nameWarned = true;
			log("A device of %s announces on a component that can't be found by its name (%s)", tostring(vehicle.contentName), tostring(name));
		end;
		return nil;
	end;
	entry = { vehicle = vehicle, body = vehicle.vehicleBody, name = name, settings = {} };
	known[id] = entry;
	return entry;
end;

--- "f<name>=<value>" for each setting, in the same order for the same settings.
local function settingsText(settings)
	local list = {};
	for name, value in pairs(settings) do
		table.insert(list, string.sub(value, 1, 1) .. name .. "=" .. string.sub(value, 2));
	end;
	table.sort(list);
	return table.concat(list, "|");
end;

--- An event for a component; the same on several cars is one event.
local function addSound(entry, key, text)
	local composition = entry.vehicle:getTrainComposition();
	local driving = drivingOf(composition);
	local car = driving ~= nil and carNumber(composition, entry.vehicle) or 0;
	if car < 1 or car > MP_Announcements.MAX_CARS then
		return;
	end;
	local bit = 2 ^ (car - 1);
	for _, event in ipairs(driving.vehicleEvents or {}) do
		if event.key == key and event.text == text and math.floor(event.num / bit) % 2 == 0 then
			event.num = event.num + bit;
			return;
		end;
	end;
	addEvent(driving, car, key, bit, text);
end;

--- The player's train: a device starts what it has set on the component.
local function deviceStarts(entry)
	for _, path in ipairs(entry.paths) do
		if type(path) ~= "string" or string.find(path, "[%c|]") or string.find(path, "MicRecording", 1, true) then
			return;
		end;
	end;
	local delay = tonumber(string.sub(entry.settings.Delay or "f0", 2)) or 0;
	entry.till = MP_Net.now() + entry.length + #entry.paths * delay;
	entry.sounding, entry.stopped, entry.changed = true, false, false;
	addSound(entry, "snd", entry.name .. "\n" .. table.concat(entry.paths, "|") .. "\n" .. settingsText(entry.settings));
end;

--- What to do with a call for a component: "pass" (not ours to care), "block" (a puppet's own
--- device), or "note" and what is known of it (the player's train).
local function judge(id)
	if MP_Announcements.applying or (MP_Announcements.byGame or 0) > 0 then
		return "pass";
	end;
	local entry = learn(id);
	if entry == nil then
		return "pass";
	end;
	local composition = entry.vehicle:getTrainComposition();
	if silent(composition) then
		return "block", entry;
	end;
	playing[id] = nil;		-- the train announces by itself again
	return drivingOf(composition) ~= nil and "note" or "pass", entry;
end;

--- judge, and "pass" when that fails: an error here must not keep a train from announcing.
local function judged(id)
	local ok, what, entry = pcall(judge, id);
	if not ok then
		if not MP_Announcements.deviceWarned then
			MP_Announcements.deviceWarned = true;
			log("Cannot tell whose announcement this is: %s", tostring(what));
		end;
		return "pass";
	end;
	return what, entry;
end;

--- A puppet's own device must leave the component alone while the driver's announcement plays.
local function isTaken(id)
	return playing[id] ~= nil and not MP_Announcements.applying and judged(id) == "block";
end;

local function stopSound(id)
	playing[id] = nil;
	if Object.isValid(id) then
		ENGINE.setTriggerParameter(id, "StopAnnouncement");
		ENGINE.clearObjectArrayParameter(id, "AnnouncementArray");
		ENGINE.setActive(id, false);
	end;
end;

--- Every frame: ends what is over, and sends what the devices of the player's train changed.
function MP_Announcements.update()
	local time = MP_Net.now();
	for id, sound in pairs(playing) do
		if time >= sound.till then
			stopSound(id);
		end;
	end;
	if time < (MP_Announcements.nextLook or 0) then
		return;
	end;
	MP_Announcements.nextLook = time + MP_Announcements.SETTINGS_INTERVAL;
	for id, entry in pairs(known) do
		if entry.vehicle.vehicleBody ~= entry.body or not Object.isValid(id) then
			known[id] = nil;
		elseif entry.stopped then
			entry.stopped = false;
			addSound(entry, "snx", entry.name);
		elseif entry.changed and entry.sounding then
			entry.changed = false;
			addSound(entry, "snp", entry.name .. "\n" .. settingsText(entry.settings));
		end;
	end;
end;

---------------------------------------------------------------------------------------
-- everybody else

--- Runs fn with the puppets' silence lifted.
local function aloud(fn, ...)
	MP_Announcements.applying = true;
	local ok, result = pcall(fn, ...);
	MP_Announcements.applying = false;
	if not ok then
		error(result, 0);
	end;
	return result;
end;

local function flag(num, bit)
	return math.floor(num / bit) % 2 == 1;
end;

local function playOnPIS(vehicle, paths, delay, num)
	local pis = vehicle ~= nil and MP_Vehicle.component(vehicle, PIS) or nil;
	if pis == nil then
		return false;
	end;
	aloud(pis.enqueueAnnouncement, pis, { audioPaths = paths, skipBell = flag(num, 1), delay = delay }, flag(num, 2));
	return true;
end;

--- What is announced, in this game's own data: paths, delay, output. The driver's set, or the
--- game's own. nil: this game doesn't have it.
local function lookUp(speaker, fields)
	local contentType, setId, mod = fields[2], fields[3], fields[4];
	local data = dataOf(contentType);
	if data == nil then
		return nil;
	end;
	local sets = {};
	if at(data.announcementSets, setId) ~= nil and modOfSet(contentType, setId) == mod then
		table.insert(sets, data.announcementSets[setId] ~= nil and setId or tonumber(setId));
	end;
	if data.announcementSets[0] ~= nil and sets[1] ~= 0 then
		table.insert(sets, 0);
	end;
	local exitSide = fields[5] == "L" and RVDM_DoorSide.Left or fields[5] == "R" and RVDM_DoorSide.Right or nil;
	local place = {};
	for i = 6, #fields do
		table.insert(place, fields[i]);
	end;
	for _, id in ipairs(sets) do
		local variant = AnnouncementData._getVariant(data, id);
		local sequence = sequenceAt(variant, place);
		if sequence ~= nil then
			local paths, delay, output = AnnouncementData.resolve(variant, sequence, speaker, exitSide);
			if #paths > 0 then
				return paths, delay, output;
			end;
		end;
	end;
	return nil;
end;

local PLAY = {};

function PLAY.say(e, composition, vehicle)
	local what, clips = string.match(e.text, "^([^\n]*)\n?(.*)$");
	local fields = split(what);
	local speaker = nil;
	for _, known in pairs(EAnnouncementSpeaker or {}) do
		speaker = known == fields[1] and known or speaker;
	end;
	if speaker == nil or AnnouncementSpeakers == nil then
		return false;
	end;
	local paths, delay, output = lookUp(speaker, fields);
	if clips ~= "" then
		local own = split(clips);
		if mayPlayAll(own, vehicle) then
			paths = own;
		end;
	end;
	if paths == nil then
		return false;
	end;
	local priority = flag(e.num, 4) and EAnnouncementPriority.Interrupt or EAnnouncementPriority.Normal;
	return aloud(AnnouncementSpeakers.playOnTrain, composition, speaker, paths, delay or AnnouncementData.DEFAULT_DELAY,
			nil, vehicle, priority, output)
		or playOnPIS(vehicle, paths, delay, e.num);
end;

function PLAY.ann(e, composition, vehicle)
	local paths = split(e.text);
	return mayPlayAll(paths, vehicle) and playOnPIS(vehicle, paths, nil, e.num);
end;

local function hasBody(vehicle)
	return vehicle ~= nil and not vehicle.isVirtual and vehicle.vehicleBody ~= nil;
end;

--- Calls fn(id, vehicle) for the component of this name on every car the event is for.
--- Returns whether there was one, or no car here that is more than a dot on the map.
local function eachComponent(e, cars, name, fn)
	if not isName(name) then
		return false;
	end;
	local bodies, found = 0, 0;
	for i = 1, MP_Announcements.MAX_CARS do
		local vehicle = flag(e.num, 2 ^ (i - 1)) and cars[i] ~= nil and cars[i].vehicle or nil;
		if hasBody(vehicle) then
			bodies = bodies + 1;
			local id = Actor.getSceneComponent(vehicle.vehicleBody, name);
			if id ~= nil and id ~= 0 and Object.isValid(id) and fn(id, vehicle) ~= false then
				found = found + 1;
			end;
		end;
	end;
	return found > 0 or bodies == 0;
end;

--- "f<name>=<value>|..." of another player: name -> { function, value }
local function readSettings(text)
	local out, count = {}, 0;
	for _, setting in ipairs(split(text)) do
		local kind, name, value = string.match(setting, "^([fib])([^%c|=]+)=([%w%.%+%-]+)$");
		local number = tonumber(value);
		if kind == "b" then
			value = value == "true";
		elseif number ~= nil and number == number then
			local max = MP_Announcements.MAX_SETTING;
			value = math.max(-max, math.min(max, number));
			value = kind == "i" and math.floor(value) or value;
		else
			kind = nil;
		end;
		if kind ~= nil and count < MP_Announcements.MAX_SETTINGS then
			count = count + 1;
			out[name] = { kind == "f" and "setFloatParameter" or kind == "i" and "setIntParameter" or "setBoolParameter", value };
		end;
	end;
	return out;
end;

local function set(id, settings)
	for name, setting in pairs(settings) do
		ENGINE[setting[1]](id, name, setting[2]);
	end;
end;

local function startSound(id, paths, settings)
	-- first of all: fails if it isn't a component that plays sounds
	ENGINE.setTriggerParameter(id, "StopAnnouncement");
	ENGINE.clearObjectArrayParameter(id, "AnnouncementArray");
	ENGINE.setActive(id, false);
	ENGINE.setActive(id, true);
	local length, lengths = ENGINE.setObjectArrayParameter(id, "AnnouncementArray", paths);
	set(id, settings);
	local delay = settings.Delay ~= nil and tonumber(settings.Delay[2]) or 0;
	length = (tonumber(length) or 0) + (type(lengths) == "table" and #lengths or 0) * math.max(delay, 0);
	playing[id] = { till = MP_Net.now() + math.max(length, 0) + 0.1 };
	ENGINE.setTriggerParameter(id, "PlayAnnouncement");
end;

function PLAY.snd(e, composition, vehicle, cars)
	local name, clips, settings = string.match(e.text, "^([^\n]*)\n([^\n]*)\n([^\n]*)$");
	if name == nil or ENGINE.setTriggerParameter == nil then
		return false;
	end;
	local paths = split(clips);
	if #paths > MP_Announcements.MAX_CLIPS or not mayPlayAll(paths, vehicle) then
		return false;
	end;
	settings = readSettings(settings);
	return eachComponent(e, cars, name, function(id) return (pcall(startSound, id, paths, settings)); end);
end;

function PLAY.snp(e, composition, vehicle, cars)
	local name, text = string.match(e.text, "^([^\n]*)\n([^\n]*)$");
	if name ~= nil then
		local settings = readSettings(text);
		eachComponent(e, cars, name, function(id)
			if playing[id] ~= nil then
				set(id, settings);
			end;
		end);
	end;
	return name ~= nil;
end;

function PLAY.snx(e, composition, vehicle, cars)
	eachComponent(e, cars, e.text, function(id)
		if playing[id] ~= nil then
			stopSound(id);
		end;
	end);
	return true;
end;

--- Plays an announcement of the player who drives a puppet (an event of MP_Vehicle).
---@param cars table MP_Vehicle.cars of the puppet, counted from the driver's front
---@return boolean played
function MP_Announcements.play(e, composition, cars)
	local play = PLAY[e.key];
	local car = cars[e.car];
	if play == nil or car == nil and e.car ~= 0 then
		return false;
	end;
	if play(e, composition, car ~= nil and car.vehicle or nil, cars) then
		return true;
	end;
	lacks(e.key .. " " .. e.text);
	return false;
end;

---------------------------------------------------------------------------------------
-- patches

--- fn(...) for the driver's side: an error there must not keep the train from announcing.
local function noting(fn, ...)
	local ok, result = pcall(fn, ...);
	if not ok and not MP_Announcements.warned then
		MP_Announcements.warned = true;
		log("Cannot send an announcement: %s", tostring(result));
	end;
	return ok and result or nil;
end;

local function patchPIS()
	if PIS == nil or PIS.mpOriginalEnqueue ~= nil then
		return;
	end;
	local original = PIS.enqueueAnnouncement;
	PIS.mpOriginalEnqueue = original;
	PIS.enqueueAnnouncement = function(self, announcement, skipQueue)
		if not MP_Announcements.applying and type(announcement) == "table" then
			local vehicle = self.vehicle;
			local composition = vehicle ~= nil and vehicle.getTrainComposition ~= nil and vehicle:getTrainComposition() or nil;
			if silent(composition) then
				return;
			end;
			local driving = drivingOf(composition);
			if driving ~= nil then
				noting(enqueued, driving, composition, self, announcement, skipQueue);
			end;
		end;
		return original(self, announcement, skipQueue);
	end;
end;

local function patchSpeakers()
	if AnnouncementSpeakers == nil or AnnouncementData == nil or AnnouncementSpeakers.mpOriginalPlayOnTrain ~= nil then
		return;
	end;
	local resolve = AnnouncementData.resolve;
	AnnouncementData.resolve = function(data, sequence, speaker, exitSide)
		local paths, delay, output = resolve(data, sequence, speaker, exitSide);
		if MP_Session ~= nil and MP_Session.state == "connected" and not MP_Announcements.applying then
			pcall(remember, data, sequence, speaker, exitSide, paths);
		end;
		return paths, delay, output;
	end;

	local original = AnnouncementSpeakers.playOnTrain;
	AnnouncementSpeakers.mpOriginalPlayOnTrain = original;
	AnnouncementSpeakers.playOnTrain = function(composition, speaker, audioPaths, delay, onCompleted, cabVehicle, priority, output, onStarted)
		-- Background: messages to the player here (SSB_MessageHUD), also on another player's train
		if not MP_Announcements.applying and #audioPaths > 0 and priority ~= EAnnouncementPriority.Background then
			if silent(composition) then
				return true;		-- "played": else Hamburg's trains try the PIS
			end;
			local driving = drivingOf(composition);
			local sends = driving ~= nil and noting(announcing, driving, composition, speaker, audioPaths, cabVehicle, priority) or nil;
			if sends ~= nil then
				local before = onStarted;
				onStarted = function()
					noting(sends);
					if before ~= nil then
						before();
					end;
				end;
			end;
		end;
		return original(composition, speaker, audioPaths, delay, onCompleted, cabVehicle, priority, output, onStarted);
	end;
end;

--- The game's own players of announcements use the engine as devices of mods do. Theirs are
--- dealt with above.
local function patchGamesPlayers()
	local all = true;
	for _, method in ipairs({ { PIS, "_playNextAudio" }, { PIS, "stopAnnouncementAudio" },
			{ AnnouncementSpeakers, "_playNext" }, { AnnouncementSpeakers, "_stopChannel" } }) do
		local class, name = method[1], method[2];
		local original = class ~= nil and class[name] or nil;
		if class ~= nil and original == nil then
			all = false;
		elseif original ~= nil then
			class[name] = function(...)
				MP_Announcements.byGame = (MP_Announcements.byGame or 0) + 1;
				local results = { pcall(original, ...) };
				MP_Announcements.byGame = MP_Announcements.byGame - 1;
				if not results[1] then
					error(results[2], 0);
				end;
				return unpack(results, 2);
			end;
		end;
	end;
	return all;
end;

local function patchEngine()
	if AudioComponent == nil or SceneComponent == nil or AudioComponent.mpOriginals ~= nil then
		ENGINE = AudioComponent ~= nil and AudioComponent.mpOriginals or ENGINE;
		return;
	end;
	if not patchGamesPlayers() then
		-- their announcements would be sent twice
		log("The game plays its announcements in another way than known: those of mods' own devices are not shared");
		return;
	end;
	for _, name in ipairs({ "setObjectArrayParameter", "clearObjectArrayParameter", "setTriggerParameter",
			"setFloatParameter", "setIntParameter", "setBoolParameter" }) do
		ENGINE[name] = AudioComponent[name];
	end;
	ENGINE.setActive = SceneComponent.setActive;
	AudioComponent.mpOriginals = ENGINE;

	AudioComponent.setObjectArrayParameter = function(id, name, paths, ...)
		if name ~= "AnnouncementArray" then
			return ENGINE.setObjectArrayParameter(id, name, paths, ...);
		end;
		local what, entry = judged(id);
		if what == "block" then
			return 0, {};		-- "played, nothing long"
		end;
		local length, lengths = ENGINE.setObjectArrayParameter(id, name, paths, ...);
		if what == "note" then
			entry.length = tonumber(length) or 0;
			entry.paths = {};
			for i, path in ipairs(paths) do
				entry.paths[i] = path;
			end;
		end;
		return length, lengths;
	end;

	AudioComponent.clearObjectArrayParameter = function(id, name, ...)
		if name == "AnnouncementArray" then
			judged(id);			-- from here on its settings are noted
			if isTaken(id) then
				return;
			end;
		end;
		return ENGINE.clearObjectArrayParameter(id, name, ...);
	end;

	AudioComponent.setTriggerParameter = function(id, name, ...)
		if name == "PlayAnnouncement" then
			local what, entry = judged(id);
			if what == "block" then
				return;
			end;
			if what == "note" and entry.paths ~= nil and #entry.paths > 0 then
				noting(deviceStarts, entry);
			end;
		elseif name == "StopAnnouncement" then
			local what, entry = judged(id);
			if what == "block" and playing[id] ~= nil then
				return;
			end;
			if what == "note" and entry.sounding then
				entry.sounding = false;
				entry.stopped = MP_Net.now() < entry.till - MP_Announcements.STOP_EARLY;
			end;
		end;
		return ENGINE.setTriggerParameter(id, name, ...);
	end;

	-- called very often, for every sound of every train: components that announce are few
	local function patchSetting(name, format)
		local original = ENGINE[name];
		if original == nil then
			return;
		end;
		AudioComponent[name] = function(id, setting, value, ...)
			if isTaken(id) then		-- also by a device that began before the player took the train over
				return;
			end;
			local entry = known[id];
			if entry ~= nil then
				local text = format(value);
				if text ~= nil and isName(setting) and entry.settings[setting] ~= text then
					entry.settings[setting] = text;
					entry.changed = true;
				end;
			end;
			return original(id, setting, value, ...);
		end;
	end;
	local function number(kind)
		return function(value) return type(value) == "number" and kind .. string.format("%.3g", value) or nil; end;
	end;
	patchSetting("setFloatParameter", number("f"));
	patchSetting("setIntParameter", number("i"));
	patchSetting("setBoolParameter", function(value) return "b" .. tostring(value == true); end);

	SceneComponent.setActive = function(id, ...)
		if playing[id] ~= nil and isTaken(id) then
			return;
		end;
		return ENGINE.setActive(id, ...);
	end;
end;

pcall(patchPIS);
pcall(patchSpeakers);
pcall(patchEngine);
