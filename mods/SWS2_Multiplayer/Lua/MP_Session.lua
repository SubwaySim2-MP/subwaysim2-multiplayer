--
--
-- U-Bahn Sim Berlin
-- Module MP_Session.lua
--
-- Client session with the dedicated server (mp-server): discovery, join
-- handshake, heartbeat with round trip time, timeouts, player list and chat.
--
-- Connecting: Network.startServer(port) opens the game's socket on a random local port;
-- `port` is where its broadcasts go. The client broadcasts DISCOVER to MP_Config.PORT for
-- a few seconds; the server (same PC or LAN) answers to the game's address, the client
-- joins the first server that answered. JOIN_REQUEST is repeated until it is answered;
-- a new nonce starts a new session (reliable channel from 0) on both sides.
--
--
-- Author:	divadsn
-- Date:	15/12/2026
--
--

MP_Session = MP_Session or {};

MP_Session.role			= MP_Session.role or nil;		-- nil or "client"
MP_Session.SERVER_ID	= 0;							-- player id of chat messages from the server

local function nowMs()
	return math.floor(MP_Net.now() * 1000) % 4294967296;
end;

local function makeNonce()
	return (math.random(1, 1073741823) + os.time() * 7919 + nowMs()) % 4294967296;
end;

local function sanitize(text, maxLength)
	text = tostring(text or ""):gsub("[%c]", " ");
	if #text > maxLength then
		text = text:sub(1, maxLength);
	end;
	return text;
end;

function MP_Session.getPlayerName()
	if MP_Session.playerName == nil then
		MP_Session.playerName = sanitize(MP_Config.PLAYER_NAME or ("Player" .. math.random(100, 999)), MP_Config.MAX_NAME_LENGTH);
	end;
	return MP_Session.playerName;
end;

function MP_Session.getMapName()
	if g_scenario ~= nil and g_scenario.mapName ~= nil then
		return tostring(g_scenario.mapName);
	end;
	return "";
end;

--- Shows a message on screen (in game) and in the log.
function MP_Session.notify(text, ...)
	if select("#", ...) > 0 then
		text = string.format(text, ...);
	end;

	MP_Net.log("%s", text);

	if g_scenario ~= nil and g_scenario.playMessage ~= nil then
		pcall(g_scenario.playMessage, g_scenario, { { transcript = "[MP] " .. text } });
	end;
end;

---------------------------------------------------------------------------------------
-- start / stop

function MP_Session:join()
	if self.role ~= nil then
		MP_Session.notify("Already connected or connecting.");
		return false;
	end;

	if not MP_Net:open(MP_Config.PORT) then
		MP_Session.notify("Could not open the network socket.");
		return false;
	end;

	self.role			= "client";
	self.state			= "scanning";
	self.foundServers	= {};		-- connection -> SERVER_INFO data
	self.scanNonce		= makeNonce();
	self.scanEnd		= MP_Net.now() + MP_Config.DISCOVERY_DURATION;
	self.discoveryTimer	= 0;
	self.server			= nil;
	self.players		= {};
	MP_Net:setHandler(self);

	MP_Session.notify("Searching for servers (UDP port %d)...", MP_Config.PORT);
	return true;
end;

function MP_Session:stop(reason)
	if self.role == "client" and self.server ~= nil then
		MP_Net:send(self.server.connection, MP_Msg.LEAVE, {});
		MP_Net:send(self.server.connection, MP_Msg.LEAVE, {});
	end;

	if self.role ~= nil then
		MP_Session.notify("Multiplayer stopped%s.", reason and (": " .. reason) or "");
		self.lastStopReason = reason;		-- for the main menu dialog (MP_MenuDialog)
	end;

	MP_Net:setHandler(nil);
	MP_Net:close();

	self.role		= nil;
	self.state		= nil;
	self.server		= nil;
	self.loading	= false;
	self.players	= {};
	MP_World:reset();
end;

---------------------------------------------------------------------------------------
-- messages (called by MP_Net)

