---@type ContentManager_Mod
return {
	title			= "SWS2_MultiplayerServerExport",
	version			= "0.9.5",
	description		= "Exports a map's data for the SWS2_Multiplayer dedicated server (Ctrl+Shift+E in Sandbox mode)",
	author			= "UBahnSimBerlin",
	targetGame		= "SubwaySim2",

	scripts			= {
		"MPX_Job.lua",
		"MPX_Json.lua",
		"MPX_MapExport.lua",
		"MPX_GameData.lua",
		"MPX_Main.lua",
		"MPX_Recorder.lua",
	},
};
