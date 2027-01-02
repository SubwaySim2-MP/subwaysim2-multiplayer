--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/UBahnSimBerlin_Gesamt.lua
--
-- TEMPORARY patches of the map mod UBahnSimBerlin_Gesamt, until an update of it makes them
-- needless.
--
-- 1. A bug: MMS:updateAIDisplays (H97) calls methods that no longer exist. The map mod's ticker
--    calls it every frame for every H97 the game doesn't update itself, which floods the log
--    (7,600 to 38,000 errors a session) and lags the game. The function is switched off only once
--    it has failed exactly that way, as the map mod's own fix does (SVN r443). A map mod with the
--    fix, or with the display update rebuilt, stays as it is.
--
-- 2. Departure boards: the map's screens (USB_Daisy) say "Zugverspätung" only for a train that
--    stands at the platform. They now say it for a late train on its way too, from
--    MP_World.LATE_MARK, as the built-in boards do (Patches/Boards).
--
-- 3. No random faults of the H97 in multiplayer: the server doesn't know them, so nobody else
--    has them. The map mod draws them itself, at spawn and while driving, whatever the game's
--    setting says (that one is off: MP_GameMode, getRandomVehicleFaultLevel). Faults that
--    follow from what the driver does stay. To stay until the server decides the faults.
--
-- 4. Coupling and splitting trains only where the server has it planned for the player's train
--    (MP_Coupling): the map mod would do it wherever the timetable says so, put its own units into
--    the sidings beside the server's, and ask a player for what can't be done. To stay.
--
-- Patched mod code, to be checked after a map mod update:
--   DataTables/Vehicles/H97_01/MMS.lua (older releases: HN_N): MMS.updateAIDisplays
--   DataTables/Daisys/USB_Daisy.lua: update, and that it calls map:getPlatformDisplayData, then
--     setDisplayData and setDatafordouble for each row
--   DataTables/Vehicles/H97_01/HUnterbau.lua: HUnterbau._ensureSpawnFaults, _checkRuntimeFaults
--   Patches/USB_TrainCoupling.lua: handOverTrain, requestUncoupleFromCab, findStandingTrain,
--     TrainAIController.updateApproach (and its _usbOriginalUpdateApproach)
--   Patches/USB_CouplingTasks.lua: USB_TaskCoupleStanding.onTaskStarted, update; USB_TaskUncoupleUnits.onTaskStarted,
--     isCompleted; both leave out a task that is `skipped`
--   DataTables/Maps/USB_U8Units.lua: USB_U8Units.update; updateRadioCall, timer, UPDATE_INTERVAL, sidings
--
-- Remove a patch once every player has a map mod that does it itself.
--
--
-- Author:	divadsn
-- Date:	30/12/2026
--
--

MP_GesamtPatch = MP_GesamtPatch or {};

MP_GesamtPatch.MOD		= "UBahnSimBerlin_Gesamt";
MP_GesamtPatch.MISSING	= "_updateZZAInit";

local LATE_TEXT			= "Zugverspätung";
local NO_BOARDING_TEXT	= "Nicht einsteigen";	-- the screen's own, which comes first

--- A class of the map mod that has the method, or nil (mod not there, or the class not loaded
--- yet). Mods run in sandboxes; the game's globals, behind ours, hold them under the mod's name.
function MP_GesamtPatch.findClass(name, method)
	local meta = getmetatable(_G);
	local game = meta ~= nil and type(meta.__index) == "table" and meta.__index or _G;
	local mod = game[MP_GesamtPatch.MOD];
	local class = type(mod) == "table" and mod[name] or nil;
	return type(class) == "table" and class[method] ~= nil and class or nil;
end;

function MP_GesamtPatch.patch(class)
	if class.mpAIDisplaysGuarded then
		return;
	end;
	class.mpAIDisplaysGuarded = true;
	local original = class.updateAIDisplays;
	local broken = false;
	class.updateAIDisplays = function(self, dt)
		if broken then
			return;
		end;
		local ok, err = pcall(original, self, dt);
		if not ok then
			if string.find(tostring(err), MP_GesamtPatch.MISSING, 1, true) == nil then
				error(err, 0);		-- something else: not ours to hide
			end;
			broken = true;
			printf("[MP] Workaround: the far destination update of the H97 is broken in this version of %s, switched off.", MP_GesamtPatch.MOD);
		end;
	end;
end;

