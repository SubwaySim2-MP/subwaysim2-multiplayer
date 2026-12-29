--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Dlc.lua
--
-- Players without a DLC the server's trains use can play all the same.
--
-- The base game brings a stand-in for every DLC train ("Berlin_G1E_1x_NP": the same length and
-- numbers, but no cab, no doors and nobody inside) and all tracks and signals of the U4. The
-- game picks the stand-in by itself (ContentManager.getDataTable), so these players see every
-- train where the others see it. What they can't do is said here: drive such a train, or one
-- that runs where the game ends for them (SubwaySim_EndOfMap).
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

MP_Dlc = MP_Dlc or {};

--- Is this a DLC (its plugin, "SubwaySim_Berlin_U4") that this game does not have?
function MP_Dlc.isMissing(dlcName)
	return dlcName ~= nil and Platform ~= nil and Platform.isPluginLoaded ~= nil and not Platform.isPluginLoaded(dlcName);
end;

--- "SubwaySim_Berlin_U4" -> "Berlin U4"
function MP_Dlc.title(dlcName)
	return (tostring(dlcName):gsub("^SubwaySim_", ""):gsub("_", " "));
end;

--- The missing DLC a timetable needs, or nil.
function MP_Dlc.ofTimetable(timetable)
	local dlcName = timetable ~= nil and timetable.dlcName or nil;
	return MP_Dlc.isMissing(dlcName) and dlcName or nil;
end;

--- The missing DLC of a train composition by its name, or nil.
function MP_Dlc.ofContent(contentName)
	if contentName == nil or contentName == "" or g_contentManager == nil then
		return nil;
	end;
	local dataTable = g_contentManager:getDataTable("trainComposition", "", contentName);
	local dlcName = dataTable ~= nil and dataTable.dlcName or nil;
	return MP_Dlc.isMissing(dlcName) and dlcName or nil;
end;

--- The missing DLC of the first stand-in among a train's cars, or nil. One is enough: the game
--- lets nobody into a cab of such a train (TrainComposition.isNonUserComposition).
function MP_Dlc.ofComposition(composition)
	local missing = nil;
	composition:foreachVehicle(function(vehicle)
		local dlcName = vehicle.dataTable ~= nil and vehicle.dataTable.dlcName or nil;
		if missing == nil and MP_Dlc.isMissing(dlcName) then
			missing = dlcName;
		end;
	end);
	return missing;
end;

--- Why the player can't drive this train: the missing DLC of its cars or of the trip it is on, or nil.
function MP_Dlc.ofTrain(composition)
	return MP_Dlc.ofTimetable(composition.timetable) or MP_Dlc.ofComposition(composition);
end;
