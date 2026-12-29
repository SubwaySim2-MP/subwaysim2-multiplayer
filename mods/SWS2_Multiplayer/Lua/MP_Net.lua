--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Net.lua
--
-- Transport on top of the game's native UDP module `Network` (shipping game only):
-- one listen socket, the network listener, sending, and a reliable channel per remote
-- connection (sequence numbers, acks, resend, in-order delivery).
--
-- The game has a single network listener slot (main.lua setNetworkListener). This mod
-- takes it only while its socket is open and releases it on close. Other mods that
-- use the slot (e.g. CustomIO based ones) don't receive packets while multiplayer runs.
--
-- Callbacks into the session (set with MP_Net:setHandler):
--   handler:onMessage(connection, msgType, data)       unreliable message
--   handler:onReliableMessage(connection, msgType, data) reliable message, in order
--
--
-- Author:	divadsn
-- Date:	15/12/2026
--
--

MP_Net = MP_Net or {};
MP_Net.socket		= MP_Net.socket or nil;		-- listen socket from Network.startServer
MP_Net.port			= MP_Net.port or nil;
MP_Net.handler		= MP_Net.handler or nil;
MP_Net.channels		= MP_Net.channels or {};	-- connection -> reliable channel
MP_Net.stats		= MP_Net.stats or { sent = 0, received = 0, resent = 0, errors = 0 };

