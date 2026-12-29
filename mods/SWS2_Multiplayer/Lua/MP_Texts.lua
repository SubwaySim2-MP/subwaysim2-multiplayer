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
-- Added only once the multiplayer mode starts (MP_GameMode), so an inactive mod changes
-- nothing.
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
	-- sitting down in a train (MP_Seats); the first two are the key's in the game's settings, "Take a Seat" is the game's
	ui_Settings_input_MP_SitDown_title	= "Sit Down / Stand Up",
	ui_Settings_input_MP_SitDown_desc	= "Multiplayer: takes a free seat in a train as a passenger, and gets up again.",
	-- the mod's settings (MP_Settings), on the game's System page; the first two are the sections there
	ui_Settings_system_General				= "General",
	ui_Settings_system_Multiplayer			= "Multiplayer",
	ui_Settings_system_MP_hearHorns_title	= "Other Players' Horns",
	ui_Settings_system_MP_hearHorns_desc	= "Off: you don't hear the horns of trains other players drive. Your own still sounds, and the others hear it.",
	MP_Seats_HintStandUp		= "%s Stand up",
	MP_Seats_None				= "There is no free seat here.",
	MP_Seats_Taken				= "Another player has taken this seat.",
	-- sandbox menu
	MP_NotInMultiplayer			= "Not available in multiplayer: the server runs the trains and the world.",
	-- coupling (MP_GameMode.blockCoupling)
	MP_NoCoupling				= "Trains can't be coupled or uncoupled in multiplayer.",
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
	ui_Settings_input_MP_SitDown_title	= "Hinsetzen / Aufstehen",
	ui_Settings_input_MP_SitDown_desc	= "Mehrspieler: setzt dich im Zug als Fahrgast auf einen freien Platz und lässt dich wieder aufstehen.",
	ui_Settings_system_General				= "Allgemein",
	ui_Settings_system_Multiplayer			= "Mehrspieler",
	ui_Settings_system_MP_hearHorns_title	= "Hupen anderer Spieler",
	ui_Settings_system_MP_hearHorns_desc	= "Aus: Du hörst die Hupen der Züge nicht, die andere Spieler fahren. Deine eigene geht weiter, auch für die anderen.",
	MP_Seats_HintStandUp		= "%s Aufstehen",
	MP_Seats_None				= "Hier ist kein freier Sitzplatz.",
	MP_Seats_Taken				= "Auf diesem Platz sitzt schon ein anderer Spieler.",
	MP_NotInMultiplayer			= "Im Mehrspielermodus nicht verfügbar: Der Server fährt die Züge und bestimmt die Welt.",
	MP_NoCoupling				= "Im Mehrspielermodus können Züge nicht gekuppelt oder getrennt werden.",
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
