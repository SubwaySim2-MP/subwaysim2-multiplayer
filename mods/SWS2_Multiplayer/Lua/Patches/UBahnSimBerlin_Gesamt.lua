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
-- Patched mod code, to be checked after a map mod update:
--   DataTables/Vehicles/H97_01/MMS.lua (older releases: HN_N): MMS.updateAIDisplays
--   DataTables/Daisys/USB_Daisy.lua: update, and that it calls map:getPlatformDisplayData, then
--     setDisplayData and setDatafordouble for each row
--   DataTables/Vehicles/H97_01/HUnterbau.lua: HUnterbau._ensureSpawnFaults, _checkRuntimeFaults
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
end;

MP_Gate.addListener(MP_GesamtPatch);