function MP_Session:onMessage(connection, msgType, data)
	local fromServer = self.server ~= nil and connection == self.server.connection;
	if fromServer then
		self.server.lastRecv = MP_Net.now();
	end;

	if fromServer and self.state == "connected" and MP_World:onMessage(msgType, data) then
		return;
	end;

	if msgType == MP_Msg.SERVER_INFO then
		if self.state == "scanning" and data.nonce == self.scanNonce and self.foundServers[connection] == nil then
			self.foundServers[connection] = data;
			MP_Session.notify("Found server '%s' (%d/%d players, map %s, protocol %d).",
				data.serverName, data.players, data.maxPlayers, data.mapName ~= "" and data.mapName or "-", data.version);
		end;

	elseif msgType == MP_Msg.JOIN_ACCEPT then
		if self.state == "joining" and fromServer and data.nonce == self.server.nonce then
			self.state				= "connected";
			self.server.playerId	= data.playerId;
			self.server.serverName	= data.serverName;
			self.server.mapName		= data.mapName;
			self.pingTimer			= 0;
			self.pingSeq			= 0;
			MP_Session.notify("Joined '%s' as player %d. Server map: %s, world time %s.",
				data.serverName, data.playerId, data.mapName ~= "" and data.mapName or "-",
				os.date("!%Y-%m-%d %H:%M:%S", data.worldTime));
		end;

	elseif msgType == MP_Msg.JOIN_REJECT then
		if self.state == "joining" and fromServer and data.nonce == self.server.nonce then
			self:stop("join rejected (" .. data.reason .. ")");
		elseif self.state == "connected" and fromServer and data.nonce == self.server.nonce then
			-- turned down later: the map has loaded and is not the server's (MP_MapCheck)
			self:stop(data.reason);
			MP_GameMode.showText("Multiplayer\n\n" .. data.reason .. ".");
		end;

	elseif msgType == MP_Msg.PONG then
		if fromServer then
			local now = nowMs();
			local rtt = (now - data.clientTime) % 4294967296;
			self.server.rtt			= rtt;
			self.server.clockOffset	= data.serverTime + rtt / 2 - now;	-- server clock - own clock, ms
		end;

	elseif msgType == MP_Msg.LEAVE then
		if fromServer then
			self:stop("server closed");
		end;
	end;
end;

function MP_Session:onReliableMessage(connection, msgType, data)
	if self.server == nil or connection ~= self.server.connection then
		MP_Net:removeChannel(connection);
		return;
	end;

	self.server.lastRecv = MP_Net.now();

	if MP_World:onReliableMessage(msgType, data) then
		return;
	end;

	if msgType == MP_Msg.PLAYER_LIST then
		self.players = data.players;
		MP_Net.log("Players: %s", self:getPlayerListText());

	elseif msgType == MP_Msg.CHAT then
		self:showChat(data.fromId, data.text);
	end;
end;

---------------------------------------------------------------------------------------
-- update

--- Why a server with another protocol version can't be joined, for the player.
function MP_Session.protocolMismatchText(serverVersion)
	local advice = serverVersion > MP_Config.PROTOCOL_VERSION
		and "your multiplayer mod is too old for this server, install the current one"
		or "the server is older than your multiplayer mod and has to be updated";
	return string.format("%s (mod %s with protocol %d, server protocol %d)",
		advice, MP_Config.MOD_VERSION, MP_Config.PROTOCOL_VERSION, serverVersion);
end;

function MP_Session:beginJoin(connection, info)
	local mapCheck = MP_MapCheck.forJoin(info.mapName);		-- may take a moment: before the clock starts
	self.state	= "joining";
	self.server	= {
		connection	= connection,
		nonce		= makeNonce(),
		serverName	= info.serverName,
		mapCheck	= mapCheck,
		joinStart	= MP_Net.now(),
		lastRecv	= MP_Net.now(),
		rtt			= 0,
	};
	self.joinTimer = 0;

	MP_Net:resetChannel(connection);
	MP_Session.notify("Joining '%s'...", info.serverName);
end;

--- Tells the server that the map is loading (it allows a long silence) or done.
function MP_Session:setLoading(loading)
	if self.state ~= "connected" then
		return;
	end;
	self.loading = loading;
	MP_Net:sendReliable(self.server.connection, MP_Msg.PLAYER_STATE, { state = loading and 1 or 0 });
end;

