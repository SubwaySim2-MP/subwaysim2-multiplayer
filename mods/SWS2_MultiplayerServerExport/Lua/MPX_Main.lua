--
--
-- SubwaySim 2 Multiplayer
-- Module MPX_Main.lua
--
-- Server data export for the SWS2_Multiplayer dedicated server.
--
-- Start a Sandbox game on the map, wait until it has loaded, press Ctrl+Shift+E.
-- The export writes two files to Documents\My Games\SubwaySim 2\:
--   MP_Map_<map>.lua   the track network (MPX_MapExport)
--   MP_Data_<map>.lua  stations, timetables, day plans, compositions, interlockings
--                      (MPX_GameData)
-- Both hold JSON despite the extension (File.saveSettings always appends .lua).
-- Copy both into the server's data folder: the server then needs no game files.
-- Redo the export after a game, DLC or mod update.
--
-- The launcher can also ask for it: MP_Launch.lua with mode = "export" starts the
-- export once the Sandbox game has loaded.
--
--
-- Author:	divadsn
-- Date:	19/12/2026
--
--

MPX_Main = MPX_Main or {};

MPX_Main.VERSION = "0.9.5";

local function log(fmt, ...)
	printf("[MPX] " .. fmt, ...);
end;

--- shows a message on screen and in the log
function MPX_Main.notify(text, ...)
	if select("#", ...) > 0 then
		text = string.format(text, ...);
	end;
	log("%s", text);
	if g_scenario ~= nil and g_scenario.playMessage ~= nil then
		pcall(g_scenario.playMessage, g_scenario, { { transcript = "[Server export] " .. text } });
	end;
end;

local function safeName(name)
	return (tostring(name):gsub("[^%w_%-]", "_"));
end;

--- The game's sandbox classes: SubwaySim 2's own (SSB_ScenarioSandboxMode, derived from
--- SSB_BaseScenario, not from the engine's ScenarioSandboxMode) and the engine's one.
local SANDBOX_CLASSES = { "SSB_ScenarioSandboxMode", "ScenarioSandboxMode" };

local function isSandbox()
	if g_scenario == nil or g_scenario.inheritsFrom == nil then
		return false;
	end;
	for _, name in ipairs(SANDBOX_CLASSES) do
		local class = _G[name];
		if class ~= nil then
			local ok, result = pcall(g_scenario.inheritsFrom, g_scenario, class);
			if ok and result == true then
				return true;
			end;
		end;
	end;
	return false;
end;

--- nil when the export can start, else the reason why not
function MPX_Main.whyNot()
	if MPX_Job.isRunning() then
		return "the export is already running";
	end;
	if g_scenario == nil or g_controlCenter == nil then
		return "start a Sandbox game on the map first";
	end;
	if not isSandbox() then
		return "only in Sandbox mode (start a Sandbox game on the map)";
	end;
	if RailwaySystem == nil or not RailwaySystem.isRailwaySystemPresent() then
		return "the map has no railway system";
	end;
	if g_controlCenter.getAreSignalsRegistered ~= nil and not g_controlCenter:getAreSignalsRegistered() then
		return "the map is still loading, try again in a moment";
	end;
	return nil;
end;

local function export(mapName)
	local started = os.clock();
	local state = {
		mapName		= mapName,
		errors		= 0,
		progress	= function(text)
			MPX_Main.notify("%s ...", text);
		end,
	};

	local mapData, mapSummary = MPX_MapExport:run(state);
	state.progress("writing the track file");
	local mapFile = "MP_Map_" .. safeName(mapName);
	local mapJson = MPX_Json.encodeSorted(mapData);
	mapData = nil;
	if not File.saveSettings(mapFile, mapJson) then
		error(string.format("saving %s.lua failed (%.1f MB)", mapFile, #mapJson / 1048576), 0);
	end;
	local mapSize = #mapJson;
	mapJson = nil;
	collectgarbage();

	local gameData, dataSummary = MPX_GameData:run(state);
	state.progress("writing the timetable file");
	local dataFile = "MP_Data_" .. safeName(mapName);
	local dataJson = MPX_Json.encodeData(gameData, false, MPX_GameData.HEADER_KEYS);
	gameData = nil;
	if not File.saveSettings(dataFile, dataJson) then
		error(string.format("saving %s.lua failed (%.1f MB)", dataFile, #dataJson / 1048576), 0);
	end;
	local dataSize = #dataJson;
	dataJson = nil;
	collectgarbage();

	return {
		mapFile		= mapFile,
		dataFile	= dataFile,
		mapSize		= mapSize,
		dataSize	= dataSize,
		map			= mapSummary,
		data		= dataSummary,
		trackErrors	= state.errors,
		seconds		= os.clock() - started,
	};
end;

function MPX_Main.start()
	local reason = MPX_Main.whyNot();
	if reason ~= nil then
		MPX_Main.notify("Cannot export: %s.", reason);
		return false;
	end;
	local mapName = tostring(g_scenario.mapName or "");
	MPX_Main.notify("Exporting the server data of '%s'. The game may stutter for a minute.", mapName);
	return MPX_Job.start("export", export, MPX_Main.onDone, mapName);
end;

function MPX_Main.onDone(ok, result)
	if not ok then
		MPX_Main.notify("Export failed: %s", tostring(result));
		return;
	end;
	local m, d = result.map, result.data;
	MPX_Main.notify("Export done: %s.lua (%d segments, %d signals, %d route speeds probed, %d failed, %d stations, %.1f MB) and %s.lua (%d timetables, %d stations, %d interlockings, %.1f MB) in My Games\\SubwaySim 2. Copy both into the server's data folder.",
		result.mapFile, m.segments, m.signals, m.probed, m.probeFailed, m.stations, result.mapSize / 1048576,
		result.dataFile, d.timetables, d.stations, d.interlockings, result.dataSize / 1048576);
	if result.trackErrors > 0 or d.warnings > 0 then
		MPX_Main.notify("%d track errors and %d timetable warnings: see the log, or the 'warnings' list in %s.lua.",
			result.trackErrors, d.warnings, result.dataFile);
	end;
	log("day plans (Sunday first): %s; %d dated plans; took %.1f s CPU",
		table.concat(d.days, ", "), d.datedPlans or 0, result.seconds);
end;

-- ---------------------------------------------------------------------------
-- Ctrl+Shift+E, and the launcher's request (MP_Launch.lua with mode = "export")
-- ---------------------------------------------------------------------------

function MPX_Main.modifiersDown()
	return (Input.getKey("LeftControl") or Input.getKey("RightControl"))
		and (Input.getKey("LeftShift") or Input.getKey("RightShift"));
end;

function MPX_Main:checkLaunchRequest()
	if self.launchChecked or g_scenario == nil or g_controlCenter == nil then
		return;
	end;
	if g_controlCenter.getAreSignalsRegistered ~= nil and not g_controlCenter:getAreSignalsRegistered() then
		return;
	end;
	self.launchChecked = true;

	local ok, launch = pcall(File.loadSettings, "MP_Launch");
	if ok and type(launch) == "table" and launch.mode == "export" then
		log("export requested by MP_Launch.lua");
		MPX_Main.start();
	end;
end;

function MPX_Main:updateNoPause(dt)
	self:checkLaunchRequest();
	if Input ~= nil and MPX_Main.modifiersDown() and Input.getKeyDown("E") then
		MPX_Main.start();
	end;
end;

EventManager.addModListener(MPX_Main);

log("Server export mod %s loaded: Ctrl+Shift+E in a Sandbox game exports the map for the dedicated server.", MPX_Main.VERSION);
