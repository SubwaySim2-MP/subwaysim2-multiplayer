--
--
-- SWS2_Multiplayer
-- Module MP_Identity.lua
--
--
-- What a train is, alike for every player. The game draws a lot by chance when it creates
-- a train: the car types of a mixed composition (pool vehicles), the car numbers, the
-- driver figure, the km counter. Here the server decides (TRAIN_SPAWN):
--   cars		the draws, in the game's order (left to right), one per line:
--				  pick=<car type>		for a pool vehicle (ControlCenter:getCompositionVehicleList)
--				  unit=<number>			of a multiple unit (MultipleUnit.drawRandomNumber)
--				  car:<pool>=<number>	of a car with a number of its own (VehicleNumber)
--   course		the course number (Umlauf); each game would work out its own from its own
--				dispatching, which can differ (0: unknown, the game's)
-- Everything else drawn while a train is created comes from a generator seeded with the
-- train's id: the same for all players, and again when the train is created anew.
--

MP_Identity = MP_Identity or {};
MP_Identity.stats = MP_Identity.stats or { drawn = 0, own = 0 };

local function log(fmt, ...)
	MP_Net.log("[Identity] " .. fmt, ...);
end;

--- the game's own global (mods run in a sandbox)
local function gameGlobal(name)
	local mt = getmetatable(_G);
	local game = mt ~= nil and mt.__index or nil;
	local value = type(game) == "table" and game[name] or nil;
	if value ~= nil then
		return value;
	end;
	return _G[name];
end;

--- "pick=A\nunit=538\ncar:HOCHBAHN=419" -> { pick = { "A" }, unit = { "538" }, ["car:HOCHBAHN"] = { "419" } }
function MP_Identity.parse(cars)
	local queues = {};
	for key, value in string.gmatch(cars or "", "([^\n]+)=([^=\n]*)") do
		queues[key] = queues[key] or {};
		table.insert(queues[key], value);
	end;
	return queues;
end;

local MODULUS = 2147483647;

function MP_Identity.hash(text)
	local h = 7;
	for i = 1, #text do
		h = (h * 31 + string.byte(text, i)) % MODULUS;
	end;
	-- stir: similar texts must not give similar numbers
	for _ = 1, 3 do
		h = (h * (h % 4096 + 16807) + 11) % MODULUS;
	end;
	return h;
end;

--- A stand-in for math.random with its own seed.
function MP_Identity.generator(text)
	local state = MP_Identity.hash(text) % (MODULUS - 1) + 1;
	return function(low, high)
		state = state * 16807 % MODULUS;
		local value = (state - 1) / (MODULUS - 1);
		if low == nil then
			return value;
		end;
		if high == nil then
			low, high = 1, low;
		end;
		return low + math.floor(value * (high - low + 1));
	end;
end;

--- Runs func(...) while math.random is seeded with `text`. Returns as pcall.
function MP_Identity.seeded(text, func, ...)
	local gameMath = gameGlobal("math");
	local random = gameMath.random;
	gameMath.random = MP_Identity.generator(text);
	local result = { pcall(func, ...) };
	gameMath.random = random;
	return unpack(result, 1, 4);
end;

--- Creates a server train's composition: func(...) with the server's draws. As pcall.
function MP_Identity.create(train, func, ...)
	MP_Identity.install();
	MP_Identity.queues = MP_Identity.parse(train.cars);
	local result = { MP_Identity.seeded("train " .. tostring(train.id), func, ...) };
	MP_Identity.queues = nil;
	return unpack(result, 1, 4);
end;

--- The server's next draw of a kind if `isValid` accepts it, else nil (the game draws).
local function take(key, isValid)
	local queues = MP_Identity.queues;
	if queues == nil then
		return nil;
	end;
	local value = queues[key] ~= nil and table.remove(queues[key], 1) or nil;
	if value ~= nil and isValid(value) then
		MP_Identity.stats.drawn = MP_Identity.stats.drawn + 1;
		return value;
	end;
	MP_Identity.stats.own = MP_Identity.stats.own + 1;
	if value ~= nil then
		log("The server's %s %s does not fit this game's data", key, value);
	end;
	return nil;
end;

local function mpTrainOf(vehicle)
	local composition = vehicle ~= nil and vehicle.getTrainComposition ~= nil and vehicle:getTrainComposition() or nil;
	return composition ~= nil and composition.mpTrainId or nil;
end;

--- Wraps the game's draws; outside of a server train they work as before.
function MP_Identity.install()
	if MP_Identity.installed then
		return;
	end;
	MP_Identity.installed = true;

	local drawUnit = MultipleUnit.drawRandomNumber;
	MultipleUnit.drawRandomNumber = function(dataTable, ...)
		return take("unit", function(value)
			local number = tonumber(value);
			return number ~= nil and number >= dataTable.numberPoolMin and number <= dataTable.numberPoolMax;
		end) or drawUnit(dataTable, ...);
	end;

	-- the server chose the car type: it must not be left out because its numbers seem used up here
	local getFreeNumberCount = MultipleUnit.getFreeNumberCount;
	MultipleUnit.getFreeNumberCount = function(...)
		local count = getFreeNumberCount(...);
		if MP_Identity.queues ~= nil and next(MP_Identity.queues.pick or {}) ~= nil then
			return math.max(count, 1);
		end;
		return count;
	end;

	local drawCar = VehicleNumber.drawRandomNumber;
	VehicleNumber.drawRandomNumber = function(self, poolName, poolNumbers, ...)
		return take("car:" .. tostring(poolName), function(value)
			for _, number in ipairs(poolNumbers) do
				if tostring(number) == value then
					return true;
				end;
			end;
			return false;
		end) or drawCar(self, poolName, poolNumbers, ...);
	end;

	-- only used for pool vehicles while a composition is created
	local drawRandom = Utils.drawRandom;
	Utils.drawRandom = function(tbl, ...)
		return take("pick", function(value) return tbl[value] ~= nil; end) or drawRandom(tbl, ...);
	end;

	-- drawn when the car gets its body, i.e. when the first player comes near
	if SSB_KMCounter ~= nil and SSB_KMCounter._drawStartKm ~= nil then
		local drawStartKm = SSB_KMCounter._drawStartKm;
		SSB_KMCounter._drawStartKm = function(self, ...)
			local trainId = mpTrainOf(self.vehicle);
			if trainId == nil then
				return drawStartKm(self, ...);
			end;
			local unit = self.vehicle:getMultipleUnit();
			local number = unit ~= nil and unit:getNumber() or self.vehicle:getVehicleNumber();
			local ok, km = MP_Identity.seeded("km " .. tostring(number), drawStartKm, self, ...);
			return ok and km or drawStartKm(self, ...);
		end;
	end;

	-- the driver figure of an AI train: one per train, the same in both cabs. The choice
	-- does not depend on the order of the characters, nor (mostly) on which are installed.
	local getDriver = Player.getRandomDriverCharacter;
	Player.getRandomDriverCharacter = function(self, ...)
		local trainId = MP_Identity.driverOf;
		if trainId ~= nil then
			local best, bestHash;
			for _, character in pairs(gameGlobal("g_contentManager"):getDataTables("character")) do
				if character.isDriver then
					local hash = MP_Identity.hash("driver " .. tostring(trainId) .. " " .. tostring(character.contentName));
					if best == nil or hash > bestHash then
						best, bestHash = character, hash;
					end;
				end;
			end;
			if best ~= nil then
				return best, best.data;
			end;
		end;
		return getDriver(self, ...);
	end;
end;

--- After the composition was created: its course number and driver figure.
function MP_Identity.apply(train, composition)
	if (train.course or 0) > 0 then
		composition.courseNumber = train.course;
		composition.resetCourseNumber = function()		-- a player takes it over: still the same course
			composition.courseNumber = train.course;
		end;
	end;
	for direction = 1, -1, -2 do
		local cab = composition.getCabForDirection ~= nil and composition:getCabForDirection(direction) or nil;
		if type(cab) == "table" and cab.updateCharacterVisibility ~= nil and not cab.mpDriver then
			cab.mpDriver = true;
			local update = cab.updateCharacterVisibility;
			cab.updateCharacterVisibility = function(...)
				local before = MP_Identity.driverOf;
				MP_Identity.driverOf = train.id;
				local ok, err = pcall(update, ...);
				MP_Identity.driverOf = before;
				if not ok then
					error(err, 0);
				end;
			end;
		end;
	end;
end;

--- The course number of a timetable a server train runs now or later (menus, tasks), or nil.
function MP_Identity.courseOf(timetable)
	local train = MP_World:trainForTimetable(timetable) or MP_World.laterTimetables[timetable];
	return train ~= nil and (train.course or 0) > 0 and train.course or nil;
end;
