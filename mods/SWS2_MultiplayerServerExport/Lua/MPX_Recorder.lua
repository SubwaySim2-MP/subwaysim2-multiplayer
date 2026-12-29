--
--
-- SubwaySim 2 Multiplayer
-- Module MPX_Recorder.lua
--
-- Records what the AI trains of a singleplayer Sandbox game do, to compare it with the
-- dedicated server's traffic (mp-compare). Ctrl+Shift+R starts and stops it. Just watch
-- meanwhile: a train the player drives or holds up runs differently.
--
-- Files in Documents\My Games\SubwaySim 2\, a new part every PART_MINUTES of world time:
--   MP_Record_<map>_<date>_<time>_<part>.lua     (the PC's clock: a game may start at the same
--                                                time as the last one)
-- One JSON value per line: first the header (an object), then the records (arrays):
--   ["on",    t, train, trip, stop, place, metres long, segment, distance]
--       a train appears, or is there when the recording starts
--   ["fail",  t, trip, stop, place, reason]          no room for it (once: the game tries again)
--   ["off",   t, train, trip]                        it is gone
--   ["arr",   t, train, trip, stop, place, segment, distance]    it stands at a stop
--   ["dep",   t, train, trip, stop]                  it starts to move
--   ["route", t, train, trip, signal, target, aspect, km/h]      a signal shows its route
--   ["pass",  t, train, trip, signal, aspect, km/h]  its first bogie passes a main signal
--   ["lim",   t, train, trip, segment, distance, signal, sign, temporary, track, vehicle, virtual]
--       its speed limits, km/h, when one changes (999: none)
--   ["at",    t, train, trip, segment, distance, km/h, virtual]
--       every SAMPLE_SECONDS while it drives, and on every new segment
--   ["player", t, train, trip]                       a player drives it: not compared
--   ["end",   t]
-- t: minutes since midnight of the header's date. trip: the game's timetable id with its
-- date. stop: its number in the timetable. signal: its id in the map export. virtual: 1 for
-- a train without bodies (far away), whose track limit the game doesn't keep up to date.
--
-- The server's side writes the same records (mp-server/src/world/recorder.rs).
--
--
-- Author:	divadsn
-- Date:	26/12/2026
--
--

MPX_Recorder = MPX_Recorder or {};

MPX_Recorder.VERSION = 1;

local PART_MINUTES		= 5;		-- min of world time per file
local SAMPLE_SECONDS	= 5;		-- s of world time between two places of a driving train
local JUMP_SECONDS		= 30;		-- s: more than that in one frame, and the time was changed
local MOVING			= 0.1;		-- m/s
local NONE				= 999;		-- km/h: no limit

local floor, format = math.floor, string.format;

local function log(fmt, ...)
	printf("[MPX] [Recorder] " .. fmt, ...);
end;

local function encode(value)
	return MPX_Json.encodeSorted(value);
end;

-- ---------------------------------------------------------------------------
-- the game's objects
-- ---------------------------------------------------------------------------

local function environment()
	return g_scenario ~= nil and g_scenario.environment or nil;
end;

--- the game's id of a trip, as the server builds it (Timetable::game_key, with the date)
local function tripId(timetable)
	return timetable ~= nil and tostring(timetable:getLatestUniqueId()) or "";
end;

local function placeOf(stop)
	if stop == nil or stop.station == nil then
		return "";
	end;
	return format("%s/%s", tostring(stop.station.nameShort), tostring(stop.platform));
end;

--- false for a stop off the map (platform 99): the trains don't get there
local function isOnMap(stop)
	return stop ~= nil and stop.station ~= nil and stop.station:getPlatform(stop.platform) ~= nil;
end;

--- the signal's id as the map export writes it (MPX_MapExport)
local function signalId(signal)
	return signal ~= nil and tostring(signal.persistentId) or "";
end;

local function shownBy(signal)
	return tostring(signal.currentAspect or ""), signal:getSpeedLimit() or NONE;
end;

-- ---------------------------------------------------------------------------
-- records
-- ---------------------------------------------------------------------------

--- world time in minutes since midnight of the header's date
function MPX_Recorder:time()
	return (environment():getOSTime() - self.midnight) / 60;
end;