--- One update of a screen, with the rows of late trains labelled. The screen asks the map for a
--- row's destination and then fills that row, so both are listened to while it updates.
local function showLateTrains(screen, map, update, dt)
	local ownData, ownDouble = rawget(screen, "setDisplayData"), rawget(screen, "setDatafordouble");
	local ownDestination = rawget(map, "getPlatformDisplayData");
	local setData, setDouble, getDestination = screen.setDisplayData, screen.setDatafordouble, map.getPlatformDisplayData;
	local nextLate	= nil;	-- destination of a late train, for the row filled next
	local lateRows	= {};	-- row -> destination

	local function note(timetable, stopIndex, valid, line, destination, ...)
		nextLate = nil;
		if valid and MP_World:lateness(timetable, stopIndex) >= MP_World.LATE_MARK then
			nextLate = screen:stripLineSuffix(destination);
		end;
		return valid, line, destination, ...;
	end;
	map.getPlatformDisplayData = function(self, timetable, stopIndex, ...)
		return note(timetable, stopIndex, getDestination(self, timetable, stopIndex, ...));
	end;
	-- a late train's destination moves to the line below, above the delay
	screen.setDisplayData = function(self, row, line, destination, ...)
		if nextLate ~= nil then
			lateRows[row], nextLate, destination = nextLate, nil, "";
		end;
		return setData(self, row, line, destination, ...);
	end;
	screen.setDatafordouble = function(self, row, destination, ...)
		if destination == NO_BOARDING_TEXT then
			lateRows[row] = nil;
		end;
		return setDouble(self, row, destination, ...);
	end;

	local ok, err = pcall(update, screen, dt);
	rawset(screen, "setDisplayData", ownData);
	rawset(screen, "setDatafordouble", ownDouble);
	rawset(map, "getPlatformDisplayData", ownDestination);
	if not ok then
		error(err, 0);
	end;
	-- last, over whatever else the screen put there (the marker of a short train)
	for row, destination in pairs(lateRows) do
		setDouble(screen, row, destination, LATE_TEXT);
	end;
end;

function MP_GesamtPatch.patchDaisy(class)
	if class.mpLateTrains then
		return;
	end;
	class.mpLateTrains = true;
	local original = class.update;
	class.update = function(self, dt)
		local map = g_scenario ~= nil and g_scenario.map or nil;
		if map == nil or map.getPlatformDisplayData == nil then
			return original(self, dt);
		end;
		return showLateTrains(self, map, original, dt);
	end;
end;

--- The H97's underfloor equipment draws its faults in these two, for every train that isn't
--- AI controlled. The class stays patched for the Lua VM's life: singleplayer as the map mod.
function MP_GesamtPatch.patchFaults(class)
	if class.mpNoRandomFaults then
		return;
	end;
	class.mpNoRandomFaults = true;
	for _, name in ipairs({ "_ensureSpawnFaults", "_checkRuntimeFaults" }) do
		local original = class[name];
		if original ~= nil then
			class[name] = function(self, ...)
				if not MP_GameMode.isMultiplayerScenario(g_scenario) then
					return original(self, ...);
				end;
			end;
		end;
	end;
end;

local function isMultiplayer()
	return MP_GameMode.isMultiplayerScenario(g_scenario);
end;

--- Who couples and splits what (USB_TrainCoupling), also when the game's AI drives the player's train.
function MP_GesamtPatch.patchCoupling(class)
	if class.mpCoupling then
		return;
	end;
	class.mpCoupling = true;
	local handOverTrain, requestUncouple = class.handOverTrain, class.requestUncoupleFromCab;
	local findStandingTrain = class.findStandingTrain;

	class.handOverTrain = function(standing, continuing, ...)
		handOverTrain(standing, continuing, ...);
		if isMultiplayer() then
			MP_Coupling:onSplit(standing, continuing);
		end;
	end;

	class.requestUncoupleFromCab = function(cab, ...)
		if not isMultiplayer() or MP_Coupling.uncoupling then
			return requestUncouple(cab, ...);
		end;
		local may, message = MP_Coupling:maySplit(cab);
		if not may then
			MP_GameMode.refuseCoupling(message);
			return false;
		end;
		MP_Coupling.uncoupling = true;		-- past Patches/Coupling
		local ok, result = pcall(requestUncouple, cab, ...);
		MP_Coupling.uncoupling = nil;
		if not ok then
			error(result, 0);
		end;
		return result;
	end;

	-- never another train that stands in the siding: only the unit the server has planned
	class.findStandingTrain = function(...)
		local other, distance, direction = findStandingTrain(...);
		if isMultiplayer() and other ~= nil and (MP_Coupling.unit == nil or MP_Coupling.unit.composition ~= other) then
			return nil, -1, 0;
		end;
		return other, distance, direction;
	end;

	local original = TrainAIController._usbOriginalUpdateApproach;
	if original ~= nil then
		local updateApproach = TrainAIController.updateApproach;
		TrainAIController.updateApproach = function(controller, ...)
			if isMultiplayer() and not MP_Coupling:plansFor(controller.trainComposition, controller.timetable, controller.currentStopIndex) then
				return original(controller, ...);
			end;
			return updateApproach(controller, ...);
		end;
	end;