function MP_Session:update(dt)
	local now = MP_Net.now();

	-- a frame that took long (map loading, a hitch) is our own stall, not the server's
	-- silence: what it sent meanwhile is still waiting in the socket
	local gap = now - (self.lastUpdateAt or now);
	self.lastUpdateAt = now;
	if gap > MP_Config.HITCH and self.server ~= nil and self.server.lastRecv ~= nil then
		self.server.lastRecv = self.server.lastRecv + gap;
	end;

	if self.state == "scanning" then
		self.discoveryTimer = self.discoveryTimer - dt;
		if self.discoveryTimer <= 0 then
			self.discoveryTimer = MP_Config.DISCOVERY_INTERVAL;
			MP_Net:broadcast(MP_Msg.DISCOVER, { nonce = self.scanNonce, version = MP_Config.PROTOCOL_VERSION });
		end;

		if now >= self.scanEnd then
			local connection, info = next(self.foundServers);
			if connection == nil then
				self:stop("no server found (is the server or the MP launcher running?)");
			elseif info.version ~= MP_Config.PROTOCOL_VERSION then
				self:stop(MP_Session.protocolMismatchText(info.version));
			else
				self:beginJoin(connection, info);
			end;
		end;

	elseif self.state == "joining" then
		self.joinTimer = self.joinTimer - dt;
		if self.joinTimer <= 0 then
			self.joinTimer = MP_Config.JOIN_RETRY_INTERVAL;
			MP_Net:send(self.server.connection, MP_Msg.JOIN_REQUEST, {
				nonce		= self.server.nonce,
				version		= MP_Config.PROTOCOL_VERSION,
				playerName	= MP_Session.getPlayerName(),
				mapName		= MP_Session.getMapName(),
				modVersion	= MP_Config.MOD_VERSION,
				mapCheck	= self.server.mapCheck,
			});
		end;

		if now - self.server.joinStart > MP_Config.JOIN_GIVE_UP then
			self:stop("server did not answer the join request");
		end;

	elseif self.state == "connected" then
		self.pingTimer = self.pingTimer - dt;
		if self.pingTimer <= 0 then
			self.pingTimer	= MP_Config.PING_INTERVAL;
			self.pingSeq	= (self.pingSeq + 1) % 65536;
			MP_Net:send(self.server.connection, MP_Msg.PING, { seq = self.pingSeq, clientTime = nowMs(), rtt = self.server.rtt });
		end;

		if now - self.server.lastRecv > (self.loading and MP_Config.LOADING_TIMEOUT or MP_Config.TIMEOUT) then
			self:stop("connection to the server timed out");
		end;
	end;
end;

---------------------------------------------------------------------------------------
-- chat, status

function MP_Session:getPlayerNameById(id)
	if id == MP_Session.SERVER_ID then
		return "Server";
	end;
	for _, player in ipairs(self.players or {}) do
		if player.id == id then
			return player.name;
		end;
	end;
	return "Player " .. tostring(id);
end;

function MP_Session:showChat(fromId, text)
	MP_Session.notify("%s: %s", self:getPlayerNameById(fromId), text);
end;

function MP_Session:sendChat(text)
	text = sanitize(text, MP_Config.MAX_CHAT_LENGTH);

	if self.state ~= "connected" then
		MP_Session.notify("Not connected.");
		return;
	end;

	MP_Net:sendReliable(self.server.connection, MP_Msg.CHAT, { fromId = self.server.playerId, text = text });
	self:showChat(self.server.playerId, text);	-- the server relays it only to the others
end;

function MP_Session:getPlayerListText()
	local parts = {};
	for _, player in ipairs(self.players or {}) do
		table.insert(parts, string.format("%d %s (%d ms)", player.id, player.name, player.rtt));
	end;
	return table.concat(parts, ", ");
end;