function MPX_Recorder:write(kind, ...)
	local line = { kind, floor(self:time() * 1000 + 0.5) / 1000, ... };
	for n = 1, select("#", ...) + 2 do
		if line[n] == nil then
			line[n] = "";
		elseif type(line[n]) == "number" then
			line[n] = floor(line[n] * 1000 + 0.5) / 1000;
		end;
	end;
	table.insert(self.lines, encode(line));
	self.count = self.count + 1;
end;

--- An error in here must never reach the game: it is logged once per place.
function MPX_Recorder:safely(what, fn, ...)
	local ok, err = pcall(fn, ...);
	if not ok and not self.warned[what] then
		self.warned[what] = true;
		self.errors = self.errors + 1;
		log("Error (%s): %s", what, tostring(err));
	end;
end;

function MPX_Recorder:savePart()
	self.part = self.part + 1;
	self.partFrom = self:time();
	local name = format("%s_%03d", self.name, self.part);
	if not File.saveSettings(name, self.head .. "\n" .. table.concat(self.lines, "\n") .. "\n") then
		log("Saving %s.lua failed", name);
	end;
	self.lines = {};
end;

-- ---------------------------------------------------------------------------
-- trains
-- ---------------------------------------------------------------------------

function MPX_Recorder:entry(composition)
	local train = self.trains[composition];
	if train == nil then
		self.lastTrain = self.lastTrain + 1;
		train = { id = self.lastTrain, trip = "" };
		self.trains[composition] = train;
	end;
	return train;
end;

--- km/h by type, as the game keeps them
local function limitsOf(composition)
	local limits = composition.speedLimits;
	local function limit(limitType)
		return limits[limitType] or NONE;
	end;
	return limit(SpeedLimitType.Signal), limit(SpeedLimitType.Sign), limit(SpeedLimitType.TempSign),
		limit(SpeedLimitType.TrackElement), limit(SpeedLimitType.Vehicle);
end;

function MPX_Recorder:watchTrain(composition, now)
	local controller = composition.aiController;
	local timetable = controller ~= nil and controller.timetable or nil;
	if not composition:getIsAIControlled() or timetable == nil then
		local known = self.trains[composition];
		if known ~= nil and not known.player and not composition:getIsAIControlled() then
			known.player = true;
			self:write("player", known.id, known.trip);
		end;
		return;
	end;
	local train = self:entry(composition);
	train.player = false;
	train.seen = self.round;
	local segment, distance = composition:getTrainFront(nil, true);
	local index, stop = controller.currentStopIndex, controller.currentStop;
	if train.timetable ~= timetable then
		train.timetable, train.trip = timetable, tripId(timetable);
	end;
	if not train.on then
		train.on = true;
		self:write("on", train.id, train.trip, index, placeOf(stop), composition:getLength(), segment, distance);
	end;

	-- stops: standing there (a stop it only passes is none)
	local speed = composition:getCurrentSpeed(true) or 0;
	local phase = controller.currentStopPhase or 0;
	if phase > TAIC_StopPhase.approaching and (train.atTimetable ~= timetable or train.atIndex ~= index) then
		train.atTimetable, train.atIndex = timetable, index;
		train.stands = stop ~= nil and (stop.stopAtStation ~= false or stop.turnAround == true) and speed <= MOVING and isOnMap(stop);
		if train.stands then
			self:write("arr", train.id, train.trip, index, placeOf(stop), segment, distance);
			train.standsTrip = train.trip;
		end;
	end;
	if train.stands and speed > MOVING then
		train.stands = false;
		self:write("dep", train.id, train.standsTrip, train.atIndex);
	end;

	-- limits
	local virtual = composition.isVirtual and 1 or 0;
	local signal, sign, temporary, track, vehicle = limitsOf(composition);
	if signal ~= train.signal or sign ~= train.sign or temporary ~= train.temporary or track ~= train.track
			or vehicle ~= train.vehicle or virtual ~= train.virtual then
		train.signal, train.sign, train.temporary, train.track, train.vehicle, train.virtual = signal, sign, temporary, track, vehicle, virtual;
		self:write("lim", train.id, train.trip, segment, distance, signal, sign, temporary, track, vehicle, virtual);
	end;

	-- its way
	if speed > MOVING and (segment ~= train.segment or now - (train.sampled or 0) >= SAMPLE_SECONDS / 60) then
		train.segment, train.sampled = segment, now;
		self:write("at", train.id, train.trip, segment, distance, speed * 3.6, virtual);
	end;
