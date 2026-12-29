--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/FreePlayController.lua
--
-- The sandbox's take-over, hand-over and menu go through the server.
--
-- Patched game code, to be checked after a game update:
--   Scenarios: SSB_FreePlayController promptAITakeover, handOverService, continueWithFollowupService,
--     _getFollowupCount, _registerCompositionAtCurrentLocation, getMenuActions
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_GameMode ~= nil and MP_GameMode.internal ~= nil then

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

end;
