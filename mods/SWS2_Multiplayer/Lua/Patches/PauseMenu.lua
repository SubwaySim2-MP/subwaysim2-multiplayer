--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/PauseMenu.lua
--
-- The pause menu leaves the server and doesn't pause.
--
-- Patched game code, to be checked after a game update:
--   SSB_PauseMenu_Start: initialize, onMainMenu, onRestart, _buttonMainMenu, _buttonRestart
--   GameplayStatics.setIsPaused (native)
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_GameMode ~= nil and MP_GameMode.internal ~= nil then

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
		menu:showPopup(SSB_DialogueBox):init(MP_GameMode.leaveQuestion(), { "$ui_Generic_Yes", "$ui_Generic_No" }, {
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

end;
