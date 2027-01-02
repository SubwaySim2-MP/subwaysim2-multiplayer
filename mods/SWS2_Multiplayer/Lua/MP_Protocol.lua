--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Protocol.lua
--
-- Message types and their schemas. A packet is:
--   u8 MP_Config.PACKET_HEADER, u8 message type, fields of the schema
-- A reliable message is wrapped:
--   u8 header, u8 MP_Msg.RELIABLE, u16 sequence, u8 inner type, fields of the inner schema
--
-- Field kinds: u8 u16 u32 i32 str, fix (i32 in 1/1000, the native Network has no
-- floats) and list (u8 count, then the sub-schema per item).
--
-- Messages are decoded completely into a table before they are handled, so a handler
-- may write a reply without mixing up the native read and write buffers.
--
--
-- Author:	divadsn
-- Date:	15/12/2026
-- Updated: divadsn - 02/01/2027 (TRAIN_SPAWN unit, TRAIN_COUPLING, PLAYER_COUPLING, protocol 32)
--
--

MP_Protocol = MP_Protocol or {};

MP_Msg = {
	DISCOVER		= 1,	-- client -> broadcast; relay -> client: a call, answered with the client's own
	SERVER_INFO		= 2,	-- server -> client
	JOIN_REQUEST	= 3,	-- client -> server, repeated until answered
	JOIN_ACCEPT		= 4,	-- server -> client
	JOIN_REJECT		= 5,	-- server -> client
	PING			= 6,	-- client -> server
	PONG			= 7,	-- server -> client
	LEAVE			= 8,	-- both directions
	RELIABLE		= 9,	-- wrapper, see above
	ACK				= 10,	-- acknowledges one reliable sequence number

	-- reliable
	PLAYER_LIST		= 20,	-- server -> clients
	CHAT			= 21,	-- both directions (server relays)
	PLAYER_STATE	= 22,	-- client -> server: loading (long timeout), playing, or somebody is at the controls
	PLAYER_KEY		= 23,	-- client -> server, once after joining: the player's saved key (MP_Session.playerKey)
	TRAIN_SPAWN		= 31,	-- server -> clients: a train appeared (AI traffic)
	TRAIN_REMOVE	= 32,	-- server -> clients: a train left the world (reason: 0 finished, 1 stuck, 2 taken over)
	TRAIN_STOP		= 33,	-- server -> clients: a train stopped (doors open or not), load after people got off, trip and stop
	TRAIN_DEPART	= 34,	-- server -> clients: doors closing, load after people got on
	ROUTE_SET		= 35,	-- server -> clients: a main signal's route set for a train
	ROUTE_CANCEL	= 36,	-- server -> clients: that route is no longer wanted (path changed)
	TRAIN_VEHICLE	= 37,	-- server -> clients: lights, cabs, announcements of a player's train, as far as seen
	TRAIN_PLATFORM	= 38,	-- server -> clients: a train uses another platform at a stop ahead than its timetable has
	TRAIN_DELAY		= 39,	-- server -> clients: how late a train departs from the stops ahead, for the departure boards
	RUNS_CANCELLED	= 46,	-- server -> clients: runs no train will make, for the departure boards
	NIGHT_TRIPS		= 48,	-- server -> clients: Saturday's trips a weekday runs at night too (MP_Night)
	TRAIN_COUPLING	= 49,	-- server -> the train's driver: couple a unit or leave one at a stop ahead (MP_Coupling)
	PLAYER_PLACES	= 47,	-- server -> clients, every 2 s: where all players are, for the track plan
	TAKEOVER_REQUEST = 50,	-- client -> server: I want to drive this train
	TAKEOVER_REPLY	= 51,	-- server -> client: granted or not, and why
	HANDBACK		= 52,	-- client -> server: the AI may drive it again
	TRAIN_CONTROL	= 53,	-- server -> clients: who drives a train (0: the AI)
	PLAYER_TRAIN	= 54,	-- client -> server, unreliable, 20 Hz moving, 10 Hz standing: position of the train the player drives
	PLAYER_DOORS	= 55,	-- client -> server, on change (reliable) and 1 Hz (not): doors of the train the player drives
	PLAYER_VEHICLE	= 56,	-- client -> server, on change: lights, cabs, announcements of the train the player drives
	INTEREST		= 57,	-- client -> server, on change: how much of each player's train can be seen here
	PLAYER_LOOK		= 59,	-- both directions: a player's character (client: playerId 0; server: whose)
	MAP_CHECK		= 60,	-- client -> server, once when a mod's map has loaded: its track
	PLAYER_USE		= 62,	-- client -> server: a door, window or seat of a train the player doesn't drive, please (MP_Use)
	PLAYER_COUPLING	= 63,	-- client -> server: that is done
	TRAIN_USE		= 45,	-- server -> the train's driver, or everyone when nobody drives: do it
	PLAYER_IDLE		= 61,	-- server -> the driver: may go on but stands; the AI drives in some seconds, or now

	-- unreliable, frequent
	WORLD_CLOCK		= 40,	-- server -> clients, 1 Hz: date, time of day, time scale, weather preset
	TRAIN_STATES	= 41,	-- server -> clients, 5 Hz: positions of all trains (in chunks)
	TRAIN_DOORS		= 42,	-- server -> clients, on change (reliable) and 1 Hz (not): doors of a player's train
	AVATARS			= 43,	-- server -> clients, 10 Hz: avatars of the players near
	TRAIN_MOTION	= 44,	-- server -> clients near a player's train: its PLAYER_TRAIN, passed on at once
	PLAYER_AVATAR	= 58,	-- client -> server, 10 Hz moving, 1 Hz still: where the player's avatar is
};

