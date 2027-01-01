--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Config.lua
--
-- Settings of the multiplayer mod.
--
--
-- Author:	divadsn
-- Date:	15/12/2026
-- Updated: divadsn - 30/12/2026 (protocol 30, mod 0.9.35)
--
--

MP_Config = MP_Config or {};

MP_Config.PROTOCOL_VERSION		= 30;
MP_Config.MOD_VERSION			= "0.9.37";	-- the same as in mod.lua and the .uplugin; the server turns down older mods than it needs
MP_Config.PACKET_HEADER			= 180;		-- first byte of every packet of this mod (the engine's own ids are 199-255)
MP_Config.PORT					= 47820;	-- UDP; server and clients bind the same port (broadcast goes to it)

MP_Config.LAN_PORT				= 47820;	-- UDP: servers in the local network answer here (PORT may be the launcher's relay)

MP_Config.PLAYER_NAME			= nil;		-- nil: "Player" + random number
MP_Config.MAX_NAME_LENGTH		= 32;
MP_Config.MAX_CHAT_LENGTH		= 200;

MP_Config.SPAWN_STATION			= nil;		-- short station name to start at in the multiplayer mode, on every map; nil: START_STATIONS
MP_Config.START_STATIONS		= { Hamburg = "BA" };	-- by map (contentName), Hamburg: Barmbek; other maps: first station
MP_Config.SPAWN_PLATFORM		= nil;		-- platform number as text; nil: the station's spawn platform

MP_Config.DISCOVERY_INTERVAL	= 1.0;		-- s between discovery broadcasts
MP_Config.DISCOVERY_DURATION	= 3.0;		-- s to collect server answers before joining
MP_Config.BROWSE_TIMEOUT		= 5.0;		-- s without an answer until the server list drops a server
MP_Config.JOIN_RETRY_INTERVAL	= 1.0;		-- s between join requests
MP_Config.JOIN_GIVE_UP			= 10.0;		-- s until a join attempt fails
MP_Config.PING_INTERVAL			= 1.0;		-- s between heartbeats
MP_Config.PING_FAST_INTERVAL	= 0.25;		-- s between the first ones after joining: the server's clock is known sooner
MP_Config.PING_FAST_COUNT		= 8;
MP_Config.TIMEOUT				= 10.0;		-- s of silence until a peer is dropped
MP_Config.LOADING_TIMEOUT		= 300.0;	-- s of silence allowed while the map loads
MP_Config.HITCH					= 2.0;		-- s: a longer frame is our own stall, not the server's silence
MP_Config.RESEND_INTERVAL		= 0.25;		-- s until an unacknowledged reliable message is resent, before the ping is known
MP_Config.RESEND_MIN			= 0.1;		-- s; with a known ping it is resent after twice the ping, then ever more rarely
MP_Config.RESEND_MAX			= 1.0;
MP_Config.RELIABLE_WINDOW		= 1024;		-- reliable messages further ahead than this are dropped

MP_Config.FIREWORKS				= false;	-- New Year's Eve (MP_Fireworks) and its setting; off until an update brings them back

MP_Config.DEBUG_KEYS			= false;	-- Ctrl+Shift+J/L/N/T/G, see MP_Debug.lua; on with My Games/SubwaySim 2/MP_Dev.lua (MP_Gate.lua)
MP_Config.VERBOSE				= false;	-- log every packet
