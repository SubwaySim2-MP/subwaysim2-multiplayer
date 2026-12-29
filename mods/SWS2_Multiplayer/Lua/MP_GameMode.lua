--
--
-- SubwaySim 2 Multiplayer
-- Module MP_GameMode.lua
--
-- The multiplayer game mode: a scenario class derived from the game's sandbox
-- (SSB_ScenarioSandboxMode) in which the server owns the world.
--   * no local AI traffic: the map's timetables are registered as in the sandbox (for
--     departure boards, waiting passengers and the server trains' displays), but the
--     ControlCenter's only spawn function is switched off; signals and interlocking still
--     run for the player's own train
--   * date, time and weather come from the server (WORLD_CLOCK) and are kept in sync;
--     no random weather changes
--   * the player starts on foot at a station (sandbox walk mode)
--   * sandbox menu filtered: teleport, aux cable, the sandbox's Hand Over Service (or Take
--     Control while the local AI drives our train) and Release Train (MP_Takeover),
--     Players and Server; texts from the game or MP_Texts; no spawning
--     trains, no changing time and weather
--   * off: snapshots, random vehicle faults, coupling and uncoupling (blockCoupling); server
--     trains are taken over via MP_Takeover
--   * pause menu: "Main menu" becomes "Leave server" (closes the game: the launcher
--     starts it again for the next session), "Restart" becomes "Reconnect" (ends the
--     scenario and joins the same server again, MP_Gate's reconnect marker)
--
-- Start: MP_GameMode starts the session on its own when the client is connected in the
-- main menu and has the server's clock. Leaving the scenario ends the session (the game
-- reboots the Lua VM when a scenario is destroyed).
--
--
-- Author:	divadsn
-- Date:	17/12/2026
--
--

MP_GameMode = MP_GameMode or {};

local CLOCK_CHECK_INTERVAL	= 1.0;		-- s between clock and weather checks
local LOADING_ACK_WAIT		= 3.0;		-- s at most waiting for the server to get "loading"
local CLOCK_TOLERANCE		= 2.0;		-- s the game clock may differ from the server before it is set
local CLOCK_NUDGE			= 0.1;		-- s it is moved towards the server's per check when it differs less (nobody sees that)
local CLOCK_FINE			= 0.05;		-- s: close enough
local WEATHER_TRANSITION	= 5;		-- min to fade into a new weather of the server
local COUPLING_MESSAGE_PAUSE = 5.0;		-- s between two "no coupling" messages: a DT4's key alone asks twice in 3 s

--- Mods run in a sandbox: `_G` is the sandbox, the game's globals are behind its
--- metatable. g_scenario must be set there, or the game never sees the scenario.
local function setGameGlobal(name, value)
	local mt = getmetatable(_G);
	local gameGlobals = mt ~= nil and type(mt.__index) == "table" and mt.__index or _G;
	gameGlobals[name] = value;
	if gameGlobals ~= _G then
		rawset(_G, name, nil);		-- no stale copy in the sandbox
	end;
end;

