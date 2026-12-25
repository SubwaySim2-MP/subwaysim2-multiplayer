---@type ContentManager_Mod
return {
	title			= "SWS2_Multiplayer",
	version			= "0.9.3",
	description		= "Multiplayer: join a server and take over AI trains; traffic, time, weather and the players themselves are shared",
	author			= "UBahnSimBerlin",
	targetGame		= "SubwaySim2",

	scripts			= {
		"MP_Config.lua",
		"MP_Gate.lua",
		"MP_Texts.lua",
		"MP_Protocol.lua",
		"MP_Net.lua",
		"MP_Doors.lua",
		"MP_World.lua",
		"MP_Session.lua",
		"MP_MenuDialog.lua",
		"MP_GameMode.lua",
		"MP_MapCheck.lua",
		"MP_Identity.lua",
		"MP_Puppets.lua",
		"MP_Signals.lua",
		"MP_Takeover.lua",
		"MP_Vehicle.lua",
		"MP_Avatars.lua",
		"MP_Debug.lua",
	},
};
