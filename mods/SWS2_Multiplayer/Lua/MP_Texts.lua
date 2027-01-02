--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Texts.lua
--
-- The mod's own texts for the game's text system (g_l10n), as the game's
-- texts_freeplay_<lang>.lua add theirs. Wherever the sandbox has a text for the same
-- thing (taking over and handing over a service, ...), the mod uses the sandbox's
-- ("$SSB_FreePlay_..."), so those come in every language of the game. Languages here:
-- English and German; any other falls back to English (Localisation.setLanguage).
-- Added once the main menu shows the mod's tile (Patches/MainMenu), at the latest when the
-- multiplayer mode starts (MP_GameMode).
--
--
-- Author:	divadsn
-- Date:	19/12/2026
--
--

MP_Texts = MP_Texts or {};

MP_Texts.en = {
	-- take-over (MP_Takeover)
	MP_Takeover_AIDrives		= "You have taken over %s. The AI drives it until you take control.",
	MP_Takeover_NextService		= "Next service: %s",
	MP_Takeover_IdleWarning		= "Your signal is clear. The AI takes over in %d seconds if you don't drive on.",
	MP_Takeover_IdleAI			= "The AI drives %s, as you didn't drive on. You can take control again.",
	MP_Takeover_PutBack			= "You passed a red signal. Your train is back in front of it.",
	MP_Takeover_TooShort		= "You stopped too early: the end of your train hasn't passed the departure signal yet. Drive %d m further before you change ends.",
	MP_Takeover_MovedUp			= "You changed ends too early. Your train was moved and stands in front of the departure signal now.",
	MP_Takeover_DrivenByOther	= "Another player drives this train.",
	MP_Takeover_OnlyAtPlatform	= "Trains can only be taken over at a platform with open doors.",
	MP_Takeover_ReleaseFirst	= "You have already taken over another train. Release it first.",
	MP_Takeover_NeedsDlc		= "To drive this train you need the DLC \"%s\".",
	MP_Takeover_Denied			= "The server refused: %s",
	MP_Takeover_NoAnswer		= "The server didn't answer.",
	MP_Takeover_StandFirst		= "You can take control while the train stands.",
	MP_Takeover_ConfirmRelease	= "Do you want to give %s back to the server?",
	MP_Takeover_Released		= "%s is driven by the server again.",
	-- summary at the end of a service (MP_Debriefing)
	MP_Debriefing_Title			= "Service completed: %s",
	MP_Debriefing_Continue		= "Continue: %s",
	MP_Debriefing_Close			= "Close",
	MP_Debriefing_Ask			= "%s completed. Do you want to continue with %s? Otherwise the server gets the train back.",
	MP_Menu_TakeControl			= "Take Control",
	MP_Menu_ReleaseTrain		= "Release Train",
	MP_Menu_Players				= "Players",
	MP_Menu_Server				= "Server",
	-- pause menu (MP_GameMode)
	MP_Pause_LeaveServer		= "Leave Server",
	MP_Pause_Reconnect			= "Reconnect",
	MP_Pause_ConfirmLeave		= "Do you want to leave the server? The game closes.",
	MP_Pause_ConfirmReconnect	= "Do you want to reconnect to the server? The session starts again.",
	MP_Pause_ConfirmLeaveMenu	= "Do you want to leave the server and return to the main menu?",
	-- the session ended (MP_GameMode:updateLost)
	MP_Lost_Timeout				= "The connection to the server timed out",
	MP_Lost_ServerClosed		= "The server was closed",
	MP_Lost_LeaveCloses			= "If you leave the server, the game closes.",
	-- turned away for the map (MP_MapCheck.explain)
	MP_Map_ModChanges			= "You have a mod installed which changes the map: %s. Remove it from your Mods folder, restart the game and join again.",
	MP_Map_OtherMods			= "One of your mods may change the map: %s",
	-- main menu: the tile and the server list (MP_ServerBrowser)
	MP_MainMenu_Tile			= "Multiplayer",
	MP_Browser_Title			= "Multiplayer - Servers",
	MP_Browser_Join				= "Join",
	MP_Browser_Searching		= "Searching for Servers",
	MP_Browser_Hint				= "Servers on this PC and in your local network appear here on their own.\n\nTo join a server on the internet or one with a password, pick it in the MP launcher and press Play there: the game joins it by itself.",
	MP_Browser_NoNetwork		= "No Network",
	MP_Browser_NoNetworkInfo	= "The game could not open its network connection, so it can't search for servers.",
	MP_Browser_Details			= "Map: %s\nPlayers: %d of %d",
	MP_Browser_NotPossible		= "You can't join this server.",
	MP_Browser_Full				= "This server is full.",
	MP_Browser_NoMap			= "The map \"%s\" of this server isn't installed.",
	MP_Browser_ModTooOld		= "Your multiplayer mod is too old for this server. Install the current one.",
	MP_Browser_ServerTooOld		= "This server is older than your multiplayer mod and has to be updated.",
	-- main menu: dialog while connecting (MP_MenuDialog)
	MP_Connect_TheServer		= "the server",
	MP_Connect_TheMap			= "the map",
	MP_Connect_Searching		= "Multiplayer\n\nConnecting to the server%s",
	MP_Connect_Joining			= "Multiplayer\n\nJoining '%s'%s",
	MP_Connect_Starting			= "Multiplayer\n\nConnected to '%s'.\nStarting %s%s",
	MP_Connect_Failed			= "Multiplayer\n\nCould not join the server:\n%s.",
	-- sitting down in a train (MP_Seats); the first two are the key's in the game's settings, "Take a Seat" is the game's
	ui_Settings_input_MP_SitDown_title	= "Sit Down / Stand Up",
	ui_Settings_input_MP_SitDown_desc	= "Multiplayer: takes a free seat in a train as a passenger, and gets up again.",
	-- the mod's settings (MP_Settings), on the game's System page; the first two are the sections there
	ui_Settings_system_General				= "General",
	ui_Settings_system_Multiplayer			= "Multiplayer",
	ui_Settings_system_MP_hearHorns_title	= "Other Players' Horns",
	ui_Settings_system_MP_hearHorns_desc	= "Off: you don't hear the horns of trains other players drive. Your own still sounds, and the others hear it.",
	ui_Settings_system_MP_showFireworks_title	= "New Year's Eve Fireworks",
	ui_Settings_system_MP_showFireworks_desc	= "Off: no fireworks beside the track on New Year's Eve. For you alone.",
	MP_Seats_HintStandUp		= "%s Stand up",
	MP_Seats_None				= "There is no free seat here.",
	MP_Seats_Taken				= "Another player has taken this seat.",
	-- sandbox menu
	MP_NotInMultiplayer			= "Not available in multiplayer: the server runs the trains and the world.",
	-- coupling (MP_GameMode.blockCoupling)
	MP_NoCoupling				= "In multiplayer, trains can only be coupled or uncoupled where the timetable plans it.",
	MP_Coupling_OtherCab		= "The unit at the other end of the train stays here. Uncouple it from the cab there.",
	MP_Coupling_TooFast			= "Too fast to couple: your train was put back a few metres. Try again slowly (below 13 km/h).",
	MP_Coupling_BackOff			= "Too fast to couple. Back off a little and try again slowly (below 13 km/h).",
	MP_Coupling_ServerCoupled	= "The server has coupled the unit for you, so the train can go on.",
	MP_Coupling_ServerSplit		= "The server has uncoupled the unit for you, so the train can go on.",
	MP_Coupling_Refused			= "The server didn't accept the coupling or uncoupling. The AI drives %s again.",
};