end;

function MPX_Recorder:watch()
	local now = self:time();
	if math.abs(now - self.last) * 60 > JUMP_SECONDS then
		self:stop("the time of the game was changed");
		return;
	end;
	if now == self.last then
		return;			-- paused
	end;
	self.last = now;
	self.round = self.round + 1;
	for composition in pairs(g_controlCenter.trainCompositions) do
		if not composition.killPending then
			self:safely("train", self.watchTrain, self, composition, now);
		end;
	end;
	for composition, train in pairs(self.trains) do
		if g_controlCenter.trainCompositions[composition] == nil or composition.killPending then
			self.trains[composition] = nil;
			if train.on then
				self:write("off", train.id, train.trip);
			end;
		end;
	end;
	if now - self.partFrom >= PART_MINUTES then
		self:savePart();
	end;
end;

-- ---------------------------------------------------------------------------
-- hooks, only while recording
-- ---------------------------------------------------------------------------

--- Replaces object[name] by wrapper(original) until the recording ends.
function MPX_Recorder:hook(object, name, wrapper)
	if object == nil or object[name] == nil then
		log("%s not found: not recorded", name);
		return;
	end;
	local original = object[name];
	table.insert(self.hooks, { object = object, name = name, own = rawget(object, name) });
	object[name] = wrapper(original);
end;

function MPX_Recorder:unhook()
	for n = #self.hooks, 1, -1 do
		local hook = self.hooks[n];
		hook.object[hook.name] = hook.own;
	end;
	self.hooks = {};
end;

function MPX_Recorder:installHooks()
	local recorder = self;
	local controlCenter = g_controlCenter;

	-- trains that find no room, and what was in their way
	local function reason(name, text)
		self:hook(controlCenter, name, function(original)
			return function(...)
				local result = original(...);
				if not result then
					recorder.refused = text;
				end;
				return result;
			end;
		end);
	end;
	reason("_spawn_checkOtherCompositions", "a train stands there");
	reason("_spawn_checkLocks", "the track is locked");
	reason("_spawn_lockPlatformRoute", "no route into the platform");
	self:hook(controlCenter, "_spawnTrainForTimetableAsync", function(original)
		return function(cc, timetable, stopIndex, ...)
			recorder.refused = nil;
			local composition = original(cc, timetable, stopIndex, ...);
			if composition == nil then
				recorder:safely("spawn", function()
					local trip, why = tripId(timetable), recorder.refused or "no cars with free numbers";
					local key = format("%s|%s|%s", trip, tostring(stopIndex), why);
					if not recorder.failed[key] then
						recorder.failed[key] = true;
						recorder:write("fail", trip, stopIndex, placeOf(timetable:getStop(stopIndex)), why);
					end;
				end);
			end;
			return composition;
		end;
	end);

	-- a route is set and its signal shows it
	self:hook(RouteSection, "onRouteSet", function(original)
		return function(section, restored, ...)
			local result = original(section, restored, ...);
			if not restored then
				recorder:safely("route", function()
					local composition = section.trainComposition or section.trip ~= nil and section.trip.trainComposition or nil;
					local train = composition ~= nil and recorder.trains[composition] or nil;
					if train ~= nil and train.on and section.sourceTrigger ~= nil and section.sourceTrigger.signal ~= nil then
						local signal = section.sourceTrigger.signal;
						local target = section.targetTrigger ~= nil and section.targetTrigger.signal or nil;
						recorder:write("route", train.id, train.trip, signalId(signal), signalId(target), shownBy(signal));
					end;
				end);
			end;
			return result;
		end;
	end);

	-- a train passes a main signal (its limits follow in the same frame)
	for _, name in ipairs({ "onPassedSignal", "onPassedStopSignal" }) do
		self:hook(TrainComposition, name, function(original)
			return function(composition, signal, ...)
				recorder:safely("signal", function()
					local train = recorder.trains[composition];
					if train ~= nil and train.on then
						recorder:write("pass", train.id, train.trip, signalId(signal), shownBy(signal));
					end;
				end);
				return original(composition, signal, ...);
			end;
		end);
	end;
end;

-- ---------------------------------------------------------------------------
-- start and stop
-- ---------------------------------------------------------------------------