function MP_Session:getStatusText()
	local stats = MP_Net.stats;
	local traffic = string.format("packets sent %d, received %d, resent %d, errors %d", stats.sent, stats.received, stats.resent, stats.errors);

	if self.role == nil then
		return string.format("Not connected (name %s, Network module %s).", MP_Session.getPlayerName(), MP_Net.isAvailable() and "available" or "MISSING");
	end;

	local server = self.server;
	if server == nil then
		return string.format("%s | %s", self.state, traffic);
	end;

	return string.format("%s, server '%s', player %s, RTT %d ms, clock offset %d ms, %d unacked | players: %s | %s | %s",
		self.state, server.serverName or "?", tostring(server.playerId), server.rtt or 0, math.floor(server.clockOffset or 0),
		MP_Net:getPendingCount(server.connection), self:getPlayerListText(), MP_World:getStatusText() .. (MP_Puppets ~= nil and (", " .. MP_Puppets:getStatusText()) or "") .. (MP_Signals ~= nil and (", signals: " .. MP_Signals:getStatusText()) or "") .. (MP_Takeover ~= nil and (", take-over: " .. MP_Takeover:getStatusText()) or "") .. (MP_Doors ~= nil and (", " .. MP_Doors.getStatusText()) or "") .. (MP_Vehicle ~= nil and (", " .. MP_Vehicle.getStatusText()) or "") .. (MP_Avatars ~= nil and (", " .. MP_Avatars.getStatusText()) or ""), traffic);
end;

---------------------------------------------------------------------------------------
-- MP launcher: it writes My Games/SubwaySim 2/MP_Launch.lua,
--   return { mode = "join", id = "<new for every Play>", port = <its relay's UDP port>, name = "<player>", time = <Unix s> };
-- Requests older than MP_Gate.LAUNCH_MAX_AGE are ignored (MP_Gate.freshLaunch).
-- In the main menu the client joins through the launcher's relay on that port, once per
-- launch id (remembered in MP_State.lua, as the Lua VM restarts after every map), so
-- leaving a map back to the menu does not join again. mode = "none": launcher stopped.

MP_Session.LAUNCH_CHECK_INTERVAL = 2.0;		-- s between looks at MP_Launch.lua in the main menu

function MP_Session:checkLaunch(dt)
	if g_GUI ~= nil and g_GUI.activeScreen == nil then
		-- still in the intro: look on the first frame a menu is shown (the connect
		-- dialog then appears right after the intro), not up to an interval later
		self.launchTimer = 0;
		return;
	end;
	self.launchTimer = (self.launchTimer or 0) - dt;
	if self.launchTimer > 0 then
		return;
	end;
	self.launchTimer = MP_Session.LAUNCH_CHECK_INTERVAL;
	if self.role ~= nil or g_scenario ~= nil then
		return;
	end;

	-- "Reconnect" in the pause menu: the same server again, once
	local reconnect = MP_Gate.freshReconnect();
	if reconnect ~= nil then
		MP_Gate.writeReconnect(nil);
		local port = tonumber(reconnect.port);
		if port ~= nil and port > 0 and port < 65536 then
			MP_Config.PORT = math.floor(port);
		end;
		if type(reconnect.name) == "string" and reconnect.name ~= "" then
			MP_Config.PLAYER_NAME = reconnect.name;
			MP_Session.playerName = nil;
		end;
		MP_Session.notify("Reconnecting to the server.");
		self:join();
		return;
	end;

	local launch = MP_Gate.freshLaunch();
	if launch == nil then
		return;
	end;
	local id = tostring(launch.id);
	if self.launchDone == nil then
		self.launchDone = MP_Gate.launchDoneId();
	end;
	if self.launchDone == id then
		return;
	end;
	self.launchDone = id;
	MP_Gate.setLaunchDone(id);

	local port = tonumber(launch.port);
	if port ~= nil and port > 0 and port < 65536 then
		MP_Config.PORT = math.floor(port);
	end;
	if type(launch.name) == "string" and launch.name ~= "" then
		MP_Config.PLAYER_NAME = launch.name;
		MP_Session.playerName = nil;
	end;
	MP_Session.notify("Joining the server of the MP launcher.");
	self:join();
end;

---------------------------------------------------------------------------------------
-- game events

function MP_Session:updateNoPause(dt)
	MP_Net:update(dt);

	if self.role == "client" then
		self:update(dt);
	else
		self:checkLaunch(dt);
	end;
end;

--- Leaving a scenario reboots the game's Lua VM: end the session cleanly first.
function MP_Session:onScenarioDestroyed()
	if self.role ~= nil then
		self:stop("left the game");
	end;
end;

function MP_Session:closeGame()
	self:stop("game closed");
end;

MP_Gate.addListener(MP_Session);