---------------------------------------------------------------------------------------
-- scenario class (created when first needed: the game's classes must exist by then)

local function defineScenarioClass()
	if MP_ScenarioMultiplayer ~= nil then
		return MP_ScenarioMultiplayer;
	end;
	if SSB_ScenarioSandboxMode == nil or SSB_FreePlayController == nil then
		return nil;
	end;

	local Scenario = Class("MP_ScenarioMultiplayer", nil, SSB_ScenarioSandboxMode);
	MP_ScenarioMultiplayer = Scenario;

	function Scenario:new(gameConfig)
		self = Scenario:emptyNew();
		self.gameConfig			= gameConfig;
		self.map				= gameConfig.mapInstance:class():new();
		self.mapName			= gameConfig.map.contentName;
		self.restartParameters	= { gameConfig };
		self.isMultiplayer		= true;
		MP_Texts.install();
		if MP_Seats ~= nil then
			MP_Seats.registerKey();
		end;
		if MP_Settings ~= nil then
			MP_Settings.show();
		end;
		self.freePlay			= SSB_FreePlayController:new(self);
		MP_GameMode.installSandboxMenu(self.freePlay);
		MP_GameMode.blockCoupling();

		self:startLoading();
		MP_GameMode.disableAISpawning(self.controlCenter);
		return self;
	end;

	-- the timetables, as in the sandbox: the server runs the same ones (same game code)
	function Scenario:registerTimetables()
		MP_GameMode.disableAISpawning(self.controlCenter);
		self.map:registerTimetables(self.controlCenter, self.gameConfig.date);
	end;

	function Scenario:onScenarioStarted()
		SSB_BaseScenario.onScenarioStarted(self);		-- BaseScenario: mod listeners, devices

		MP_GameMode.applyWorld(self, true);
		self.freePlay:onScenarioStarted();
		MP_GameMode.installTakeover(self.freePlay);
		MP_GameMode.installPauseMenu();

		local station = MP_GameMode.pickSpawnStation(self.map, self.gameConfig.station);
		if station ~= nil then
			self.freePlay:spawnPlayerAtStation(station, self.gameConfig.platform);
		else
			MP_Net.log("Warning: no spawn station on map %s", tostring(self.mapName));
		end;
	end;

	function Scenario:update(dt)
		-- the scenario's own menu keys (Escape, ...) would take the key press away from the open menu
		self.cantPause = MP_GameMode.isMenuOpen(self);
		SSB_ScenarioSandboxMode.update(self, dt);

		if self.isLoading or not self.hasGameStarted then
			return;
		end;

		self._mpClockTimer = (self._mpClockTimer or 0) - dt;
		if self._mpClockTimer <= 0 then
			self._mpClockTimer = CLOCK_CHECK_INTERVAL;
			MP_GameMode.applyWorld(self, false);
		end;
	end;

	-- the end of the player's service: the summary, and whether to go on
	function Scenario:onLastTaskCompleted()
		if not MP_Debriefing:onTasksCompleted(self) then
			SSB_ScenarioSandboxMode.onLastTaskCompleted(self);
		end;
	end;

	-- the sandbox menu, with only what doesn't change the server's world (installSandboxMenu)
	function Scenario:hasSandboxMenu()
		return true;
	end;

	function Scenario:callTakeSnapshot()
	end;

	function Scenario:getRandomVehicleFaultLevel()
		return 0;
	end;

	-- only our own train while the game's AI drives it (MP_Takeover): doors, cab, seat
	function Scenario:allowAITrainInteractions(trainComposition)
		return MP_Takeover ~= nil and MP_Takeover.isDrivingComposition(trainComposition);
	end;

	-- the game only asks this below 1.5 km/h, see blockCoupling
	function Scenario:allowCouplingOnContact()
		return false;
	end;

	function Scenario:isFreePlay()
		return true;
	end;

	-- a red signal, collision or derailment of the player's train must not end the
	-- scenario: that would end the session (the Lua VM reboots)
	function Scenario:onScenarioFailed(reason, message)
		local ok, text = pcall(function() return g_l10n:get(reason); end);
		MP_Session.notify("%s", ok and text ~= nil and tostring(text) or tostring(reason));
		MP_Net.log("Scenario failure reported (not ending the session): %s", tostring(reason));
	end;

	return Scenario;
end;

--- No local AI trains: ControlCenter:_spawnTrainForTimetableAsync is the only place the
--- game spawns them (scenario start and dispatching). Overridden on the instance.
function MP_GameMode.disableAISpawning(controlCenter)
	if controlCenter ~= nil and not controlCenter.mpNoAISpawning then
		controlCenter.mpNoAISpawning = true;
		controlCenter._spawnTrainForTimetableAsync = function()
			return nil;
		end;

		-- Local trips only exist for the player's train, and its routes come from the
		-- server (MP_Signals). Their route sections never get local clearance.
		local pendingClearance = controlCenter.onRouteSectionPendingClearance;
		controlCenter.onRouteSectionPendingClearance = function(cc, routeSection, ...)
			if routeSection ~= nil and routeSection.trip ~= nil then
				return nil;
			end;
			return pendingClearance(cc, routeSection, ...);
		end;

		-- Server trains have no local trip, so the game would take a train as departed once
		-- its departure time is past (ControlCenter:hasTrainDeparted): a train still at the
		-- platform would vanish from the departures and the platform displays would show
		-- "Nicht einsteigen". Answer from the server train's state instead.
		local hasTrainDeparted = controlCenter.hasTrainDeparted;
		controlCenter.hasTrainDeparted = function(cc, timetable, stopIndex, ...)
			if timetable ~= nil and cc:findTripByTimetable(timetable) == nil then
				local ok, departed = pcall(MP_World.hasDeparted, MP_World, timetable, stopIndex);
				if ok and departed ~= nil then
					return departed;
				end;
			end;
			return hasTrainDeparted(cc, timetable, stopIndex, ...);
		end;

		-- Likewise the trains at the platforms, which the game lists by their local trips.
		local getNextDepartures = controlCenter.getNextDepartures;
		controlCenter.getNextDepartures = function(cc, station, ...)
			local args = { ... };
			return MP_World:nextDepartures(station, function()
				return getNextDepartures(cc, station, unpack(args));
			end);
		end;

		-- Likewise the train running a timetable: the puppet of the server train. The
		-- platform announcements ("delay" rules) and the displays' PRM symbol ask for it.
		local findComposition = controlCenter.findTrainCompositionByTimetable;
		controlCenter.findTrainCompositionByTimetable = function(cc, timetable, ...)
			local composition = findComposition(cc, timetable, ...);
			if composition == nil and timetable ~= nil and MP_Puppets ~= nil then
				local ok, train = pcall(MP_World.trainForTimetable, MP_World, timetable);
				local puppet = ok and train ~= nil and MP_Puppets.puppets[train.id] or nil;
				if puppet ~= nil and not puppet.composition.killPending then
					return puppet.composition;
				end;
			end;
			return composition;
		end;

		-- The course number each game works out from its own dispatching: the server's.
		local getCourseNumber = controlCenter.getAutomaticCourseNumber;
		controlCenter.getAutomaticCourseNumber = function(cc, timetable, ...)
			local ok, course = pcall(MP_Identity.courseOf, timetable);
			return ok and course or getCourseNumber(cc, timetable, ...);
		end;

		-- the server owns the time: no skipping ahead (waiting for departure, transitions)
		controlCenter.fastForwardUntilTime = function()
		end;
		controlCenter.fastForwardUntilFunc = function()
		end;
	end;
end;

--- Server trains are taken over through the server (MP_Takeover); the game's hand-over to
--- the AI gives our train to the local AI.
function MP_GameMode.installTakeover(freePlay)
	if freePlay == nil or freePlay.mpTakeoverInstalled then
		return;
	end;
	freePlay.mpTakeoverInstalled = true;
	local promptAITakeover, handOverService = freePlay.promptAITakeover, freePlay.handOverService;
	local registerComposition = freePlay._registerCompositionAtCurrentLocation;
	freePlay.promptAITakeover = function(fp, cab, ...)
		local composition = cab ~= nil and cab:getVehicle():getTrainComposition() or nil;
		if composition ~= nil and composition.mpTrainId ~= nil then
			return MP_Takeover:prompt(fp, cab);
		end;
		return promptAITakeover(fp, cab, ...);
	end;
	freePlay.handOverService = function(fp, composition, ...)
		if MP_Takeover:onGameHandOver(fp, composition) then
			return true;
		end;
		return handOverService(fp, composition, ...);
	end;
	-- the next service of the train (MP_Takeover:continueWithPlayer); a train that is parked
	-- after its service has none
	local continueWithFollowupService = freePlay.continueWithFollowupService;
	freePlay.continueWithFollowupService = function(fp, ...)
		if fp.serviceComposition ~= nil and MP_Takeover.isDrivingComposition(fp.serviceComposition) then
			return MP_Takeover:continueWithPlayer(fp);
		end;
		return continueWithFollowupService(fp, ...);
	end;
	if SSB_FreePlayController ~= nil then
		SSB_FreePlayController._getFollowupCount = function(timetable)
			return MP_Debriefing.followupCount(timetable);		-- the summary comes after each drive
		end;
	end;
	-- The player's service needs a local trip, but not the game's "login" route to the
	-- next signal: the server sets this train's routes (MP_Signals), and they would
	-- conflict ("Can't set a route from the current location").
	freePlay._registerCompositionAtCurrentLocation = function(fp, composition, requiredDirection, ...)
		if composition == nil or composition.mpTrainId == nil then
			return registerComposition(fp, composition, requiredDirection, ...);
		end;
		return MP_GameMode.registerServerTrain(composition, requiredDirection);
	end;
end;

--- A local trip for a server train the player drives, without setting any route.
function MP_GameMode.registerServerTrain(composition, requiredDirection)
	if requiredDirection ~= nil then
		composition:setActiveDirection(requiredDirection);
	end;
	local trip = g_controlCenter:findTripByComposition(composition);
	if trip ~= nil then
		return trip;
	end;
	local trainSection = CCUtils.getTrainSectionWithSignals(composition, true);
	return g_controlCenter:createTripFromSection(trainSection, composition, nil);
end;

---------------------------------------------------------------------------------------
-- no coupling and uncoupling: the server and the others know a train only with its fixed cars

MP_GameMode.NO_COUPLING = "$MP_NoCoupling";

--- Tells the player that trains can't be coupled here, not more often than they can read it.
function MP_GameMode.refuseCoupling()
	local now = MP_Net.now();
	if MP_GameMode.couplingRefusedAt ~= nil and now < MP_GameMode.couplingRefusedAt + COUPLING_MESSAGE_PAUSE then
		return;
	end;
	MP_GameMode.couplingRefusedAt = now;
	g_scenario.freePlay:showMessage(MP_GameMode.NO_COUPLING);
end;

--- Blocks what a player can do to couple or uncouple, in the multiplayer scenario only (the
--- classes stay patched for the Lua VM's life). What the game itself does with a train
--- (TrainComposition: coupleCompositions, splitComposition, onVehiclesCoupled) stays as it is.
function MP_GameMode.blockCoupling()
	if RailVehicle == nil or RailVehicle.mpCouplingBlocked then
		return;
	end;
	RailVehicle.mpCouplingBlocked = true;
	local function isBlocked()
		return MP_GameMode.isMultiplayerScenario(g_scenario);
	end;

	-- every button and key that separates a train ends here (BaseCab:detachVehicle,
	-- RailVehicle:detach, the DT4's key, the LB6's buttons outside)
	local requestUncouple = RailVehicle.requestUncouple;
	RailVehicle.requestUncouple = function(vehicle, isFrontTC, ...)
		if not isBlocked() then
			return requestUncouple(vehicle, isFrontTC, ...);
		end;
		if vehicle:getNeighborVehicle(isFrontTC) ~= nil then
			MP_GameMode.refuseCoupling();
		end;
		return false;
	end;

	-- only the electrical coupling: the DT4's button, key and MMI. Connecting stays.
	local setElectricalCouplingTarget = RailVehicle.setElectricalCouplingTarget;
	RailVehicle.setElectricalCouplingTarget = function(vehicle, isFrontTC, isConnected, ...)
		if isConnected or not isBlocked() then
			return setElectricalCouplingTarget(vehicle, isFrontTC, isConnected, ...);
		end;
		if vehicle:getNeighborVehicle(isFrontTC) ~= nil then
			MP_GameMode.refuseCoupling();
		end;
	end;

	-- Driving into a train. The game asks allowCouplingOnContact only below MIN_COUPLE_SPEED
	-- and couples at any higher speed. Here it stays a push (nil: the caller's performImpact),
	-- or a collision as in the game.
	local onVehicleHit = RailVehicle.onVehicleHit;
	RailVehicle.onVehicleHit = function(vehicle, isFront, hitVehicle, hitFront, speedDifference, ...)
		if not isBlocked() then
			return onVehicleHit(vehicle, isFront, hitVehicle, hitFront, speedDifference, ...);
		end;
		if speedDifference > RailVehicle.MAX_COUPLE_SPEED / 3.6 then
			vehicle:getTrainComposition():onCollided(hitVehicle, hitFront);
		elseif speedDifference >= RailVehicle.MIN_COUPLE_SPEED / 3.6 and vehicle:getCoupling(isFront).automaticCoupling
			and RailVehicle.getCouplingMode(vehicle, hitVehicle) ~= ECouplingMode.None then
			MP_GameMode.refuseCoupling();
		end;
		return nil;
	end;

	-- by hand between the cars: screw coupling, hoses, valves. The AL1's component (also the
	-- LB6's) has its own onCouplingClicked for the voltage cable.
	for _, class in pairs({ CouplingComponent or false, AL1_CouplingComponent or false }) do
		for _, name in ipairs({ "onCouplingClicked", "onConnectorClicked" }) do
			local onClicked = class and rawget(class, name);
			if onClicked then
				class[name] = function(component, isDown, ...)
					if not isBlocked() then
						return onClicked(component, isDown, ...);
					end;
					if isDown then
						MP_GameMode.refuseCoupling();
					end;
				end;
			end;
		end;
		local onConnectorOpened = class and rawget(class, "onConnectorOpened");
		if onConnectorOpened then
			class.onConnectorOpened = function(component, ...)
				if not isBlocked() then
					return onConnectorOpened(component, ...);
				end;
				component:updateValves();		-- the player has turned it already: back
				MP_GameMode.refuseCoupling();
			end;
		end;
	end;
end;

---------------------------------------------------------------------------------------
-- sandbox menu

--- Sandbox menu actions that stay in multiplayer, by their title. Placing, removing
--- and changing trains and setting time and weather belong to the server.
MP_GameMode.SANDBOX_ACTIONS = {
	["$SSB_FreePlay_Menu_Teleport"]			= true,
	["$SSB_FreePlay_Menu_AuxCableTake"]		= true,
	["$SSB_FreePlay_Menu_AuxCablePutAway"]	= true,
	["$SSB_FreePlay_Menu_AuxCableCollect"]	= true,
};

MP_GameMode.PLAYER_LIST_ICON = "/SubwaySim2_Core/UI/Icons/Stats.Stats";
MP_GameMode.SERVER_INFO_ICON = "/SubwaySim2_Core/UI/Icons/IconMonitor.IconMonitor";

MP_GameMode.NOT_IN_MULTIPLAYER = "$MP_NotInMultiplayer";

--- Keeps the sandbox menu but filters its actions, and blocks the features the server
--- owns also where they are reached some other way.
---@param freePlay table SSB_FreePlayController of the multiplayer scenario
function MP_GameMode.installSandboxMenu(freePlay)
	if freePlay == nil or freePlay.mpSandboxMenuInstalled then
		return;
	end;
	freePlay.mpSandboxMenuInstalled = true;

	local getMenuActions = freePlay.getMenuActions;
	freePlay.getMenuActions = function(fp, ...)
		local actions = {};
		for _, action in ipairs(getMenuActions(fp, ...) or {}) do
			if MP_GameMode.SANDBOX_ACTIONS[action.title] then
				table.insert(actions, action);
			end;
		end;
		-- our own tiles; they run after the menu has closed, like the game's actions
		local function tile(icon, title, show, isAvailable, unavailableText)
			table.insert(actions, {
				iconPath		= icon,
				title			= title,
				isAvailable		= isAvailable ~= false,
				unavailableText	= unavailableText,
				callback		= function()
					EventManager.addDelayedCall(fp, 0, function()
						show(fp);
					end, false);
				end,
			});
		end;
		for _, action in ipairs(MP_Takeover ~= nil and MP_Takeover:getMenuActions(fp) or {}) do
			tile(action.iconPath, action.title, action.run, action.isAvailable, action.unavailableText);
		end;
		tile(MP_GameMode.PLAYER_LIST_ICON, "$MP_Menu_Players", MP_GameMode.showPlayerList);
		tile(MP_GameMode.SERVER_INFO_ICON, "$MP_Menu_Server", MP_GameMode.showServerInfo);
		-- the pause menu has this many tiles (it asserts)
		local max = SSB_PauseMenu_Start ~= nil and SSB_PauseMenu_Start.SANDBOX_TILES ~= nil and #SSB_PauseMenu_Start.SANDBOX_TILES or 6;
		while #actions > max do
			table.remove(actions, 1);
		end;
		return actions;
	end;

	local function blocked(fp)
		fp:showMessage(MP_GameMode.NOT_IN_MULTIPLAYER);
	end;
	freePlay.openVehicleSelection	= blocked;	-- place a train of one's own
	freePlay.openTimetableSelection	= blocked;	-- pick a service for such a train
	freePlay.promptTrainRemoval		= blocked;
	freePlay.openWorldControl		= blocked;	-- time and weather
	freePlay.applyWorld				= blocked;
end;

--- The players on the server, with ping and the train each one drives.
---@return string text for the dialogue box
function MP_GameMode.getPlayerListText()
	local server = MP_Session.server;
	if server == nil or MP_Session.state ~= "connected" then
		return "Not connected to a server.";
	end;

	local driving = {};
	for _, train in pairs(MP_World.trains or {}) do
		if train.driverId ~= nil then
			driving[train.driverId] = MP_Takeover.nameOfTrain(train);
		end;
	end;

	local players = {};
	for _, player in ipairs(MP_Session.players or {}) do
		table.insert(players, player);
	end;
	table.sort(players, function(a, b) return a.id < b.id; end);

	local lines = { string.format("%s: %d player%s", tostring(server.serverName or "Server"), #players, #players == 1 and "" or "s"), "" };
	for _, player in ipairs(players) do
		local line = tostring(player.name);
		if player.id == server.playerId then
			line = line .. " (you)";
		end;
		line = line .. string.format(", %d ms", player.rtt or 0);
		if driving[player.id] ~= nil then
			line = line .. ": drives " .. driving[player.id];
		end;
		table.insert(lines, line);
	end;
	return table.concat(lines, "\n");
end;

--- Shows the player list in the game's dialogue box (one OK button).
function MP_GameMode.showPlayerList(freePlay)
	freePlay:_showPopup(MP_GameMode.getPlayerListText(), { "$ui_Generic_OK" });
end;

--- Name of an EWeatherPreset value ("Light rain"), else the number.
local function weatherName(weather)
	if weather == nil then
		return "-";
	end;
	local ok, name = pcall(function()
		for key, value in pairs(EWeatherPreset) do
			if value == weather and type(key) == "string" then
				return key;
			end;
		end;
	end);
	if not ok or name == nil then
		return tostring(weather);
	end;
	name = name:gsub("_", " "):gsub("(%l)(%u)", "%1 %2");
	return name:sub(1, 1):upper() .. name:sub(2):lower();
end;

--- The server's name and map, its world (time, weather, trains) and the connection.
---@return string text for the dialogue box
function MP_GameMode.getServerInfoText()
	local server = MP_Session.server;
	if server == nil or MP_Session.state ~= "connected" then
		return "Not connected to a server.";
	end;

	local visible, moving, driven, free = 0, 0, 0, 0;
	local myTrain;
	for id, train in pairs(MP_World.trains or {}) do
		if not train.hidden then
			visible = visible + 1;
		end;
		if (train.speed or 0) > 0.1 then
			moving = moving + 1;
		end;
		if train.driverId ~= nil then
			driven = driven + 1;
			if train.driverId == server.playerId then
				myTrain = MP_Takeover.nameOfTrain(train);
			end;
		elseif MP_Takeover ~= nil and MP_Takeover.canTakeOver(id) then
			free = free + 1;
		end;
	end;

	local timescale = MP_World.clock ~= nil and MP_World.clock.timescale or 1;
	local timeText = MP_World:getTimeText();
	if timeText ~= "-" then
		timeText = timeText:sub(1, 16);		-- without seconds
	end;
	local mapName = server.mapName ~= nil and server.mapName ~= "" and server.mapName or "-";

	local lines = {
		tostring(server.serverName or "Server"),
		"",
		"Map: " .. mapName,
		string.format("World time: %s%s", timeText, timescale ~= 1 and string.format(" (x%g)", timescale) or ""),
		"Weather: " .. weatherName(MP_World:getWeather()),
		string.format("Trains: %d in service, %d moving, %d driven by players", visible, moving, driven),
		string.format("Free to take over now: %d (stopped at a platform, doors open)", free),
		string.format("Players: %d", #(MP_Session.players or {})),
		"",
		string.format("You: player %s, %s", tostring(server.playerId), myTrain ~= nil and ("driving " .. myTrain) or "on foot"),
		string.format("Ping: %d ms", math.floor(server.rtt or 0)),
		string.format("Mod version: %s (protocol %d)", MP_Config.MOD_VERSION, MP_Config.PROTOCOL_VERSION),
	};
	return table.concat(lines, "\n");
end;

--- Shows the server info in the game's dialogue box (one OK button).
function MP_GameMode.showServerInfo(freePlay)
	freePlay:_showPopup(MP_GameMode.getServerInfoText(), { "$ui_Generic_OK" });
end;

--- Shows a text in the multiplayer scenario in the game's dialogue box (one OK button).
function MP_GameMode.showText(text)
	local freePlay = MP_GameMode.isMultiplayerScenario(g_scenario) and g_scenario.freePlay or nil;
	if freePlay ~= nil and freePlay._showPopup ~= nil then
		pcall(freePlay._showPopup, freePlay, text, { "$ui_Generic_OK" });
	end;
end;

---------------------------------------------------------------------------------------
-- pause menu: leave the server, reconnect

MP_GameMode.LEAVE_TEXT			= "$MP_Pause_LeaveServer";
MP_GameMode.RECONNECT_TEXT		= "$MP_Pause_Reconnect";
MP_GameMode.LEAVE_QUESTION		= "$MP_Pause_ConfirmLeave";
MP_GameMode.RECONNECT_QUESTION	= "$MP_Pause_ConfirmReconnect";
MP_GameMode.QUIT_DELAY			= 0.5;		-- s for the goodbye to the server to go out

--- In the multiplayer scenario the pause menu's "Main menu" leaves the server and closes
--- the game, "Restart" reconnects. Elsewhere the game's own (the class stays patched for
--- the Lua VM's life).
function MP_GameMode.installPauseMenu()
	local Menu = SSB_PauseMenu_Start;
	if Menu == nil or Menu.mpInstalled then
		return;
	end;
	Menu.mpInstalled = true;
	local initialize, onMainMenu, onRestart = Menu.initialize, Menu.onMainMenu, Menu.onRestart;

	Menu.initialize = function(menu, ...)
		initialize(menu, ...);
		if MP_GameMode.isMultiplayerScenario(g_scenario) then
			local ok, err = pcall(function()
				menu._buttonMainMenu:setText(MP_GameMode.LEAVE_TEXT, "", EVerticalAlignment.Top, ETextJustify.Left);
				menu._buttonRestart:setText(MP_GameMode.RECONNECT_TEXT, "", EVerticalAlignment.Top, ETextJustify.Left);
			end);
			if not ok then
				MP_Net.log("Pause menu texts not changed: %s", tostring(err));
			end;
		end;
	end;
	Menu.onMainMenu = function(menu, ...)
		if not MP_GameMode.isMultiplayerScenario(g_scenario) then
			return onMainMenu(menu, ...);
		end;
		menu:showPopup(SSB_DialogueBox):init(MP_GameMode.LEAVE_QUESTION, { "$ui_Generic_Yes", "$ui_Generic_No" }, {
			function()
				MP_GameMode.leaveServer();
			end,
		});
	end;
	Menu.onRestart = function(menu, ...)
		if not MP_GameMode.isMultiplayerScenario(g_scenario) then
			return onRestart(menu, ...);
		end;
		menu:showPopup(SSB_DialogueBox):init(MP_GameMode.RECONNECT_QUESTION, { "$ui_Generic_Yes", "$ui_Generic_No" }, {
			function()
				MP_GameMode.reconnect();
			end,
		});
	end;
end;

--- Says goodbye to the server and closes the game shortly after (updateNoPause).
function MP_GameMode.leaveServer()
	MP_Net.log("Leaving the server: closing the game");
	MP_Session:stop("left the server");
	MP_GameMode.quitAt = MP_Net.now() + MP_GameMode.QUIT_DELAY;
end;

--- Ends the scenario and joins the same server again: the Lua VM restarts with the main
--- menu, MP_Gate wakes on the reconnect marker and MP_Session joins.
function MP_GameMode.reconnect()
	MP_Net.log("Reconnecting to the server");
	MP_Gate.writeReconnect(MP_Config.PORT, MP_Session.getPlayerName());
	MP_Session:stop("reconnecting");
	g_scenario:onEndPlay();
end;

function MP_GameMode.checkQuit()
	if MP_GameMode.quitAt == nil or MP_Net.now() < MP_GameMode.quitAt then
		return;
	end;
	MP_GameMode.quitAt = nil;
	if type(quit) == "function" then
		quit();
	elseif g_scenario ~= nil then
		g_scenario:onEndPlay();		-- no quit here: at least to the main menu
	end;
end;

---------------------------------------------------------------------------------------
-- world state from the server

--- Sets date, time and weather of the running scenario to the server's.
---@param scenario table the multiplayer scenario
---@param initial boolean scenario start: set everything without transitions
function MP_GameMode.applyWorld(scenario, initial)
	local environment = scenario.environment;
	if environment == nil then
		return;
	end;

	local serverTime = MP_World:getOSTime();
	if serverTime ~= nil then
		local gameTime = environment:getOSTime();
		local difference = serverTime - gameTime;
		if initial or math.abs(difference) > CLOCK_TOLERANCE then
			environment:setTime(serverTime, initial);		-- at the start: the day's timetables
			if not initial then
				MP_Net.log("World clock corrected by %.1f s", difference);
			end;
		elseif math.abs(difference) > CLOCK_FINE then
			local nudged = gameTime + math.max(-CLOCK_NUDGE, math.min(CLOCK_NUDGE, difference));
			if math.floor(nudged) >= math.floor(gameTime) then		-- no second twice
				environment:setTime(nudged);
			end;
		end;
	end;

	local weather = MP_World:getWeather();
	if weather ~= nil and weather ~= scenario._mpWeather then
		local situation = environment.getWeatherSituationNameByPreset ~= nil and environment:getWeatherSituationNameByPreset(weather) or weather;
		if situation ~= nil then
			environment.followingSituationList = {};
			environment:setWeather(situation, math.huge, initial and 0 or WEATHER_TRANSITION);	-- never changes on its own
			if initial and environment.initializeGroundConditions ~= nil then
				environment:initializeGroundConditions();
			end;
			scenario._mpWeather = weather;
		end;
	end;
end;

--- The station to start at: the configured one, else the first by name with a platform.
function MP_GameMode.pickSpawnStation(map, wanted)
	local stations = map.stations or {};
	if wanted ~= nil and stations[wanted] ~= nil then
		return stations[wanted];
	end;

	-- hidden stations are the ones trains only pass or the player shouldn't see, such as the
	-- S-Bahn's on the Hamburg map: only if there is no other
	local names, hidden = {}, {};
	for name, station in pairs(stations) do
		if type(station) == "table" and station.platforms ~= nil and next(station.platforms) ~= nil then
			table.insert((station.isHidden or station.isDuplicate) and hidden or names, name);
		end;
	end;
	table.sort(names);
	table.sort(hidden);
	local first = names[1] or hidden[1];
	return first ~= nil and stations[first] or nil;
end;

---------------------------------------------------------------------------------------
-- session start

function MP_GameMode.isMultiplayerScenario(scenario)
	return scenario ~= nil and scenario.isMultiplayer == true;
end;

--- Starts the multiplayer scenario on the server's map. Only from the main menu.
---@return boolean started
function MP_GameMode:start()
	local server = MP_Session.server;
	if server == nil or MP_Session.state ~= "connected" then
		return false;
	end;

	local mapName = server.mapName or "";
	local mapDataTable = mapName ~= "" and g_contentManager:getDataTable("map", "", mapName) or nil;
	if mapDataTable == nil then
		MP_Session:stop(string.format("map '%s' of the server is not installed", mapName));
		return false;
	end;

	local Scenario = defineScenarioClass();
	if Scenario == nil then
		MP_Session:stop("the game's sandbox mode was not found");
		return false;
	end;

	local gameConfig = {
		map					= mapDataTable,
		mapInstance			= mapDataTable.class:new(),
		date				= Utils.getMidnightTime(MP_World:getOSTime() or os.time()),
		weather				= MP_World:getWeather(),
		station				= MP_Config.SPAWN_STATION or MP_Config.START_STATIONS[mapDataTable.contentName],
		platform			= MP_Config.SPAWN_PLATFORM,
		sandboxStartMode	= ESSB_SandboxStartMode ~= nil and ESSB_SandboxStartMode.Walk or 1,
	};

	MP_Session.notify("Starting the multiplayer session on %s (%s)...", mapDataTable.title or mapName, MP_World:getTimeText());
	if MP_MenuDialog ~= nil then
		MP_MenuDialog:onSessionStarting();
	end;
	setGameGlobal("g_scenario", Scenario:new(gameConfig));
	return true;
end;

---------------------------------------------------------------------------------------
-- no pause: the world goes on for everybody

--- The multiplayer scenario has loaded and runs (while loading the game may pause).
function MP_GameMode.isRunning()
	return MP_GameMode.isMultiplayerScenario(g_scenario) and g_scenario.hasGameStarted and not g_scenario.isLoading;
end;

--- The pause menu, popups and photo mode pause the game with GameplayStatics.setIsPaused.
--- In the multiplayer mode that is turned into "not paused"; menus still open.
function MP_GameMode.installNoPause()
	if MP_GameMode.originalSetIsPaused ~= nil or GameplayStatics == nil or GameplayStatics.setIsPaused == nil then
		return;
	end;
	local original = GameplayStatics.setIsPaused;
	local ok = pcall(function()
		GameplayStatics.setIsPaused = function(paused, ...)
			if paused and MP_GameMode.isRunning() then
				return original(false, ...);
			end;
			return original(paused, ...);
		end;
	end);
	MP_GameMode.originalSetIsPaused = original;
	if not ok then
		MP_Net.log("GameplayStatics.setIsPaused can't be replaced: unpausing every frame instead");
	end;
end;

--- Is a menu or a question open that pauses the game in singleplayer? There the scenario
--- doesn't look at its keys meanwhile. Here it runs on, so it has to be told (cantPause).
--- The driver's view settings don't pause: the scenario itself closes them with Escape.
function MP_GameMode.isMenuOpen(scenario)
	return g_GUI ~= nil and (g_GUI.activeScreen ~= nil or scenario.driversViewSettings == nil and g_GUI:anyPopupActive());
end;

--- Safety net (and the only way if setIsPaused couldn't be replaced): unpause every frame.
function MP_GameMode.keepRunning()
	if MP_GameMode.isRunning() and GameplayStatics.getIsPaused() then
		MP_GameMode.originalSetIsPaused(false);
	end;
end;

function MP_GameMode:updateNoPause(dt)
	MP_GameMode.checkQuit();
	MP_GameMode.installNoPause();
	if MP_GameMode.originalSetIsPaused ~= nil then
		MP_GameMode.keepRunning();
	end;

	if MP_Session.state ~= "connected" or MP_World.clock == nil then
		self.startedFor, self.loadingFor = nil, nil;
		return;
	end;

	local server = MP_Session.server;
	if self.startedFor == server then
		-- not in onScenarioStarted: the level around the player is streamed in only after that
		if MP_Session.loading and MP_GameMode.isRunning() then
			MP_Session:setLoading(false);
		end;
		return;
	end;

	-- loading the map stalls the game for a while: tell the server first, and start once
	-- it has the message (or after a few seconds anyway)
	if self.loadingFor == server then
		if MP_Net:getPendingCount(server.connection) > 0 and MP_Net.now() < self.loadingSince + LOADING_ACK_WAIT then
			return;
		end;
	elseif g_scenario == nil then
		self.loadingFor, self.loadingSince = server, MP_Net.now();
		MP_Session:setLoading(true);
		return;
	end;

	if g_scenario ~= nil then
		if not MP_GameMode.isMultiplayerScenario(g_scenario) and self.warnedFor ~= server then
			self.warnedFor = server;
			MP_Session.notify("Connected while another scenario runs: leave to the main menu and join there to play on the server.");
		end;
		return;
	end;

	self.startedFor = server;
	local ok, err = pcall(self.start, self);
	if not ok then
		MP_Net.log("Error starting the multiplayer session: %s", tostring(err));
		MP_Session:stop("could not start the session");
	end;
end;

MP_Gate.addListener(MP_GameMode);
