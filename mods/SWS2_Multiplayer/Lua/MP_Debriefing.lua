--
--
-- U-Bahn Sim Berlin
-- Module MP_Debriefing.lua
--
-- The end of a service the player drives on a server train: the game's summary of the drive
-- (SSB_Debriefing: speeds, arrivals and departures) and the choice what comes next.
--   * "Continue": the player goes on with the train's next service
--   * "Release Train": the server gets the train back
-- After the train's last service there is nothing to choose: the server has the train back
-- already, the summary is only shown.
--
-- The game shows this summary in its timetable mode; its sandbox, which the multiplayer mode is
-- built on, goes on with the next service without asking. With the game's setting
-- "Uninterrupted Timetable Transitions" (GameplaySettings.skipDebrief) it does so here too.
-- As in the timetable mode, a short service run to the other track belongs to the drive after
-- it (followupCount).
--
-- The world goes on behind the summary. When the train may leave and nobody decides, the
-- server lets the AI drive after a while (PLAYER_IDLE, MP_Takeover:onIdle): the summary closes.
--
--
-- Author:	divadsn
-- Date:	25/12/2026
--
--

MP_Debriefing = MP_Debriefing or {};

MP_Debriefing.current	= nil;		-- { driving, freePlay, blackbox, name, nextTimetable, screen }

local SHORT_RUN = 6;		-- min: a service run shorter than this gets no summary (SSB_ScenarioTimetableMode)

local function T(...)
	return MP_Texts.get(...);
end;

local function log(text, ...)
	MP_Net.log("[Debriefing] " .. text, ...);
end;

--- How many services the player's tasks go on with after this one without a summary: one
--- after a short service run, else none.
function MP_Debriefing.followupCount(timetable)
	if timetable == nil or MP_Takeover.nextService(timetable) == nil then
		return 0;
	end;
	local ok, short = pcall(function()
		return timetable:isHidden() and timetable:getTravelTime() < SHORT_RUN;
	end);
	return ok and short and 1 or 0;
end;

--- A new drive: the record of speeds and stops starts again.
function MP_Debriefing.startRecord(scenario)
	if scenario ~= nil and Blackbox ~= nil then
		scenario.blackbox = Blackbox:new();
	end;
end;

--- The player's tasks are done (the scenario's onLastTaskCompleted).
---@return boolean handled false: the sandbox goes on as always
function MP_Debriefing:onTasksCompleted(scenario)
	local freePlay, driving = scenario.freePlay, MP_Takeover.driving;
	if driving == nil or driving.mode ~= "player" or freePlay == nil or freePlay.serviceComposition ~= driving.composition then
		return false;
	end;
	local blackbox = scenario.blackbox;
	MP_Debriefing.startRecord(scenario);
	if GameplaySettings ~= nil and GameplaySettings.skipDebrief then
		return false;
	end;

	local completed = scenario.lastPlayerTimetable or freePlay.serviceTimetable;
	local nextTimetable = MP_Takeover.nextService(completed);
	scenario.currentTask = nil;		-- done; the next one comes with the decision
	self.current = {
		driving			= driving,
		freePlay		= freePlay,
		blackbox		= blackbox,
		name			= MP_Takeover.nameOf(completed, driving.service),
		nextTimetable	= nextTimetable,
	};
	log("Train %d: %s completed", driving.trainId, self.current.name);
	if nextTimetable == nil then
		freePlay:onServiceCompleted();		-- MP_Takeover gives the train back
	end;
	self:update();
	return true;
end;

--- Is the train still the player's, with nothing else decided?
local function isOpen(current)
	return current.nextTimetable == nil
		or MP_Takeover.driving == current.driving and current.driving.mode == "player";
end;

--- The player's choice.
function MP_Debriefing:decide(goOn)
	local current = self.current;
	self.current = nil;
	if current == nil or current.nextTimetable == nil or not isOpen(current) then
		return;
	end;
	local freePlay = current.freePlay;
	if goOn then
		local ok, continued = pcall(MP_Takeover.continueWithPlayer, MP_Takeover, freePlay);
		if ok and continued then
			freePlay:showMessage(T("$MP_Takeover_NextService", MP_Takeover.nameOf(current.nextTimetable)));
			return;
		end;
		log("Train %d: cannot go on with its next service: %s", current.driving.trainId, tostring(continued));
	end;
	freePlay:onServiceCompleted();		-- MP_Takeover gives the train back
end;

--- The game's summary, with our choices on its two actions.
local function showScreen(self, current)
	local blackbox = current.blackbox;
	local screen = SSB_Debriefing:createNew("Debriefing", GUI.Z_ORDER_SCREEN);
	g_GUI:showScreen(screen);
	current.screen = screen;
	-- its "back" would leave for the main menu, and so the server
	screen.onMainMenu = function()
		g_GUI:closeScreen();
		self:decide(false);
	end;
	local onContinue, continueTitle = nil, nil;
	if current.nextTimetable ~= nil then
		onContinue = function()			-- the screen has closed itself
			self:decide(true);
		end;
		continueTitle = T("$MP_Debriefing_Continue", MP_Takeover.nameOf(current.nextTimetable));
	end;
	screen:init(blackbox, false, onContinue, continueTitle);
	TextBlock.setText(Widget.getChild(screen.id, "TextBlock_Evaluation"), T("$MP_Debriefing_Title", current.name));
	SSB_Legend.updateActionText(screen.id, EActionKey.Back,
		T(current.nextTimetable ~= nil and "$MP_Menu_ReleaseTrain" or "$MP_Debriefing_Close"));
end;

--- Only the question, should the game's screen not work.
local function ask(self, current)
	if current.nextTimetable == nil then
		self.current = nil;
		return;
	end;
	current.asked = true;
	current.freePlay:showConfirmation(T("$MP_Debriefing_Ask", current.name, MP_Takeover.nameOf(current.nextTimetable)),
		function() if self.current == current then self:decide(true); end; end,
		function() if self.current == current then self:decide(false); end; end);
end;

local function closeScreen(current)
	if current.screen ~= nil and g_GUI ~= nil and g_GUI.activeScreen == current.screen then
		pcall(g_GUI.closeScreen, g_GUI);
	end;
end;

function MP_Debriefing:update()
	local current = self.current;
	if current == nil then
		return;
	end;
	if not isOpen(current) then
		self.current = nil;
		closeScreen(current);		-- the AI drives, or the train is gone
		return;
	end;
	if current.asked or g_GUI == nil or g_GUI.activeScreen ~= nil then
		return;			-- shown, or another menu is open: after it
	end;
	if current.screen ~= nil and current.nextTimetable == nil then
		self.current = nil;		-- read and closed
		return;
	end;
	local ok, err = pcall(showScreen, self, current);
	if not ok then
		log("Cannot show the summary: %s", tostring(err));
		closeScreen(current);
		ask(self, current);
	end;
end;

function MP_Debriefing:updateNoPause(dt)
	self:update();
end;

function MP_Debriefing:onScenarioDestroyed()
	self.current = nil;
end;

MP_Gate.addListener(MP_Debriefing);