function MPX_Recorder.isRunning()
	return MPX_Recorder.running == true;
end;

function MPX_Recorder:start()
	local env = environment();
	local date = env:getOSDate();
	self.midnight	= env:getMidnightOSTime();
	self.lines		= {};
	self.hooks		= {};
	self.trains		= {};
	self.warned		= {};
	self.failed		= {};		-- trip, stop and reason already recorded
	self.errors, self.count, self.part, self.round, self.lastTrain = 0, 0, 0, 0, 0;
	local now = self:time();
	self.last, self.partFrom, self.from = now - 1e-6, now, now;
	-- the server's simulation starts when the game did
	local session = self.sessionTime ~= nil and (self.sessionTime - self.midnight) / 60 or now;
	local mapName = tostring(g_scenario.mapName or "");
	self.name = format("MP_Record_%s_%s", mapName:gsub("[^%w_%-]", "_"), os.date("%Y%m%d_%H%M%S"));
	self.head = encode({
		format		= "SWS2_Multiplayer.recording",
		version		= MPX_Recorder.VERSION,
		source		= "singleplayer",
		exporter	= MPX_Main.VERSION,
		mapName		= mapName,
		date		= format("%04d-%02d-%02d", date.year, date.month, date.day),
		sessionStart = session,
		from		= now,
		density		= GameplaySettings ~= nil and GameplaySettings.aiLinesDensity or 3,
		savegame	= g_scenario.isSavegame == true,
	});
	self.running = true;
	self:installHooks();
	MPX_Main.notify("Recording the AI trains (Ctrl+Shift+R stops it). Just watch: don't drive, and don't change the time.");
	if now - session > 1 then
		MPX_Main.notify("The game started %d min before: start the recording right at the beginning for the best comparison.", now - session);
	end;
end;

function MPX_Recorder:stop(why)
	if not self.running then
		return;
	end;
	self.running = false;
	self:unhook();
	table.insert(self.lines, encode({ "end", floor(self.last * 1000 + 0.5) / 1000 }));
	self:savePart();
	MPX_Main.notify("Recording ended%s: %d min, %d records, %d errors, %d files %s_*.lua in My Games\\SubwaySim 2. Compare it with: mp-compare",
		why ~= nil and " (" .. why .. ")" or "", self.last - self.from, self.count, self.errors, self.part, self.name);
	self.trains = {};
	if why ~= nil then
		self.sessionTime, self.lastTime = environment():getOSTime(), nil;
	end;
end;

--- A new Sandbox game: its trains appear at this time.
function MPX_Recorder:onControlCenterInitialized(controlCenter)
	if self.running then
		self.running = false;			-- the old game is gone, its last part too
		self:unhook();
	end;
	local env = environment();
	self.sessionTime = env ~= nil and env:getOSTime() or nil;
	self.lastTime = self.sessionTime;
end;

--- When the time is changed, the game removes its AI trains and starts anew with others
--- (ControlCenter.onDaytimeChanged).
function MPX_Recorder:watchSession()
	local env = environment();
	if env == nil or g_controlCenter == nil then
		self.sessionTime, self.lastTime = nil, nil;
		return;
	end;
	local time = env:getOSTime();
	if self.sessionTime == nil or self.lastTime ~= nil and math.abs(time - self.lastTime) > JUMP_SECONDS then
		self.sessionTime = time;
	end;
	self.lastTime = time;
end;

function MPX_Recorder:toggle()
	if self.running then
		self:stop();
		return;
	end;
	local reason = MPX_Main.whyNot();
	if reason ~= nil then
		MPX_Main.notify("Cannot record: %s.", reason);
		return;
	end;
	self:start();
end;

function MPX_Recorder:updateNoPause(dt)
	if Input ~= nil and MPX_Main.modifiersDown() and Input.getKeyDown("R") then
		self:toggle();
	end;
	if not self.running then
		self:watchSession();
		return;
	end;
	if g_controlCenter == nil or environment() == nil then
		self.running = false;			-- the game was left
		self:unhook();
		return;
	end;
	local ok, err = pcall(self.watch, self);
	if not ok then
		log("Error: %s", tostring(err));
		self:stop("an error, see the log");
	end;
end;

EventManager.addModListener(MPX_Recorder);

log("Ctrl+Shift+R in a Sandbox game records the AI trains for a comparison with the dedicated server.");
