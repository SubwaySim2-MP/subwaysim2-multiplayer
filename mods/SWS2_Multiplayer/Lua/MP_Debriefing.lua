--
--
-- SubwaySim 2 Multiplayer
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
--
-- A service run (to the siding and back to the other platform) gets no summary of its own. As in
-- the sandbox it is one task list with the service it follows: at the terminus the player stops,
-- drives into the siding and changes ends there. The summary is a step of these tasks
-- (addSummary): it comes in the siding, once the train stands there and before the player
-- changes ends. After it the tasks just go on, nothing is worked out anew.
--
-- The world goes on behind the summary. When the train may leave and nobody decides, the
-- server gets the train back after a while (PLAYER_IDLE, MP_Takeover:onIdle): the summary closes.
-- A service that the AI finishes gets no summary.
--
--
-- Author:	divadsn
-- Date:	25/12/2026
--
--

MP_Debriefing = MP_Debriefing or {};

local SIDING_RANGE	= 3.5;		-- m from the stop point: its rear is clear of the signal it leaves by

MP_Debriefing.current	= nil;		-- { driving, freePlay, blackbox, name, nextTimetable, screen, task }

local function T(...)
	return MP_Texts.get(...);
end;

local function log(text, ...)
	MP_Net.log("[Debriefing] " .. text, ...);
end;

--- A service run without passengers.
local function isRun(timetable)
	if timetable == nil then
		return false;
	end;
	local ok, hidden = pcall(function()
		return timetable:isHidden();
	end);
	return timetable.isServiceRun == true or ok and hidden == true;
end;

local function skipsSummary()
	return GameplaySettings ~= nil and GameplaySettings.skipDebrief == true;
end;

