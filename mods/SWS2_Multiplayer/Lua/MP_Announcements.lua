--
--
-- U-Bahn Sim Berlin
-- Module MP_Announcements.lua
--
-- Announcements of a train a player drives: everybody near it hears what the driver's train
-- announces, at that moment, and nothing else. AI trains announce by themselves.
--
-- Vehicles announce in three ways, each is caught where it starts to sound:
--   AnnouncementSpeakers.playOnTrain		A3L92, A3E, G1E, HK, DT4, DT5
--   PIS.enqueueAnnouncement				AL1, and where a train has no such speakers
--   PCM8000, MMS (UBahnSimBerlin_Gesamt)	F74E, F76E, H97_01: they play on their own components
--
-- Sent is what is announced, not which files are played: players can have different
-- announcement mods, sets (the voice chosen in the cab) and versions of them. Each game looks
-- it up in its own data (AnnouncementData): the driver's set if that set of the same mod is
-- there, else the game's own set (0), else nothing is played and the log says so once.
-- A set's number alone doesn't say which mod it is from, so the mod is sent as well.
--
-- No path from another player is ever played unchecked. Paths are sent only for what has no
-- place in the data (the PIS' own lists, stops with an announcement of their own), and are
-- played only if this game's own data has every one of them.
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
--   pcm	text = <clip>|<pitch>, num = 1 outside + 2 inside + 4 cab loudspeaker
--   mms	text = <clip>, num = delay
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

MP_Announcements.GESAMT			= "UBahnSimBerlin_Gesamt";	-- the mod with the PCM8000 and the MMS
MP_Announcements.LOG_MAX		= 20;		-- announcements this game lacks: logged at most
MP_Announcements.MAX_PITCH		= 24;		-- of the PCM8000's cab loudspeaker (12.5 when spooling)
MP_Announcements.MAX_DELAY		= 10;		-- s

local CONTENT_TYPES	= { "fb7Routes", "ibisRoutes", "hhaIbisRoutes" };
local PIS_LISTS		= { "announcementBell", "announcementTerminusBell", "announcementNextStop", "announcementTerminus",
						"announcementExitLeft", "announcementExitRight" };
-- the MMS names this one in its code, not in its data (MMS_Announcements.lua)
local MMS_EXTRA_CLIPS = { "Ausstieg_rechts.Ausstieg_rechts" };

local function log(text, ...)
	MP_Net.log("[Announcements] " .. text, ...);
end;

--- Mods run in a sandbox; the game's globals are behind its metatable. Other mods' sandboxes
--- are kept there under the mod's name.
local function gameGlobals()
	local mt = getmetatable(_G);
	return mt ~= nil and type(mt.__index) == "table" and mt.__index or _G;
end;

local function gesamt(name)
	local mod = gameGlobals()[MP_Announcements.GESAMT];
	return type(mod) == "table" and mod[name] or nil;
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

--- Adds every "<name>.<name>" in a table of the Gesamt mod to `known`, without the folder.
local function gesamtClips(known, value, base, seen)
	if type(value) == "string" then
		if base ~= nil and string.sub(value, 1, #base) == base then
			value = string.sub(value, #base + 1);
		elseif base == nil then
			value = string.match(value, "([^/]+)$") or "";
		end;
		local name, object = string.match(value, "^([^/]+)%.([^/]+)$");
		if name ~= nil and name == object then
			known[value] = true;
		end;
	elseif type(value) == "table" and not seen[value] then
		seen[value] = true;
		for _, v in pairs(value) do
			gesamtClips(known, v, base, seen);
		end;
	end;
	return known;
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

--- Called for every component the PCM8000 plays a clip on: one event per announcement.
local function pcmPlays(driving, pcm, componentName, path)
	local routes, audio = gesamt("PCM8000_Routes"), gesamt("PCM8000_Audio");
	local bits = { [audio.COMPONENT_PIS] = 1, [audio.COMPONENT_INT] = 2, [audio.COMPONENT_FS] = 4 };
	local bit = bits[componentName];
	local clip = nil;
	for _, base in ipairs({ routes.BASE_PATH, routes.BASE_PATH_INT, routes.BASE_PATH_FS }) do
		if string.sub(path, 1, #base) == base then
			clip = string.sub(path, #base + 1);
		end;
	end;
	if bit == nil or clip == nil then
		return;
	end;
	local text = clip .. "|" .. tostring(pcm._kontrPitch or 0);
	local events = driving.vehicleEvents or {};
	local last = events[#events];
	if last == nil or last.key ~= "pcm" or last.text ~= text then
		last = addEvent(driving, carNumber(driving.composition, pcm.vehicle), "pcm", 0, text);
	end;
	if last ~= nil and math.floor(last.num / bit) % 2 == 0 then
		last.num = last.num + bit;
	end;
end;

local function mmsPlays(driving, mms, ann, delay)
	local path = mms:_resolveAnnRaw(ann);
	local clip = path ~= nil and string.match(path, "([^/]+)$") or nil;
	if clip ~= nil then
		addEvent(driving, carNumber(driving.composition, mms.vehicle), "mms", tonumber(delay) or 0, clip);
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
		if hasClips(own, vehicle) then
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
	return hasClips(paths, vehicle) and playOnPIS(vehicle, paths, nil, e.num);
end;

local function hasBody(vehicle)
	return vehicle ~= nil and not vehicle.isVirtual and vehicle.vehicleBody ~= nil;
end;

--- The module that plays for the train: `lead` as the mod chooses it, or one that is updated
--- (it also ends the sound).
local function moduleOf(composition, class, lead)
	if lead ~= nil and hasBody(lead.vehicle) then
		return lead;
	end;
	for _, vehicle in ipairs(composition:getVehicles()) do
		for _, cab in ipairs(hasBody(vehicle) and vehicle.cabs or {}) do
			local module = cab:getModule(class);
			if module ~= nil then
				return module;
			end;
		end;
	end;
	return nil;
end;

function PLAY.pcm(e, composition, vehicle)
	local PCM, routes, audio = gesamt("PCM8000"), gesamt("PCM8000_Routes"), gesamt("PCM8000_Audio");
	if PCM == nil or PCM.mpOriginalPlay == nil or routes == nil or audio == nil then
		return false;
	end;
	MP_Announcements.pcmClips = MP_Announcements.pcmClips or gesamtClips({}, routes, routes.BASE_PATH, {});
	local fields = split(e.text);
	local clip, pitch = fields[1], tonumber(fields[2]) or 0;
	local pcm = moduleOf(composition, PCM, PCM.getTrainLeader(composition, PCM.getTrainState(composition)));
	if pcm == nil or not MP_Announcements.pcmClips[clip] then
		return false;
	end;
	-- the lever of the cab the driver is in sets the volume of the cab loudspeakers
	local driversPcm = pcm;
	for _, cab in ipairs(vehicle ~= nil and vehicle.cabs or {}) do
		driversPcm = cab:getModule(PCM) or driversPcm;
	end;
	local volume = driversPcm:_getFSVolume();
	pcm._kontrPitch = math.max(0, math.min(MP_Announcements.MAX_PITCH, pitch));
	for _, car in ipairs(composition:getVehicles()) do
		if flag(e.num, 1) then
			PCM.mpOriginalPlay(pcm, car, audio.COMPONENT_PIS, routes.BASE_PATH .. clip, nil);
		end;
		if flag(e.num, 2) then
			PCM.mpOriginalPlay(pcm, car, audio.COMPONENT_INT, routes.BASE_PATH_INT .. clip, nil);
		end;
		if flag(e.num, 4) then
			PCM.mpOriginalPlay(pcm, car, audio.COMPONENT_FS, routes.BASE_PATH_FS .. clip, volume);
		end;
	end;
	return true;
end;

function PLAY.mms(e, composition)
	local MMS = gesamt("MMS");
	if MMS == nil or MMS.mpOriginalPlay == nil then
		return false;
	end;
	if MP_Announcements.mmsClips == nil then
		MP_Announcements.mmsClips = gesamtClips({}, { MMS.ROUTES, MMS.AI_OUT_ANN_MAP, MMS.AI_END_ANN, MMS.AI_ZP_ANN, MMS_EXTRA_CLIPS }, nil, {});
	end;
	local any = moduleOf(composition, MMS, nil);
	local mms = any ~= nil and moduleOf(composition, MMS, any:_getLeadMMS()) or nil;
	if mms == nil or not MP_Announcements.mmsClips[e.text] then
		return false;
	end;
	MMS.mpOriginalPlay(mms, e.text, math.max(0, math.min(MP_Announcements.MAX_DELAY, e.num)));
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
	if play(e, composition, car ~= nil and car.vehicle or nil) then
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

--- The Gesamt mod may be loaded after this one: tried again until it is there.
function MP_Announcements.patchGesamt()
	local PCM = gesamt("PCM8000");
	if PCM ~= nil and PCM.mpOriginalPlay == nil and PCM._playAnnouncementComponentOnVehicle ~= nil then
		local original = PCM._playAnnouncementComponentOnVehicle;
		PCM.mpOriginalPlay = original;
		PCM._playAnnouncementComponentOnVehicle = function(self, vehicle, componentName, path, ...)
			local composition = vehicle:getTrainComposition();
			if silent(composition) then
				return true;		-- "played": else it is sounded in 2D
			end;
			local driving = drivingOf(composition);
			if driving ~= nil and path ~= nil and path ~= "" then
				noting(pcmPlays, driving, self, componentName, path);
			end;
			return original(self, vehicle, componentName, path, ...);
		end;
	end;
	local MMS = gesamt("MMS");
	if MMS ~= nil and MMS.mpOriginalPlay == nil and MMS._playAnnouncementAllChannels ~= nil then
		local original = MMS._playAnnouncementAllChannels;
		MMS.mpOriginalPlay = original;
		MMS._playAnnouncementAllChannels = function(self, ann, delay)
			local composition = self.vehicle:getTrainComposition();
			if silent(composition) then
				return true, nil;
			end;
			local driving = drivingOf(composition);
			if driving ~= nil and ann ~= nil and ann ~= "" then
				noting(mmsPlays, driving, self, ann, delay);
			end;
			return original(self, ann, delay);
		end;
	end;
end;

pcall(patchPIS);
pcall(patchSpeakers);
pcall(MP_Announcements.patchGesamt);