MP_Protocol.SCHEMA = {
	-- DISCOVER and SERVER_INFO stay as they are in every protocol version: with them the
	-- game finds out that the versions differ
	[MP_Msg.DISCOVER]		= { {"nonce", "u32"}, {"version", "u16"} },
	[MP_Msg.SERVER_INFO]	= { {"nonce", "u32"}, {"version", "u16"}, {"serverName", "str"}, {"mapName", "str"}, {"players", "u8"}, {"maxPlayers", "u8"} },
	[MP_Msg.JOIN_REQUEST]	= { {"nonce", "u32"}, {"version", "u16"}, {"playerName", "str"}, {"mapName", "str"}, {"modVersion", "str"},
								{"mapCheck", "str"} },	-- fingerprint of the own map's timetables (MP_MapCheck)
	[MP_Msg.JOIN_ACCEPT]	= { {"nonce", "u32"}, {"playerId", "u16"}, {"serverName", "str"}, {"mapName", "str"}, {"worldTime", "u32"} },
	[MP_Msg.JOIN_REJECT]	= { {"nonce", "u32"}, {"reason", "str"},
								{"final", "u8"} },	-- 1: joining again doesn't help (a ban, another map)
	[MP_Msg.PING]			= { {"seq", "u16"}, {"clientTime", "u32"}, {"rtt", "u16"} },
	[MP_Msg.PONG]			= { {"seq", "u16"}, {"clientTime", "u32"}, {"serverTime", "u32"} },
	[MP_Msg.LEAVE]			= {},
	[MP_Msg.ACK]			= { {"seq", "u16"} },

	[MP_Msg.PLAYER_LIST]	= { {"players", "list", { {"id", "u16"}, {"name", "str"}, {"rtt", "u16"} } } },
	[MP_Msg.CHAT]			= { {"fromId", "u16"}, {"text", "str"} },
	[MP_Msg.PLAYER_STATE]	= { {"state", "u8"} },

	[MP_Msg.TRAIN_SPAWN]	= { {"trainId", "u16"}, {"line", "str"}, {"service", "str"}, {"composition", "str"}, {"length", "fix"}, {"hidden", "u8"}, {"load", "u8"},
								{"tripKey", "str"}, {"tripDay", "u32"}, {"stopIndex", "u8"},
								{"baseComposition", "str"},	-- fallback when `composition` is a repaint
								{"cars", "str"}, {"course", "u16"},	-- car types and numbers, course number (MP_Identity)
								{"unit", "u8"} },			-- 1: a parked unit without a trip and a driver, to be coupled or left by a train (MP_Coupling)
	[MP_Msg.TRAIN_STOP]		= { {"trainId", "u16"}, {"doors", "u8"}, {"load", "u8"},
								{"tripKey", "str"}, {"tripDay", "u32"}, {"stopIndex", "u8"} },
	[MP_Msg.TRAIN_DEPART]	= { {"trainId", "u16"}, {"load", "u8"} },
	-- speed: timetable speed limit of the stop the route leads to (km/h, 0 none)
	[MP_Msg.ROUTE_SET]		= { {"trainId", "u16"}, {"signal", "str"}, {"route", "u8"}, {"target", "str"}, {"speed", "u16"},
								{"aspectRoute", "str"},		-- the interlocking route the signal takes its aspect from ("": none)
								{"onSight", "u8"},			-- 1: that stop asks for on sight, + 2: a train may be on the track
								-- what the signal should show, for the log ("", 0: not known; 999: no limit)
								{"shownAspect", "str"}, {"shownSpeed", "u16"} },
	[MP_Msg.ROUTE_CANCEL]	= { {"trainId", "u16"}, {"signal", "str"} },
	[MP_Msg.TRAIN_PLATFORM]	= { {"trainId", "u16"}, {"tripKey", "str"}, {"tripDay", "u32"}, {"stopIndex", "u8"}, {"platform", "str"} },
	-- the whole list each time; from stopIndex of a trip on (up to its next entry), late in seconds
	[MP_Msg.TRAIN_DELAY]		= { {"trainId", "u16"}, {"delays", "list", { {"tripKey", "str"}, {"tripDay", "u32"}, {"stopIndex", "u8"}, {"late", "u16"}, {"growing", "u8"} } } },
	-- no train runs these trips from stopIndex on; adds to what was sent before
	[MP_Msg.RUNS_CANCELLED]	= { {"runs", "list", { {"tripKey", "str"}, {"tripDay", "u32"}, {"stopIndex", "u8"} } } },
	[MP_Msg.NIGHT_TRIPS]	= { {"tripDay", "u32"}, {"trips", "list", { {"tripKey", "str"} } } },
	[MP_Msg.TAKEOVER_REQUEST]	= { {"trainId", "u16"} },
	[MP_Msg.TAKEOVER_REPLY]	= { {"trainId", "u16"}, {"ok", "u8"}, {"reason", "str"} },
	[MP_Msg.HANDBACK]		= { {"trainId", "u16"} },
	[MP_Msg.TRAIN_CONTROL]	= { {"trainId", "u16"}, {"playerId", "u16"} },
	[MP_Msg.PLAYER_TRAIN]	= { {"trainId", "u16"}, {"segment", "u16"}, {"distance", "fix"}, {"speed", "fix"}, {"doors", "u8"},
								{"time", "u32"}, {"accel", "fix"} },	-- when it was there (the server's clock, ms: MP_Session:serverNow)
	[MP_Msg.TRAIN_MOTION]	= { {"trainId", "u16"}, {"time", "u32"}, {"segment", "u16"}, {"distance", "fix"}, {"speed", "fix"}, {"accel", "fix"} },
	-- doors of a player's train (MP_Doors): `segment`/`distance` is the end the cars are
	-- counted from; per car the unlocked sides (bit 0 left, bit 1 right, facing away from
	-- that end) and per side a bit per door, front to back, set while it opens or is open
	[MP_Msg.PLAYER_DOORS]	= { {"trainId", "u16"}, {"seq", "u16"}, {"segment", "u16"}, {"distance", "fix"},
								{"cars", "list", { {"unlocked", "u8"}, {"left", "u16"}, {"right", "u16"} } } },
	[MP_Msg.TRAIN_DOORS]	= { {"trainId", "u16"}, {"seq", "u16"}, {"segment", "u16"}, {"distance", "fix"},
								{"cars", "list", { {"unlocked", "u8"}, {"left", "u16"}, {"right", "u16"} } } },
	-- what else of a player's train others see (MP_Vehicle): level 1 outside, 2 cabs, 3 events;
	-- cars counted as in PLAYER_DOORS, keys see MP_Vehicle.lua
	[MP_Msg.PLAYER_VEHICLE]	= { {"trainId", "u16"}, {"level", "u8"},
								{"entries", "list", { {"car", "u8"}, {"key", "str"}, {"num", "fix"}, {"text", "str"} } } },
	[MP_Msg.TRAIN_VEHICLE]	= { {"trainId", "u16"}, {"level", "u8"},
								{"entries", "list", { {"car", "u8"}, {"key", "str"}, {"num", "fix"}, {"text", "str"} } } },
	-- anybody may use it, and how it should be then (MP_Use): cars counted as in PLAYER_DOORS (nobody
	-- drives: as the game lists them); kind 1 passenger door (side 1 left, 2 right; index front to
	-- back; state 1 open, 0 closed), 2 window or end door, 3 folding seat (index, state: MP_Vehicle's d, a),
	-- 4 a cab's door as 2, only while nobody drives
	[MP_Msg.PLAYER_USE]		= { {"trainId", "u16"}, {"car", "u8"}, {"kind", "u8"}, {"side", "u8"}, {"index", "u8"}, {"state", "u8"} },
	[MP_Msg.TRAIN_USE]		= { {"trainId", "u16"}, {"car", "u8"}, {"kind", "u8"}, {"side", "u8"}, {"index", "u8"}, {"state", "u8"} },
	-- change: 0 nothing (any more), 1 couple the unit that waits there (unitId: its train, 0 as long as
	-- none stands there), 2 leave one. Done: the server sends the train's TRAIN_SPAWN anew; before
	-- that the unit's TRAIN_REMOVE, or after it the TRAIN_SPAWN of the unit that was left
	[MP_Msg.TRAIN_COUPLING]	= { {"trainId", "u16"}, {"change", "u8"}, {"tripKey", "str"}, {"tripDay", "u32"}, {"stopIndex", "u8"},
								{"unitId", "u16"} },
	[MP_Msg.PLAYER_COUPLING]	= { {"trainId", "u16"}, {"change", "u8"} },
	-- per train another player drives: 1 near (outside seen), 2 cabs seen; missing: 0
	[MP_Msg.INTEREST]		= { {"trains", "list", { {"id", "u16"}, {"level", "u8"} } } },
	-- a player's avatar (MP_Avatars): state 0 none, 1 on foot, 2 in a train, 3 in a cab, 4 on
	-- a seat of a train (v24); world position and yaw always (the server's distance check); from
	-- 2 on also the train, the car (counted from the end at segment/distance) and the place in it
	[MP_Msg.PLAYER_AVATAR]	= { {"seq", "u16"}, {"state", "u8"}, {"x", "fix"}, {"y", "fix"}, {"z", "fix"}, {"yaw", "fix"}, {"speed", "fix"},
								{"trainId", "u16"}, {"car", "u8"}, {"segment", "u16"}, {"distance", "fix"},
								{"lx", "fix"}, {"ly", "fix"}, {"lz", "fix"}, {"lyaw", "fix"} },
	[MP_Msg.AVATARS]		= { {"avatars", "list", { {"id", "u16"}, {"seq", "u16"}, {"state", "u8"}, {"x", "fix"}, {"y", "fix"}, {"z", "fix"}, {"yaw", "fix"}, {"speed", "fix"},
								{"trainId", "u16"}, {"car", "u8"}, {"segment", "u16"}, {"distance", "fix"},
								{"lx", "fix"}, {"ly", "fix"}, {"lz", "fix"}, {"lyaw", "fix"} } } },
	-- where a player is, for the track plan (v29); state as in PLAYER_AVATAR
	[MP_Msg.PLAYER_PLACES]	= { {"players", "list", { {"id", "u16"}, {"state", "u8"}, {"x", "fix"}, {"y", "fix"}, {"trainId", "u16"} } } },
	-- the loaded map's track (MP_MapCheck)
	[MP_Msg.MAP_CHECK]		= { {"segments", "str"}, {"length", "fix"}, {"signals", "str"} },
	-- seconds until the local AI is to drive, 0: now (MP_Takeover:onIdle)
	[MP_Msg.PLAYER_IDLE]	= { {"trainId", "u16"}, {"seconds", "u16"} },
	-- the player's saved key (v30)
	[MP_Msg.PLAYER_KEY]		= { {"key", "str"} },
	[MP_Msg.PLAYER_LOOK]	= { {"playerId", "u16"}, {"character", "str"} },
	[MP_Msg.TRAIN_REMOVE]	= { {"trainId", "u16"}, {"reason", "u8"} },
	[MP_Msg.WORLD_CLOCK]	= { {"day", "u32"}, {"minute", "fix"}, {"timescale", "fix"}, {"weather", "u8"}, {"serverTime", "u32"} },
	[MP_Msg.TRAIN_STATES]	= { {"serverTime", "u32"}, {"trains", "list", { {"id", "u16"}, {"segment", "u16"}, {"distance", "fix"}, {"speed", "fix"},
								{"rearLeads", "u8"},	-- 1: the end with the last car is in front (MP_Puppets:create)
								{"accel", "fix"}, {"age", "u16"} } } },	-- age: how long before serverTime it was there (ms)
};

MP_Protocol.NAMES = {};
for name, id in pairs(MP_Msg) do
	MP_Protocol.NAMES[id] = name;
end;

local writers = {
	u8		= function(v) Network.writeUInt8(v); end,
	u16		= function(v) Network.writeUInt16(v); end,
	u32		= function(v) Network.writeUInt32(v); end,
	i32		= function(v) Network.writeInt32(v); end,
	str		= function(v) Network.writeString(v); end,
	fix		= function(v) Network.writeInt32(math.floor(v * 1000 + 0.5)); end,
};

local readers = {
	u8		= function() return Network.readUInt8(); end,
	u16		= function() return Network.readUInt16(); end,
	u32		= function() return Network.readUInt32(); end,
	i32		= function() return Network.readInt32(); end,
	str		= function() return Network.readString(); end,
	fix		= function() return Network.readInt32() / 1000; end,
};

local defaults = { u8 = 0, u16 = 0, u32 = 0, i32 = 0, str = "", fix = 0 };

local ranges = {
	u8		= { 0, 255 },
	u16		= { 0, 65535 },
	u32		= { 0, 4294967295 },
	i32		= { -2147483648, 2147483647 },
};

--- Writes the fields of a schema from data into the native write buffer.
function MP_Protocol.writeFields(schema, data)
	for _, field in ipairs(schema) do
		local name, kind, subSchema = field[1], field[2], field[3];
		local value = data[name];

		if kind == "list" then
			value = value or {};
			local count = math.min(#value, 255);
			Network.writeUInt8(count);
			for i = 1, count do
				MP_Protocol.writeFields(subSchema, value[i]);
			end;
		else
			if value == nil then
				value = defaults[kind];
			end;

			local range = ranges[kind];
			if range ~= nil then
				value = math.floor(value);
				value = math.max(range[1], math.min(range[2], value));
			end;

			writers[kind](value);
		end;
	end;
end;

--- Reads the fields of a schema from the native read buffer.
function MP_Protocol.readFields(schema)
	local data = {};

	for _, field in ipairs(schema) do
		local name, kind, subSchema = field[1], field[2], field[3];

		if kind == "list" then
			local count = Network.readUInt8();
			local list = {};
			for i = 1, count do
				list[i] = MP_Protocol.readFields(subSchema);
			end;
			data[name] = list;
		else
			data[name] = readers[kind]();
		end;
	end;

	return data;
end;

--- Starts a packet: header byte and message type.
function MP_Protocol.beginPacket(msgType)
	Network.writeUInt8(MP_Config.PACKET_HEADER, true);
	Network.writeUInt8(msgType);
end;

--- Difference of two u16 sequence numbers, -32768..32767.
function MP_Protocol.seqDiff(a, b)
	return ((a - b + 32768) % 65536) - 32768;
end;

function MP_Protocol.getName(msgType)
	return MP_Protocol.NAMES[msgType] or tostring(msgType);
end;