MP_Texts.de = {
	MP_Takeover_AIDrives		= "Fahrt %s übernommen. Die KI fährt, bis du die Steuerung übernimmst.",
	MP_Takeover_NextService		= "Nächste Fahrt: %s",
	MP_Takeover_IdleWarning		= "Dein Signal zeigt Fahrt. Die KI übernimmt in %d Sekunden, wenn du nicht weiterfährst.",
	MP_Takeover_IdleAI			= "Die KI fährt %s, weil du nicht weitergefahren bist. Du kannst die Steuerung wieder übernehmen.",
	MP_Takeover_PutBack			= "Du hast ein rotes Signal überfahren. Dein Zug steht wieder davor.",
	MP_Takeover_TooShort		= "Du hast zu früh angehalten: Dein Zugende ist noch nicht am Ausfahrsignal vorbei. Fahr noch %d m weiter, bevor du den Führerstand wechselst.",
	MP_Takeover_MovedUp			= "Du hast den Führerstand zu früh gewechselt. Dein Zug wurde versetzt und steht jetzt vor dem Ausfahrsignal.",
	MP_Takeover_DrivenByOther	= "Diesen Zug fährt ein anderer Spieler.",
	MP_Takeover_OnlyAtPlatform	= "Züge können nur am Bahnsteig mit offenen Türen übernommen werden.",
	MP_Takeover_ReleaseFirst	= "Du hast schon einen anderen Zug übernommen. Gib ihn zuerst frei.",
	MP_Takeover_NeedsDlc		= "Um diesen Zug zu fahren, brauchst du das DLC \"%s\".",
	MP_Takeover_Denied			= "Der Server lehnt ab: %s",
	MP_Takeover_NoAnswer		= "Der Server hat nicht geantwortet.",
	MP_Takeover_StandFirst		= "Die Steuerung kannst du übernehmen, während der Zug steht.",
	MP_Takeover_ConfirmRelease	= "Möchtest du %s an den Server zurückgeben?",
	MP_Takeover_Released		= "%s wird wieder vom Server gefahren.",
	MP_Debriefing_Title			= "Fahrt beendet: %s",
	MP_Debriefing_Continue		= "Weiter mit %s",
	MP_Debriefing_Close			= "Schließen",
	MP_Debriefing_Ask			= "%s beendet. Möchtest du mit %s weiterfahren? Sonst bekommt der Server den Zug zurück.",
	MP_Menu_TakeControl			= "Steuerung übernehmen",
	MP_Menu_ReleaseTrain		= "Zug freigeben",
	MP_Menu_Players				= "Spieler",
	MP_Menu_Server				= "Server",
	MP_Pause_LeaveServer		= "Server verlassen",
	MP_Pause_Reconnect			= "Neu verbinden",
	MP_Pause_ConfirmLeave		= "Möchtest du den Server verlassen? Das Spiel wird beendet.",
	MP_Pause_ConfirmReconnect	= "Möchtest du dich neu mit dem Server verbinden? Die Sitzung startet neu.",
	MP_Pause_ConfirmLeaveMenu	= "Möchtest du den Server verlassen und zum Hauptmenü zurückkehren?",
	MP_Lost_Timeout				= "Zeitüberschreitung bei der Verbindung zum Server",
	MP_Lost_ServerClosed		= "Der Server wurde beendet",
	MP_Lost_LeaveCloses			= "Wenn du den Server verlässt, wird das Spiel beendet.",
	MP_Map_ModChanges			= "Du hast eine Mod installiert, die die Karte verändert: %s. Entferne sie aus deinem Mods-Ordner, starte das Spiel neu und tritt wieder bei.",
	MP_Map_OtherMods			= "Eine deiner Mods verändert vielleicht die Karte: %s",
	MP_MainMenu_Tile			= "Mehrspieler",
	MP_Browser_Title			= "Mehrspieler - Server",
	MP_Browser_Join				= "Beitreten",
	MP_Browser_Searching		= "Suche nach Servern",
	MP_Browser_Hint				= "Server auf diesem PC und in deinem lokalen Netzwerk erscheinen hier von selbst.\n\nEinen Server im Internet oder mit Passwort wählst du im MP-Launcher aus und drückst dort auf Play: Das Spiel tritt ihm dann von selbst bei.",
	MP_Browser_NoNetwork		= "Kein Netzwerk",
	MP_Browser_NoNetworkInfo	= "Das Spiel konnte seine Netzwerkverbindung nicht öffnen und kann deshalb nicht nach Servern suchen.",
	MP_Browser_Details			= "Karte: %s\nSpieler: %d von %d",
	MP_Browser_NotPossible		= "Du kannst diesem Server nicht beitreten.",
	MP_Browser_Full				= "Dieser Server ist voll.",
	MP_Browser_NoMap			= "Die Karte \"%s\" dieses Servers ist nicht installiert.",
	MP_Browser_ModTooOld		= "Deine Mehrspieler-Mod ist zu alt für diesen Server. Installiere die aktuelle Version.",
	MP_Browser_ServerTooOld		= "Dieser Server ist älter als deine Mehrspieler-Mod und muss aktualisiert werden.",
	MP_Connect_TheServer		= "Server",
	MP_Connect_TheMap			= "Karte",
	MP_Connect_Searching		= "Mehrspieler\n\nVerbinde mit dem Server%s",
	MP_Connect_Joining			= "Mehrspieler\n\nTrete '%s' bei%s",
	MP_Connect_Starting			= "Mehrspieler\n\nVerbunden mit '%s'.\nStarte %s%s",
	MP_Connect_Failed			= "Mehrspieler\n\nBeitritt zum Server nicht möglich:\n%s.",
	ui_Settings_input_MP_SitDown_title	= "Hinsetzen / Aufstehen",
	ui_Settings_input_MP_SitDown_desc	= "Mehrspieler: setzt dich im Zug als Fahrgast auf einen freien Platz und lässt dich wieder aufstehen.",
	ui_Settings_system_General				= "Allgemein",
	ui_Settings_system_Multiplayer			= "Mehrspieler",
	ui_Settings_system_MP_hearHorns_title	= "Hupen anderer Spieler",
	ui_Settings_system_MP_hearHorns_desc	= "Aus: Du hörst die Hupen der Züge nicht, die andere Spieler fahren. Deine eigene geht weiter, auch für die anderen.",
	ui_Settings_system_MP_showFireworks_title	= "Silvesterfeuerwerk",
	ui_Settings_system_MP_showFireworks_desc	= "Aus: kein Feuerwerk neben der Strecke an Silvester. Gilt nur für dich.",
	MP_Seats_HintStandUp		= "%s Aufstehen",
	MP_Seats_None				= "Hier ist kein freier Sitzplatz.",
	MP_Seats_Taken				= "Auf diesem Platz sitzt schon ein anderer Spieler.",
	MP_NotInMultiplayer			= "Im Mehrspielermodus nicht verfügbar: Der Server fährt die Züge und bestimmt die Welt.",
	MP_NoCoupling				= "Im Mehrspielermodus können Züge nur dort gekuppelt oder getrennt werden, wo es der Fahrplan vorsieht.",
	MP_Coupling_OtherCab		= "Hier bleibt der Zugteil am anderen Ende stehen. Kuppel ihn vom Führerstand dort ab.",
	MP_Coupling_TooFast			= "Zu schnell zum Kuppeln: Dein Zug wurde ein paar Meter zurückgesetzt. Versuch es noch einmal langsam (unter 13 km/h).",
	MP_Coupling_BackOff			= "Zu schnell zum Kuppeln. Fahr ein Stück zurück und versuch es noch einmal langsam (unter 13 km/h).",
	MP_Coupling_ServerCoupled	= "Der Server hat den Zugteil für dich angekuppelt, damit es weitergeht.",
	MP_Coupling_ServerSplit		= "Der Server hat den Zugteil für dich abgekuppelt, damit es weitergeht.",
	MP_Coupling_Refused			= "Der Server hat das Kuppeln oder Trennen nicht angenommen. Die KI fährt %s wieder.",
};

--- Adds the texts to the game's text system (once per Lua VM).
function MP_Texts.install()
	if MP_Texts.installed or g_l10n == nil then
		return;
	end;
	MP_Texts.installed = true;
	for _, language in ipairs({ "en", "de" }) do
		for key, text in pairs(MP_Texts[language]) do
			g_l10n:addText(language, key, text);
		end;
	end;
end;

--- The text for "$key" in the game's language (English without the game's text system).
function MP_Texts.get(text, ...)
	local result;
	if g_l10n ~= nil and MP_Texts.installed then
		result = g_l10n:get(text);
	elseif type(text) == "string" and text:sub(1, 1) == "$" then
		result = MP_Texts.en[text:sub(2)] or text;
	else
		result = text;
	end;
	if select("#", ...) > 0 then
		return string.format(result, ...);
	end;
	return result;
end;