--- How many services the player's task list goes on with after this one: one if either of the
--- two is a service run, or without summaries (the sandbox's own number), else none.
function MP_Debriefing.followupCount(timetable)
	local nextTimetable = MP_Takeover.nextService(timetable);
	if nextTimetable == nil then
		return 0;
	end;
	return (skipsSummary() or isRun(timetable) or isRun(nextTimetable)) and 1 or 0;
end;

--- The summary as a step of the player's tasks: done once the player goes on.
local function newSummaryTask(scenario, completed)
	local task = Task:new();
	task.isTaskDisabled = function()
		return false;
	end;
	task.update = function(t)
		local driving = MP_Takeover.driving;
		if t.opened or driving ~= nil and not MP_Takeover.isStanding(driving.composition) then
			return;			-- drove past the stop before it: once the train stands
		end;
		t.opened = true;
		if t.siding ~= nil and driving ~= nil then
			MP_Debriefing.skipTurn(scenario, driving, t);
		end;
		if not MP_Debriefing:open(scenario, completed, t) then
			t.done = true;
		end;
	end;
	task.isCompleted = function(t)
		return t.done == true;
	end;
	return task;
end;

--- WORKAROUND for a bug of the game (also in its singleplayer sandbox): it ends each task list
--- with switching off the train radio, also behind a run that turns in a siding. There the player
--- has just logged in for the next service, and isn't asked to do so again. So this one logout is
--- left out.
--- Can be removed (with its call in MP_Takeover:startPlayer) once SSB_TaskStack:
--- generateFromTimetable no longer adds a logout at the end when turnaroundRunLoginDone is set.
---@param tasks table the scenario's SSB_TaskStack
function MP_Debriefing.keepLogin(tasks)
	tasks.addGenericTasks = nil;			-- the class's
	local addGenericTasks = tasks.addGenericTasks;
	tasks.addGenericTasks = function(self, taskType, ...)
		if taskType == EGenericTaskType.Logout and self._loggedInForTimetable ~= nil then
			for i = #self.tasks, 1, -1 do
				local timetable = self.tasks[i].timetable;
				if timetable ~= nil then
					if isRun(timetable) and timetable:getPassengerServiceForSetup() == self._loggedInForTimetable then
						return;
					end;
					break;
				end;
			end;
		end;
		return addGenericTasks(self, taskType, ...);
	end;
end;

--- Puts the summary into the player's new task list when it has a service and the service run
--- after it: behind the stop where the run changes ends (the siding), so before the cab is
--- switched off. A run that doesn't change ends: before it begins, at the terminus.
---@param timetable table the list's first service
---@return boolean added
function MP_Debriefing.addSummary(scenario, timetable)
	local run = scenario.lastPlayerTimetable;		-- the list's last service
	if isRun(timetable) or not isRun(run) then
		return false;
	end;
	local tasks = scenario.tasks.tasks;
	local at, stopIndex = nil, nil;			-- the task before the summary; the stop in the siding
	for i, task in ipairs(tasks) do
		if task.timetable == run then
			if task.firstStopIndex ~= nil then			-- TaskAssignTimetable
				at = i - 1;
			elseif task.stopIndex ~= nil and run:getStop(task.stopIndex).turnAround and task:cast(TaskStopAtPlatform) ~= nil then
				at, stopIndex = i, task.stopIndex;
				break;
			end;
		end;
	end;
	if at == nil or at < 1 or tasks[at + 1] == nil then
		log("No place for the summary of %s in the player's tasks", MP_Takeover.nameOf(timetable));
		return false;
	end;
	local summary = newSummaryTask(scenario, timetable);
	tasks[at]:setNextTask(summary);
	summary:setNextTask(tasks[at + 1]);
	table.insert(tasks, at + 1, summary);
	summary.siding = stopIndex ~= nil and { run = run, stopIndex = stopIndex } or nil;
	return true;
end;

--- Does the train stand at the stop? The game's own answer, or close to its stop point.
---@return boolean
local function standsAt(composition, stop)
	local ok, there = pcall(function()
		return stop.station.detectorStation:isAtPlatform(composition, stop.platform, 1);
	end);
	if ok and there then
		return true;
	end;
	local ok2, metres = pcall(function()
		local segment, distance = composition:getTrainFront(false, true);
		local aim, aimDistance = CCUtils.getPlatformAimSegment(stop, composition:getLength());
		local connected, length = RailwaySystem.getDistanceBetweenSegments(segment, distance, aim, aimDistance, 20);
		if not connected or length == nil or length > SIDING_RANGE then		-- (a ring line: all the way round)
			connected, length = RailwaySystem.getDistanceBetweenSegments(aim, aimDistance, segment, distance, 20);
		end;
		return connected and length or nil;
	end);
	return ok2 and metres ~= nil and math.abs(metres) <= SIDING_RANGE;
end;

--- The summary comes, but not in the siding: the train has left it, so the player changed ends
--- there already. The tasks for that are left out, on with the run's next stop.
---@param summary table with siding = { run, stopIndex }
function MP_Debriefing.skipTurn(scenario, driving, summary)
	local run, stopIndex = summary.siding.run, summary.siding.stopIndex;
	if standsAt(driving.composition, run:getStop(stopIndex)) then
		return;
	end;
	for _, task in ipairs(scenario.tasks.tasks) do
		if task.timetable == run and task.stopIndex ~= nil and task.stopIndex > stopIndex then
			summary:setNextTask(task);
			return;
		end;
	end;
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
	local completed = scenario.lastPlayerTimetable or scenario.freePlay ~= nil and scenario.freePlay.serviceTimetable or nil;
	if isRun(completed) then
		return false;		-- the summary came before it
	end;
	return self:open(scenario, completed, nil);
end;

--- Shows the summary of the drive so far.
---@param task table|nil the step of the task list it is; nil: the list is done
---@return boolean opened
function MP_Debriefing:open(scenario, completed, task)
	local freePlay, driving = scenario.freePlay, MP_Takeover.driving;
	if driving == nil or driving.mode ~= "player" or freePlay == nil or freePlay.serviceComposition ~= driving.composition then
		return false;
	end;
	local blackbox = scenario.blackbox;
	MP_Debriefing.startRecord(scenario);
	if skipsSummary() then
		return false;
	end;

	local nextTimetable = MP_Takeover.nextService(completed);
	if task == nil then
		scenario.currentTask = nil;		-- done; the next one comes with the decision
	end;
	self.current = {
		driving			= driving,
		freePlay		= freePlay,
		blackbox		= blackbox,
		name			= MP_Takeover.nameOf(completed, driving.service),
		nextTimetable	= nextTimetable,
		task			= task,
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

--- Is the player still to choose whether to go on with the train's next service?
function MP_Debriefing.isWaiting(driving)
	local current = MP_Debriefing.current;
	return current ~= nil and current.driving == driving and current.nextTimetable ~= nil;
end;

--- The player's choice.
function MP_Debriefing:decide(goOn)
	local current = self.current;
	self.current = nil;
	if current == nil or current.nextTimetable == nil or not isOpen(current) then
		return;
	end;
	local freePlay = current.freePlay;
	if goOn and current.task ~= nil then
		current.task.done = true;		-- the service run's tasks follow
		log("Train %d: the player goes on with %s", current.driving.trainId, MP_Takeover.nameOf(current.nextTimetable));
		freePlay:showMessage(T("$MP_Takeover_NextService", MP_Takeover.nameOf(current.nextTimetable)));
		return;
	end;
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