end;

--- The player's tasks (USB_CouplingTasks): left out where there is nothing to do, so that nobody is
--- stuck with one.
function MP_GesamtPatch.patchCouplingTasks(couple, uncouple)
	if couple.mpCoupling then
		return;
	end;
	couple.mpCoupling = true;
	local function isLeftOut(task, change)
		return isMultiplayer() and not MP_Coupling:plansAt(task.timetable, task.stopIndex, change);
	end;
	for class, change in pairs({ [couple] = MP_Coupling.COUPLE, [uncouple] = MP_Coupling.SPLIT }) do
		local onTaskStarted = class.onTaskStarted;
		class.onTaskStarted = function(task, ...)
			if isLeftOut(task, change) then
				task.skipped = true;
				return;
			end;
			return onTaskStarted(task, ...);
		end;
	end;
	-- it may be off while the task is on: the server did it, or the plan has changed
	local update, isCompleted = couple.update, uncouple.isCompleted;
	couple.update = function(task, ...)
		if task.skipped then
			return;
		end;
		if isMultiplayer() and task.otherVehicle == nil and MP_Coupling.unit == nil and not isLeftOut(task, MP_Coupling.COUPLE) then
			return;		-- the unit isn't there yet: a train that stands would be done with the task
		end;
		update(task, ...);
		if not task.coupled and isMultiplayer() then
			-- a train that stands and has no unit ahead is done with the task, also one that touches it
			-- (driven into it too fast): here the unit is still to be coupled
			task.skipped = isLeftOut(task, MP_Coupling.COUPLE) or task.skipped and MP_Coupling.unit == nil;
		end;
	end;
	uncouple.isCompleted = function(task, ...)
		if isCompleted(task, ...) then
			return true;
		end;
		if isLeftOut(task, MP_Coupling.SPLIT) then
			task.skipped = true;
		end;
		return task.skipped == true;
	end;
end;

--- The units the map mod puts into the sidings by itself (USB_U8Units). Its radio call stays, for a
--- train that is to couple or split.
function MP_GesamtPatch.patchUnits(class)
	if class.mpCoupling then
		return;
	end;
	class.mpCoupling = true;
	local update = class.update;
	class.update = function(units, dt, ...)
		if not isMultiplayer() then
			return update(units, dt, ...);
		end;
		for composition in pairs(units.sidings or {}) do		-- put there before this
			units.sidings[composition] = nil;
			if not composition.killPending and composition.mpTrainId == nil and not MP_Coupling:isPart(composition)
				and not composition:getIsPlayerInCab() then
				composition:destroy(true);
			end;
		end;
		units.timer = (units.timer or 0) - dt;
		if units.timer <= 0 then
			units.timer = class.UPDATE_INTERVAL or 2;
			if MP_Coupling:isPlanned() then
				units:updateRadioCall();
			end;
		end;
	end;
end;

--- The classes appear when the map is loaded, and a new map is a new Lua VM.
function MP_GesamtPatch:updateNoPause(dt)
	if not self.done then
		local class = self.findClass("MMS", "updateAIDisplays");
		if class ~= nil then
			self.done = true;
			self.patch(class);
		end;
	end;
	if not self.boardsDone then
		local class = self.findClass("USB_Daisy", "update");
		if class ~= nil then
			self.boardsDone = true;
			self.patchDaisy(class);
		end;
	end;
	if not self.faultsDone then
		local class = self.findClass("HUnterbau", "_checkRuntimeFaults");
		if class ~= nil then
			self.faultsDone = true;
			self.patchFaults(class);
		end;
	end;
	if not self.couplingDone then
		local coupler = MP_Coupling ~= nil and self.findClass("USB_TrainCoupling", "handOverTrain") or nil;
		if coupler ~= nil then
			self.couplingDone = true;
			self.patchCoupling(coupler);
			local couple, uncouple = self.findClass("USB_TaskCoupleStanding", "update"), self.findClass("USB_TaskUncoupleUnits", "isCompleted");
			if couple ~= nil and uncouple ~= nil then
				self.patchCouplingTasks(couple, uncouple);
			end;
			local units = self.findClass("USB_U8Units", "updateRadioCall");
			if units ~= nil then
				self.patchUnits(units);
			end;
		end;
	end;
end;

MP_Gate.addListener(MP_GesamtPatch);
