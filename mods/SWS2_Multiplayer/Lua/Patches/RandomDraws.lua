--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/RandomDraws.lua
--
-- Server trains get the server's car types, numbers, course number and driver.
--
-- Patched game code, to be checked after a game update:
--   MultipleUnit: drawRandomNumber, getFreeNumberCount; VehicleNumber: drawRandomNumber; Utils: drawRandom
--   SSB_KMCounter: _drawStartKm; Player: getRandomDriverCharacter; math.random (swapped for a call)
--   TrainComposition: resetCourseNumber; BaseCab: updateCharacterVisibility (on the instances)
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_Identity ~= nil and MP_Identity.internal ~= nil then

local gameGlobal = MP_Identity.internal.gameGlobal;
local take = MP_Identity.internal.take;

--- Runs func(...) while math.random is seeded with `text`. Returns as pcall.
function MP_Identity.seeded(text, func, ...)
	local gameMath = gameGlobal("math");
	local random = gameMath.random;
	gameMath.random = MP_Identity.generator(text);
	local result = { pcall(func, ...) };
	gameMath.random = random;
	return unpack(result, 1, 4);
end;

function MP_Identity.mpTrainOf(vehicle)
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
			local trainId = MP_Identity.mpTrainOf(self.vehicle);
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

end;
