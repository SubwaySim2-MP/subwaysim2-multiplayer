--
--
-- SubwaySim 2 Multiplayer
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
-- The broadcast may not even reach the relay on the same PC (Windows sends it through one
-- network adapter: a VPN's, or an inactive one). The relay then calls the game's socket with
-- a DISCOVER of its own, and the client answers it with its DISCOVER, without a broadcast.
-- The main menu's server list (MP_ServerBrowser) searches in the same way, but goes on for as long
-- as it is open (browse) and joins the server the player picks (joinFound).
--
--
-- Author:	divadsn
-- Date:	15/12/2026
--
--

MP_Session = MP_Session or {};

MP_Session.role			= MP_Session.role or nil;		-- nil, "client" or "browser" (searching for the server list)
MP_Session.SERVER_ID	= 0;							-- player id of chat messages from the server

local function nowMs()
	return math.floor(MP_Net.now() * 1000) % 4294967296;
end;

---------------------------------------------------------------------------------------
-- the server's clock
--
-- Positions come with the time they were true at, on the server's clock (serverTime, `time`).
-- To know how long ago that was, every PONG gives a sample: the server's time in the middle
-- of the round trip. The sample with the shortest round trip is the most exact one; the own
-- idea of the clock moves towards it slowly, so that nothing on screen jumps with it.

MP_Session.CLOCK_SAMPLES	= 16;		-- pings looked at (the last seconds: the PCs' clocks drift)
MP_Session.CLOCK_SETTLE		= 8;		-- the first samples are taken over at once
MP_Session.CLOCK_SLEW		= 20;		-- ms per second the own idea of the clock moves at most
MP_Session.CLOCK_JUMP		= 250;		-- ms: further off, it is set at once
MP_Session.MAX_AGE			= 1.5;		-- s: a time further back is not believed

--- a - b of two u32 times in ms, -2^31..2^31 (they wrap after 49 days).
local function timeDiff(a, b)
	return (a - b + 2147483648) % 4294967296 - 2147483648;
end;
MP_Session.timeDiff = timeDiff;

--- A PONG: when its ping was sent (own clock, ms, with fractions), and the server's time.
function MP_Session:addClockSample(sentAt, serverTime)
	local received = MP_Net.now() * 1000;
	local rtt = math.max(received - sentAt, 0);
	local offset = serverTime + 0.5 - (sentAt + rtt / 2);		-- serverTime is cut to whole ms
	local clock = self.clock;
	if clock == nil then
		clock = { samples = {}, count = 0 };
		self.clock = clock;
	end;

	local best = clock.best;
	if best ~= nil and math.abs(offset - best.offset) > (rtt + best.rtt) / 2 + 50 then
		-- can't both be right: one of the clocks was set, or stood still while the map loaded
		clock.samples, clock.count = {}, 0;
	end;
	table.insert(clock.samples, { rtt = rtt, offset = offset });
	if #clock.samples > MP_Session.CLOCK_SAMPLES then
		table.remove(clock.samples, 1);
	end;
	clock.count = clock.count + 1;
	best = nil;
	for _, sample in ipairs(clock.samples) do
		if best == nil or sample.rtt <= best.rtt then
			best = sample;
		end;
	end;
	clock.best = best;
	if clock.offset == nil or clock.count <= MP_Session.CLOCK_SETTLE or math.abs(best.offset - clock.offset) > MP_Session.CLOCK_JUMP then
		clock.offset = best.offset;
	end;
	return rtt;
end;

function MP_Session:updateClock(dt)
	local clock = self.clock;
	if clock ~= nil and clock.offset ~= nil then
		local step = MP_Session.CLOCK_SLEW * dt;
		clock.offset = clock.offset + math.max(-step, math.min(step, clock.best.offset - clock.offset));
	end;
end;

--- The server's clock now, in ms (as serverTime), or nil while it isn't known.
---@return number|nil
function MP_Session:serverNow()
	local clock = self.clock;
	if clock == nil or clock.offset == nil then
		return nil;
	end;
	return (MP_Net.now() * 1000 + clock.offset) % 4294967296;
end;

--- Seconds since a time on the server's clock; 0 while the clock isn't known, or for an
--- impossible time.
function MP_Session:ageOf(serverTime)
	local serverNow = self:serverNow();
	if serverNow == nil or serverTime == nil then
		return 0;
	end;
	return math.max(0, math.min(MP_Session.MAX_AGE, timeDiff(serverNow, serverTime) / 1000));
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

--- This player's own key: random, made once and saved (MP_Key.lua), and sent to every server
--- joined. The server counts its pauses for it (strikes, takeback); without it, no take-over.
---@return string
function MP_Session.playerKey()
	local saved = MP_Gate.loadSettings("MP_Key");
	if saved ~= nil and type(saved.key) == "string" and #saved.key == 32 and saved.key:match("^%x+$") then
		MP_Session.key = saved.key;
	elseif MP_Session.key == nil then
		local random = MP_Identity.generator(tostring(os.time()) .. tostring(nowMs()) .. tostring({})
			.. tostring(math.random()) .. tostring(os.clock()));
		local digits = {};
		for i = 1, 32 do
			digits[i] = string.format("%x", random(0, 15));
		end;
		MP_Session.key = table.concat(digits);		-- kept for this run, should saving fail
		if File ~= nil and File.saveSettings ~= nil then
			pcall(File.saveSettings, "MP_Key", string.format("return { key = %q };", MP_Session.key));
		end;
	end;
	return MP_Session.key;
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

---@param serverName string|nil the server to join if several answer; nil: any
function MP_Session:join(serverName)
	self:stopBrowsing();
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
	self.wantedServer	= serverName ~= "" and serverName or nil;
	self.fromMenu		= false;	-- joined from the main menu's server list: "Leave server" goes back there
	self.foundServers	= {};		-- connection -> SERVER_INFO data
	self.calledBy		= {};		-- connection -> true: relays that called, see onMessage
	self.scanNonce		= makeNonce();
	self.scanEnd		= MP_Net.now() + MP_Config.DISCOVERY_DURATION;
	self.discoveryTimer	= 0;
	self.server			= nil;
	self.players		= {};
	self.clock			= nil;
	self.lost			= nil;
	MP_Net:setHandler(self);

	MP_Session.notify("Searching for servers (UDP port %d)...", MP_Config.PORT);
	return true;
end;

--- Searches for servers in the local network until stopBrowsing or joinFound; foundServers
--- holds the ones that answer.
---@return boolean browsing
function MP_Session:browse()
	if self.role ~= nil then
		return self.role == "browser";
	end;
	MP_Config.PORT = MP_Config.LAN_PORT;
	if not MP_Net:open(MP_Config.PORT) then
		return false;
	end;
	self.role			= "browser";
	self.state			= "browsing";
	self.foundServers	= {};		-- connection -> SERVER_INFO data, seenAt
	self.scanNonce		= makeNonce();
	self.discoveryTimer	= 0;
	self.server			= nil;
	MP_Net:setHandler(self);
	return true;
end;

function MP_Session:stopBrowsing()
	if self.role ~= "browser" then
		return;
	end;
	MP_Net:setHandler(nil);
	MP_Net:close();
	self.role, self.state = nil, nil;
	self.foundServers = {};
end;

function MP_Session:updateBrowsing(dt)
	if self.role ~= "browser" then
		return;
	end;
	self.discoveryTimer = self.discoveryTimer - dt;
	if self.discoveryTimer <= 0 then
		self.discoveryTimer = MP_Config.DISCOVERY_INTERVAL;
		MP_Net:broadcast(MP_Msg.DISCOVER, { nonce = self.scanNonce, version = MP_Config.PROTOCOL_VERSION });
	end;
	local now = MP_Net.now();
	for connection, info in pairs(self.foundServers) do
		if now - info.seenAt > MP_Config.BROWSE_TIMEOUT then
			self.foundServers[connection] = nil;
		end;
	end;
end;

--- Joins a server of the list; from here on as after a search (MP_MenuDialog shows how it goes).
---@return boolean joining
function MP_Session:joinFound(connection)
	local info = self.role == "browser" and self.foundServers[connection] or nil;
	if info == nil then
		return false;
	end;
	self.role		= "client";
	self.fromMenu	= true;
	self.players	= {};
	self.clock		= nil;
	self:beginJoin(connection, info);
	return true;
end;

--- The server to join after a search: the wanted one, or the only one, or any if none is wanted.
---@return any connection
---@return table|nil info
function MP_Session:pickServer()
	if self.wantedServer ~= nil then
		for connection, info in pairs(self.foundServers) do
			if info.serverName == self.wantedServer then
				return connection, info;
			end;
		end;
		local first = next(self.foundServers);
		if first ~= nil and next(self.foundServers, first) ~= nil then
			return nil;
		end;
	end;
	return next(self.foundServers);
end;

---@param reason string|nil
---@param mapGoes boolean|nil the scenario is being destroyed, or the game closes
function MP_Session:stop(reason, mapGoes)
	if self.role == "client" and self.server ~= nil then
		MP_Net:send(self.server.connection, MP_Msg.LEAVE, {});
		MP_Net:send(self.server.connection, MP_Msg.LEAVE, {});
	end;

	if self.role ~= nil then
		MP_Session.notify("Multiplayer stopped%s.", reason and (": " .. reason) or "");
		self.lastStopReason = reason;		-- for the main menu dialog (MP_MenuDialog)
	end;

	-- before the trains go (MP_World:reset): the game must not keep a task of one of them
	if not mapGoes and MP_Takeover ~= nil then
		local ok, err = pcall(MP_Takeover.onSessionEnd, MP_Takeover);
		if not ok then
			MP_Net.log("Error letting go of the train: %s", tostring(err));
		end;
	end;

	MP_Net:setHandler(nil);
	MP_Net:close();

	self.lost		= nil;
	self.role		= nil;
	self.state		= nil;
	self.server		= nil;
	self.loading	= false;
	self.players	= {};
	MP_World:reset();
end;

--- The server ended the session, or is gone. A player on its map is asked what now
--- (MP_GameMode:updateLost); after the player's own leave or reconnect nobody asks.
---@param reason string for stop
---@param text string what happened, for the player: "$MP_..." or the server's own words
---@param final boolean|nil joining again doesn't help
function MP_Session:lose(reason, text, final)
	local wasConnected = self.state == "connected";
	self:stop(reason);
	if wasConnected then
		self.lost = { text = text, final = final };
	end;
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
		if self.state == "browsing" then
			if data.nonce == self.scanNonce then
				data.seenAt = MP_Net.now();
				self.foundServers[connection] = data;
			end;
		elseif self.state == "scanning" and data.nonce == self.scanNonce and self.foundServers[connection] == nil then
			self.foundServers[connection] = data;
			MP_Session.notify("Found server '%s' (%d/%d players, map %s, protocol %d).",
				data.serverName, data.players, data.maxPlayers, data.mapName ~= "" and data.mapName or "-", data.version);
		end;

	elseif msgType == MP_Msg.DISCOVER then
		-- a relay on this PC calls: the broadcast didn't get to it, or its answer not here
		if self.state == "browsing" then
			MP_Net:send(connection, MP_Msg.DISCOVER, { nonce = self.scanNonce, version = MP_Config.PROTOCOL_VERSION });
		elseif self.state == "scanning" and next(self.foundServers) == nil then
			if not self.calledBy[connection] then
				self.calledBy[connection] = true;
				self.scanEnd = MP_Net.now() + MP_Config.DISCOVERY_DURATION;		-- time for the server's answer
				MP_Net.log("Called by the relay (%s), searching through it.", tostring(connection));
			end;
			MP_Net:send(connection, MP_Msg.DISCOVER, { nonce = self.scanNonce, version = MP_Config.PROTOCOL_VERSION });
		end;

	elseif msgType == MP_Msg.JOIN_ACCEPT then
		if self.state == "joining" and fromServer and data.nonce == self.server.nonce then
			self.state				= "connected";
			self.server.playerId	= data.playerId;
			self.server.serverName	= data.serverName;
			self.lastServerName		= data.serverName;		-- for "Reconnect" after the session
			self.server.mapName		= data.mapName;
			self.pingTimer			= 0;
			self.pingSeq			= 0;
			self.pings				= {};		-- seq -> own time it was sent (ms)
			self.clock				= nil;
			local ok, key = pcall(MP_Session.playerKey);
			if ok and key ~= nil then
				MP_Net:sendReliable(connection, MP_Msg.PLAYER_KEY, { key = key });
			elseif not ok then
				MP_Session.notify("No player key: %s", tostring(key));
			end;
			MP_Session.notify("Joined '%s' as player %d. Server map: %s, world time %s.",
				data.serverName, data.playerId, data.mapName ~= "" and data.mapName or "-",
				os.date("!%Y-%m-%d %H:%M:%S", data.worldTime));
		end;

	elseif msgType == MP_Msg.JOIN_REJECT then
		if not fromServer or data.nonce ~= self.server.nonce or (self.state ~= "joining" and self.state ~= "connected") then
			return;
		end;
		local reason = data.reason;
		if MP_MapCheck ~= nil and MP_MapCheck.explain ~= nil then
			reason = MP_MapCheck.explain(reason, self.server.mapName);		-- names the mod that changes the map
		end;
		if self.state == "joining" then
			self:stop("join rejected (" .. reason .. ")");
		else
			-- removed: kicked, banned, away, or the loaded map is not the server's (MP_MapCheck)
			self:lose(reason, reason, data.final == 1);
		end;

	elseif msgType == MP_Msg.PONG then
		if fromServer then
			local sentAt = self.pings ~= nil and self.pings[data.seq] or nil;
			if sentAt ~= nil then		-- nil: a duplicate
				self.pings[data.seq] = nil;
				local rtt = self:addClockSample(sentAt, data.serverTime);
				self.server.rtt			= math.max(1, math.floor(rtt + 0.5));		-- 0: not known
				self.server.clockOffset	= self.clock.offset;		-- server clock - own clock, ms
				MP_Net:setPing(connection, self.clock.best.rtt / 1000);
			end;
		end;

	elseif msgType == MP_Msg.LEAVE then
		if fromServer then
			self:lose("server closed", "$MP_Lost_ServerClosed");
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

--- Tells the server that somebody is at the controls (MP_Activity).
function MP_Session:sendActive()
	MP_Net:sendReliable(self.server.connection, MP_Msg.PLAYER_STATE, { state = 2 });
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
			local connection, info = self:pickServer();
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
		self:updateClock(dt);
		self.pingTimer = self.pingTimer - dt;
		if self.pingTimer <= 0 then
			self.pingTimer	= self.pingSeq < MP_Config.PING_FAST_COUNT and MP_Config.PING_FAST_INTERVAL or MP_Config.PING_INTERVAL;
			self.pingSeq	= (self.pingSeq + 1) % 65536;
			self.pings[self.pingSeq] = now * 1000;
			self.pings[(self.pingSeq - 60) % 65536] = nil;		-- lost ones
			MP_Net:send(self.server.connection, MP_Msg.PING, { seq = self.pingSeq, clientTime = nowMs(), rtt = self.server.rtt });
		end;

		if now - self.server.lastRecv > (self.loading and MP_Config.LOADING_TIMEOUT or MP_Config.TIMEOUT) then
			self:lose("connection to the server timed out", "$MP_Lost_Timeout");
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
		MP_Net:getPendingCount(server.connection), self:getPlayerListText(), MP_World:getStatusText() .. (MP_Puppets ~= nil and (", " .. MP_Puppets:getStatusText()) or "") .. (MP_Signals ~= nil and (", signals: " .. MP_Signals:getStatusText()) or "") .. (MP_Takeover ~= nil and (", take-over: " .. MP_Takeover:getStatusText()) or "") .. (MP_Coupling ~= nil and (", " .. MP_Coupling.getStatusText()) or "") .. (MP_Doors ~= nil and (", " .. MP_Doors.getStatusText()) or "") .. (MP_Vehicle ~= nil and (", " .. MP_Vehicle.getStatusText()) or "") .. (MP_Use ~= nil and (", " .. MP_Use.getStatusText()) or "") .. (MP_Avatars ~= nil and (", " .. MP_Avatars.getStatusText()) or ""), traffic);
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
	if self.role == "client" or g_scenario ~= nil then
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
		self:join(reconnect.server);
		self.fromMenu = reconnect.menu == true;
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
		self:updateBrowsing(dt);
		self:checkLaunch(dt);
	end;
end;

--- Leaving a scenario reboots the game's Lua VM: end the session cleanly first.
function MP_Session:onScenarioDestroyed()
	if self.role ~= nil then
		self:stop("left the game", true);
	end;
end;

function MP_Session:closeGame()
	self:stop("game closed", true);
end;

MP_Gate.addListener(MP_Session);
