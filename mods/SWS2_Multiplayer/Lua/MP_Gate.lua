--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Gate.lua
--
-- The mod stays inactive unless the MP launcher started the game. Inactive means: no
-- update listeners, no debug keys, no network socket, no changes to the game; only a
-- look at MP_Launch.lua every few seconds while the main menu is shown, and its own settings,
-- hidden among the game's, so that saving doesn't drop them (MP_Settings); and the
-- "Multiplayer" tile in the main menu (Patches/MainMenu). Its server list only searches while it
-- is open; joining a server there makes the mod active (MP_ServerBrowser).
--
-- Active when, at script load (the Lua VM restarts with every map, so this is decided
-- again each time):
--   - My Games/SubwaySim 2/MP_Launch.lua holds a join request of the launcher
--     (mode = "join") that is at most LAUNCH_MAX_AGE old (`time`, Unix seconds). A request
--     a crashed launcher left behind therefore does not wake the mod later on.
--   - or My Games/SubwaySim 2/MP_Dev.lua exists (developers: return { debugKeys = true };
--     debugKeys = false keeps the keys off).
--   - or the reconnect marker in My Games/SubwaySim 2/MP_State.lua is at most
--     RECONNECT_MAX_AGE old: the player chose "Reconnect" in the pause menu (MP_GameMode),
--     which ends the scenario; MP_Session joins the same server again once the main
--     menu shows.
-- Files: MP_Launch.lua belongs to the launcher (the game only reads it), MP_State.lua to
-- the game (the join request it used last, the reconnect marker). One writer per file.
-- In the main menu an inactive mod wakes up when the launcher writes a new, unused join
-- request (Play while the game is already running).
--
-- The other scripts register their listeners with MP_Gate.addListener instead of
-- EventManager.addModListener; they are handed to the game when the mod becomes active.
-- Tests set MP_Gate = { forced = true } before loading the scripts.
--
--
-- Author:	divadsn
-- Date:	19/12/2026
--
--

MP_Gate = MP_Gate or {};

MP_Gate.LAUNCH_MAX_AGE	= 600;		-- s: older join requests do not wake the mod
MP_Gate.CHECK_INTERVAL	= 2.0;		-- s between looks at MP_Launch.lua in the main menu
MP_Gate.RECONNECT_MAX_AGE	= 120;	-- s: a reconnect marker older than this is ignored

MP_Gate.active		= false;
MP_Gate.reason		= nil;
MP_Gate.listeners	= {};
MP_Gate.checkTimer	= 0;

function MP_Gate.loadSettings(name)
	if File == nil or File.loadSettings == nil then
		return nil;
	end;
	local ok, t = pcall(File.loadSettings, name);
	return ok and type(t) == "table" and t or nil;
end;

--- The launcher's join request if it is recent enough, else nil.
function MP_Gate.freshLaunch()
	local launch = MP_Gate.loadSettings("MP_Launch");
	if launch == nil or launch.mode ~= "join" or launch.id == nil then
		return nil;
	end;
	local written = tonumber(launch.time);
	if written == nil or os == nil or os.time == nil or math.abs(os.time() - written) > MP_Gate.LAUNCH_MAX_AGE then
		return nil;
	end;
	return launch;
end;

--- The game's own state file: { launchDone = "<id>", reconnect = { time, port, name, server, menu } }.
function MP_Gate.loadState()
	return MP_Gate.loadSettings("MP_State") or {};
end;

function MP_Gate.saveState(state)
	if File == nil or File.saveSettings == nil then
		return false;
	end;
	local reconnect = state.reconnect;
	local text = string.format("return { launchDone = %q, reconnect = %s };", tostring(state.launchDone or ""),
		reconnect == nil and "nil" or string.format("{ time = %d, port = %d, name = %q, server = %q, menu = %s }",
			tonumber(reconnect.time) or 0, tonumber(reconnect.port) or 0, tostring(reconnect.name or ""),
			tostring(reconnect.server or ""), tostring(reconnect.menu == true)));
	return (pcall(File.saveSettings, "MP_State", text));
end;

--- The reconnect marker (pause menu "Reconnect") if it is recent and unused, else nil.
function MP_Gate.freshReconnect()
	local marker = MP_Gate.loadState().reconnect;
	local written = type(marker) == "table" and tonumber(marker.time) or nil;
	if written == nil or written <= 0 or os == nil or os.time == nil or math.abs(os.time() - written) > MP_Gate.RECONNECT_MAX_AGE then
		return nil;
	end;
	return marker;
end;

--- Writes the reconnect marker (port and player name of the session), or clears it.
---@param port number|nil nil clears the marker
---@param name string|nil
---@param server string|nil the server's name: several may answer in the local network
---@param menu boolean|nil joined from the main menu's server list, not by the launcher
function MP_Gate.writeReconnect(port, name, server, menu)
	local state = MP_Gate.loadState();
	state.reconnect = port ~= nil and { time = os.time(), port = port, name = name, server = server, menu = menu } or nil;
	return MP_Gate.saveState(state);
end;

--- The id of the last join request the session used, or "".
function MP_Gate.launchDoneId()
	local done = MP_Gate.loadState().launchDone;
	return done ~= nil and tostring(done) or "";
end;

--- Remembers the join request the session used: leaving a map back to the menu (the Lua
--- VM restarts) doesn't join it again.
function MP_Gate.setLaunchDone(id)
	local state = MP_Gate.loadState();
	state.launchDone = tostring(id);
	return MP_Gate.saveState(state);
end;

function MP_Gate.addListener(listener)
	table.insert(MP_Gate.listeners, listener);
	if MP_Gate.active then
		EventManager.addModListener(listener);
	end;
end;

function MP_Gate.activate(reason)
	if MP_Gate.active then
		return;
	end;
	MP_Gate.active = true;
	MP_Gate.reason = reason;
	for _, listener in ipairs(MP_Gate.listeners) do
		EventManager.addModListener(listener);
	end;
	printf("[MP] Multiplayer mod active: %s.", reason);
end;

--- While inactive: wake up in the main menu when the launcher asks to join.
function MP_Gate:updateNoPause(dt)
	if MP_Gate.active or g_scenario ~= nil or g_GUI == nil or g_GUI.activeScreen == nil then
		return;
	end;
	MP_Gate.checkTimer = MP_Gate.checkTimer - dt;
	if MP_Gate.checkTimer > 0 then
		return;
	end;
	MP_Gate.checkTimer = MP_Gate.CHECK_INTERVAL;
	local launch = MP_Gate.freshLaunch();
	if launch ~= nil and tostring(launch.id) ~= MP_Gate.launchDoneId() then
		MP_Gate.activate("started by the MP launcher");
	end;
end;

function MP_Gate.decide()
	local dev = MP_Gate.loadSettings("MP_Dev");
	if MP_Gate.forced then
		MP_Gate.activate("forced");
	elseif dev ~= nil then
		MP_Config.DEBUG_KEYS = dev.debugKeys ~= false;
		MP_Gate.activate("developer mode (MP_Dev.lua)");
	elseif MP_Gate.freshLaunch() ~= nil then
		MP_Gate.activate("started by the MP launcher");
	elseif MP_Gate.freshReconnect() ~= nil then
		MP_Gate.activate("reconnecting to the server");
	else
		EventManager.addModListener(MP_Gate);
	end;
end;

MP_Gate.decide();
