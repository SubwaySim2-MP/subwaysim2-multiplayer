--
--
-- SubwaySim 2 Multiplayer
-- Module MP_MenuDialog.lua
--
-- Main menu dialog while the client connects: from the first search until the map
-- starts loading it shows what happens ("Searching...", "Joining ...", "Loading the
-- map ..."), with a Cancel button. If joining fails, it shows the reason with OK.
-- Uses the game's SubwaySim 2 dialog (BaseScenario.popupClass = SSB_DialogueBox, as
-- FreePlay's questions; the legacy Popup only if that is missing), and only in the menus
-- (no scenario, a menu screen shown: not over the intro).
--
--
-- Author:	divadsn
-- Date:	18/12/2026
--
--

MP_MenuDialog = MP_MenuDialog or {};

MP_MenuDialog.popup		= nil;		-- the open dialog instance
MP_MenuDialog.text		= nil;		-- its text
MP_MenuDialog.kind		= nil;		-- "progress" (Cancel) or "result" (OK)
MP_MenuDialog.watching	= false;	-- a connect attempt is shown: report how it ends
MP_MenuDialog.dots		= 0;
MP_MenuDialog.dotTimer	= 0;

--- The game's dialog class: SS2's SSB_DialogueBox, else the legacy (SubwaySim 1 look) Popup.
function MP_MenuDialog.dialogClass()
	return SSB_DialogueBox or (BaseScenario ~= nil and BaseScenario.popupClass) or Popup;
end;

--- In the menus with a GUI to show popups on.
function MP_MenuDialog.canShow()
	return g_scenario == nil and g_GUI ~= nil and g_GUI.activeScreen ~= nil and MP_MenuDialog.dialogClass() ~= nil;
end;

function MP_MenuDialog:close()
	if self.popup ~= nil then
		local popup = self.popup;
		self.popup, self.text, self.kind = nil, nil, nil;
		pcall(g_GUI.closePopup, g_GUI, popup);
	end;
end;

--- Show `text` with one button; an open dialog of the same kind only changes its text.
function MP_MenuDialog:show(kind, text, buttonText, callback)
	if self.popup ~= nil and self.kind == kind then
		if self.text ~= text then
			self.text = text;
			-- SSB_DialogueBox keeps its text block in _textBlockId, the legacy Popup in text
			pcall(TextBlock.setText, self.popup._textBlockId or self.popup.text, text);
		end;
		return;
	end;
	self:close();
	-- SSB_DialogueBox adds a dim background if none is shown: remove it again on close
	-- (as SSB_FreePlayController._showPopup)
	local backgroundBefore = g_GUI.getBackgroundInstance ~= nil and g_GUI:getBackgroundInstance() or nil;
	local ok, popup = pcall(g_GUI.showPopup, g_GUI, MP_MenuDialog.dialogClass());
	if not ok or popup == nil then
		MP_Net.log("main menu dialog failed: %s", tostring(popup));
		return;
	end;
	self.popup, self.kind, self.text = popup, kind, text;
	if popup.setCloseCallback ~= nil then
		local background = g_GUI:getBackgroundInstance();
		popup:setCloseCallback(function()
			if background ~= nil and background ~= backgroundBefore and g_GUI:getBackgroundInstance() == background then
				g_GUI:setBackgroundClass(nil);
			end;
		end);
	end;
	popup:init(text, { buttonText }, { function()
		-- the dialog has closed itself
		if self.popup == popup then
			self.popup, self.text, self.kind = nil, nil, nil;
		end;
		if callback ~= nil then
			callback();
		end;
	end });
end;

local function serverName()
	local server = MP_Session.server;
	return server ~= nil and server.serverName ~= nil and server.serverName ~= "" and server.serverName or MP_Texts.get("$MP_Connect_TheServer");
end;

function MP_MenuDialog:progressText()
	local dots = string.rep(".", self.dots + 1);
	local state = MP_Session.state;
	if state == "scanning" then
		return MP_Texts.get("$MP_Connect_Searching", dots);
	elseif state == "joining" then
		return MP_Texts.get("$MP_Connect_Joining", serverName(), dots);
	elseif state == "connected" then
		local map = MP_Session.server ~= nil and MP_Session.server.mapName or "";
		local mapTable = map ~= "" and g_contentManager ~= nil and g_contentManager:getDataTable("map", "", map) or nil;
		return MP_Texts.get("$MP_Connect_Starting", serverName(),
			mapTable ~= nil and mapTable.title or (map ~= "" and map or MP_Texts.get("$MP_Connect_TheMap")), dots);
	end;
	return MP_Texts.get("$MP_Connect_Searching", dots);
end;

function MP_MenuDialog:updateNoPause(dt)
	if not MP_MenuDialog.canShow() then
		-- a scenario is (being) started, or no menu yet
		if g_scenario ~= nil then
			self.watching = false;
			self:close();
		end;
		return;
	end;
	MP_Texts.install();

	if MP_Session.role == "client" then
		self.dotTimer = self.dotTimer + dt;
		if self.dotTimer >= 0.5 then
			self.dotTimer = 0;
			self.dots = (self.dots + 1) % 3;
		end;
		self.watching = true;
		self:show("progress", self:progressText(), "$ui_Generic_Cancel", function()
			MP_MenuDialog.cancelled = true;
			MP_Session:stop("cancelled");
		end);

	elseif self.watching then
		-- the attempt ended in the menu: say why (not after Cancel)
		self.watching = false;
		if self.cancelled then
			self.cancelled = false;
			self:close();
		else
			self:show("result", MP_Texts.get("$MP_Connect_Failed",
				MP_Session.lastStopReason or "the connection ended"), "$ui_Generic_OK");
		end;

	elseif self.kind == "progress" then
		self:close();
	end;
end;

--- Called right before the multiplayer scenario is created (the map loads).
function MP_MenuDialog:onSessionStarting()
	self.watching = false;
	self:close();
end;

MP_Gate.addListener(MP_MenuDialog);