--- A line for the game's log, with the world's time while it is known (the log's own is UTC).
function MP_Net.log(text, ...)
	local time = MP_World ~= nil and MP_World.getClockText ~= nil and MP_World:getClockText() or nil;
	printf("[MP] " .. (time ~= nil and time .. " " or "") .. text, ...);
end;

function MP_Net.isAvailable()
	return Network ~= nil and Network.startServer ~= nil;
end;

function MP_Net.now()
	return getTimeNoPause();
end;

---------------------------------------------------------------------------------------
-- socket

function MP_Net:open(port)
	if self.socket ~= nil then
		return true;
	end;

	if not MP_Net.isAvailable() then
		MP_Net.log("The native Network module is not available (only in the shipping game).");
		return false;
	end;

	local ok, socket = pcall(Network.startServer, port);
	if not ok or socket == nil then
		MP_Net.log("Could not open UDP port %d: %s", port, tostring(socket));
		return false;
	end;

	self.socket		= socket;
	self.port		= port;
	self.channels	= {};
	self:installListener();
	MP_Net.log("UDP port %d open (socket %s).", port, tostring(socket));

	return true;
end;

function MP_Net:close()
	if self.socket ~= nil then
		pcall(Network.closeSocket, self.socket);
		self:releaseListener();
		MP_Net.log("UDP port %d closed.", self.port or 0);
	end;

	self.socket		= nil;
	self.port		= nil;
	self.channels	= {};
end;

function MP_Net:isOpen()
	return self.socket ~= nil;
end;

function MP_Net:setHandler(handler)
	self.handler = handler;
end;

---------------------------------------------------------------------------------------
-- listener

MP_NetListener = MP_NetListener or {};

function MP_NetListener:onPacketReceived(connection)
	local header = Network.readUInt8();

	if header == MP_Config.PACKET_HEADER then
		local ok, err = pcall(MP_Net.onPacket, MP_Net, connection);
		if not ok then
			MP_Net.stats.errors = MP_Net.stats.errors + 1;
			MP_Net.log("Bad packet from %s: %s", tostring(connection), tostring(err));
		end;
	end;
end;

function MP_Net:installListener()
	setNetworkListener(MP_NetListener);
end;

function MP_Net:releaseListener()
	disableNetworkListener(MP_NetListener);	-- only clears the slot if it is still ours
end;

---------------------------------------------------------------------------------------
-- receiving

function MP_Net:onPacket(connection)
	local msgType = Network.readUInt8();
	MP_Net.stats.received = MP_Net.stats.received + 1;

	if msgType == MP_Msg.RELIABLE then
		local seq		= Network.readUInt16();
		local inner		= Network.readUInt8();
		local schema	= MP_Protocol.SCHEMA[inner];
		if schema == nil then
			error("unknown reliable message type " .. tostring(inner));
		end;

		local data = MP_Protocol.readFields(schema);
		self:onReliable(connection, seq, inner, data);
		return;
	end;

	local schema = MP_Protocol.SCHEMA[msgType];
	if schema == nil then
		error("unknown message type " .. tostring(msgType));
	end;

	local data = MP_Protocol.readFields(schema);

	if MP_Config.VERBOSE then
		MP_Net.log("<- %s from %s", MP_Protocol.getName(msgType), tostring(connection));
	end;

	if msgType == MP_Msg.ACK then
		local channel = self.channels[connection];
		if channel ~= nil then
			channel.pending[data.seq] = nil;
		end;
		return;
	end;

	if self.handler ~= nil then
		self.handler:onMessage(connection, msgType, data);
	end;
end;

function MP_Net:onReliable(connection, seq, msgType, data)
	-- always acknowledge, also duplicates (the first ack may have been lost)
	self:send(connection, MP_Msg.ACK, { seq = seq });

	local channel = self:getChannel(connection);
	local diff = MP_Protocol.seqDiff(seq, channel.nextRecvSeq);

	if diff < 0 or diff > MP_Config.RELIABLE_WINDOW then
		return;	-- duplicate or nonsense
	end;

	channel.held[seq] = { msgType = msgType, data = data };

	-- deliver in order
	while channel.held[channel.nextRecvSeq] ~= nil do
		local message = channel.held[channel.nextRecvSeq];
		channel.held[channel.nextRecvSeq] = nil;
		channel.nextRecvSeq = (channel.nextRecvSeq + 1) % 65536;

		if MP_Config.VERBOSE then
			MP_Net.log("<= %s from %s", MP_Protocol.getName(message.msgType), tostring(connection));
		end;

		if self.handler ~= nil then
			self.handler:onReliableMessage(connection, message.msgType, message.data);
		end;

		-- the handler may have reset or removed the channel
		if self.channels[connection] ~= channel then
			return;
		end;
	end;
end;

---------------------------------------------------------------------------------------
-- sending

local function writePacket(msgType, data, reliableSeq, reliableType)
	if reliableSeq ~= nil then
		MP_Protocol.beginPacket(MP_Msg.RELIABLE);
		Network.writeUInt16(reliableSeq);
		Network.writeUInt8(reliableType);
		MP_Protocol.writeFields(MP_Protocol.SCHEMA[reliableType], data);
	else
		MP_Protocol.beginPacket(msgType);
		MP_Protocol.writeFields(MP_Protocol.SCHEMA[msgType], data);
	end;
end;

local function sendWith(sendFunction, target, msgType, data, reliableSeq, reliableType)
	local ok, err = pcall(function()
		writePacket(msgType, data, reliableSeq, reliableType);
		sendFunction(target);
	end);

	if not ok then
		MP_Net.stats.errors = MP_Net.stats.errors + 1;
		MP_Net.log("Sending %s failed: %s", MP_Protocol.getName(reliableType or msgType), tostring(err));
		return false;
	end;

	MP_Net.stats.sent = MP_Net.stats.sent + 1;
	return true;
end;

--- Sends an unreliable message to a remote connection.
function MP_Net:send(connection, msgType, data)
	if MP_Config.VERBOSE and msgType ~= MP_Msg.ACK then
		MP_Net.log("-> %s to %s", MP_Protocol.getName(msgType), tostring(connection));
	end;

	return sendWith(Network.sendBuffer, connection, msgType, data or {});
end;

--- Broadcasts an unreliable message on the LAN (to MP_Config.PORT).
function MP_Net:broadcast(msgType, data)
	if self.socket == nil then
		return false;
	end;

	return sendWith(Network.sendBroadcast, self.socket, msgType, data or {});
end;

--- Sends a reliable message; it is resent until acknowledged.
function MP_Net:sendReliable(connection, msgType, data)
	local channel	= self:getChannel(connection);
	local seq		= channel.nextSendSeq;
	channel.nextSendSeq = (seq + 1) % 65536;

	channel.pending[seq] = { msgType = msgType, data = data or {}, lastSent = MP_Net.now(), tries = 0 };

	if MP_Config.VERBOSE then
		MP_Net.log("=> %s #%d to %s", MP_Protocol.getName(msgType), seq, tostring(connection));
	end;

	return sendWith(Network.sendBuffer, connection, nil, data or {}, seq, msgType);
end;

---------------------------------------------------------------------------------------
-- channels

function MP_Net:getChannel(connection)
	local channel = self.channels[connection];

	if channel == nil then
		channel = { nextSendSeq = 0, nextRecvSeq = 0, pending = {}, held = {} };
		self.channels[connection] = channel;
	end;

	return channel;
end;

--- Starts the reliable channel of a connection from sequence 0 (new session).
function MP_Net:resetChannel(connection)
	self.channels[connection] = nil;
	return self:getChannel(connection);
end;

function MP_Net:removeChannel(connection)
	self.channels[connection] = nil;
end;

function MP_Net:getPendingCount(connection)
	local channel = self.channels[connection];
	local count = 0;

	if channel ~= nil then
		for _ in pairs(channel.pending) do
			count = count + 1;
		end;
	end;

	return count;
end;

--- The round trip to a connection (s), measured by the session's pings: how long to wait
--- for an acknowledgement.
function MP_Net:setPing(connection, ping)
	self:getChannel(connection).ping = ping;
end;

--- Seconds until a reliable message is sent again after `tries` resends: soon after its
--- acknowledgement should have come, then ever more rarely (as the server's resend_after).
function MP_Net.resendAfter(ping, tries)
	local first = MP_Config.RESEND_INTERVAL;
	if ping ~= nil then
		first = math.max(MP_Config.RESEND_MIN, math.min(MP_Config.RESEND_MAX, 2 * ping + 0.05));
	end;
	return math.min(first * 2 ^ math.min(tries, 8), MP_Config.RESEND_MAX);
end;

function MP_Net:update(dt)
	if self.socket == nil then
		return;
	end;

	local now = MP_Net.now();

	for connection, channel in pairs(self.channels) do
		for seq, message in pairs(channel.pending) do
			if now - message.lastSent >= MP_Net.resendAfter(channel.ping, message.tries) then
				message.lastSent = now;
				message.tries = message.tries + 1;
				MP_Net.stats.resent = MP_Net.stats.resent + 1;
				sendWith(Network.sendBuffer, connection, nil, message.data, seq, message.msgType);
			end;
		end;
	end;
end;
