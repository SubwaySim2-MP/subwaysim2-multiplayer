--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/TaskStack.lua
--
-- WORKAROUND of a game bug: the radio is switched off behind a turn in a siding.
--
-- Patched game code, to be checked after a game update:
--   SSB_TaskStack: addGenericTasks, generateFromTimetable, _loggedInForTimetable, tasks
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_Debriefing ~= nil and MP_Debriefing.internal ~= nil then

local isRun = MP_Debriefing.internal.isRun;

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

end;
