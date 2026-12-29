--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Debug.lua
--
-- Debug keys for testing (all F-keys are taken by the game). Off unless developer mode is
-- on (My Games/SubwaySim 2/MP_Dev.lua, see MP_Gate.lua):
--   Ctrl+Shift+J   search for a server (mp-server, same PC or LAN) and join it
--   Ctrl+Shift+L   leave
--   Ctrl+Shift+N   status in the log and on screen, server trains in the log
--   Ctrl+Shift+T   send a test chat message
--   Ctrl+Shift+G   go to the next server train (multiplayer mode)
-- They work in the main menu and in game (also while paused).
--
--
-- Author:	divadsn
-- Date:	15/12/2026
--
--

MP_Debug = MP_Debug or {};
MP_Debug.chatCounter = MP_Debug.chatCounter or 0;

local function modifiersDown()
	return (Input.getKey("LeftControl") or Input.getKey("RightControl"))
		and (Input.getKey("LeftShift") or Input.getKey("RightShift"));
end;

function MP_Debug:updateNoPause(dt)
	if not MP_Config.DEBUG_KEYS or Input == nil or not modifiersDown() then
		return;
	end;

	if Input.getKeyDown("J") then
		MP_Session:join();

	elseif Input.getKeyDown("L") then
		MP_Session:stop("by key");

	elseif Input.getKeyDown("N") then
		MP_Session.notify("%s", MP_Session:getStatusText());
		if MP_World.trainCount > 0 then
			MP_Net.log("Server trains:\n%s", MP_World:getTrainListText());
		end;

	elseif Input.getKeyDown("G") then
		if not MP_Puppets:teleportToNext() then
			MP_Session.notify("No server train to go to (multiplayer mode only).");
		end;

	elseif Input.getKeyDown("T") then
		self.chatCounter = self.chatCounter + 1;
		MP_Session:sendChat(string.format("Test %d from %s", self.chatCounter, MP_Session.getPlayerName()));
	end;
end;

MP_Gate.addListener(MP_Debug);

if MP_Gate.active then
	MP_Net.log("Multiplayer mod %s loaded (protocol %d, port %d, Network module %s).%s",
		MP_Config.MOD_VERSION, MP_Config.PROTOCOL_VERSION, MP_Config.PORT, MP_Net.isAvailable() and "available" or "MISSING",
		MP_Config.DEBUG_KEYS and " Debug keys: Ctrl+Shift+J join, L leave, N status, T chat, G go to server train." or "");
end;
