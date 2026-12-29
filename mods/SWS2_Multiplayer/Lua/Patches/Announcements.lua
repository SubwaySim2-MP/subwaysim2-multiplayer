--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/Announcements.lua
--
-- The driver's announcements are noted, the puppet's own are silent.
--
-- Patched game code, to be checked after a game update:
--   PIS: enqueueAnnouncement, _playNextAudio, stopAnnouncementAudio
--   AnnouncementData: resolve; AnnouncementSpeakers: playOnTrain, _playNext, _stopChannel
--   AudioComponent: set*Parameter, clearObjectArrayParameter; SceneComponent: setActive (native)
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_Announcements ~= nil and MP_Announcements.internal ~= nil then

local log = MP_Announcements.internal.log;
local drivingOf = MP_Announcements.internal.drivingOf;
local silent = MP_Announcements.internal.silent;
local remember = MP_Announcements.internal.remember;
local announcing = MP_Announcements.internal.announcing;
local enqueued = MP_Announcements.internal.enqueued;
local ENGINE = MP_Announcements.internal.ENGINE;
local known = MP_Announcements.internal.known;
local playing = MP_Announcements.internal.playing;
local isName = MP_Announcements.internal.isName;
local deviceStarts = MP_Announcements.internal.deviceStarts;
local judged = MP_Announcements.internal.judged;
local isTaken = MP_Announcements.internal.isTaken;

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
		-- patched already: the game's own functions, into the table MP_Announcements holds
		for name, original in pairs(AudioComponent ~= nil and AudioComponent.mpOriginals or {}) do
			ENGINE[name] = original;
		end;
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

end;
