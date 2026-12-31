--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Night.lua
--
-- Night service before weekdays (server config night_service): the server also runs some of
-- the coming Saturday's trips on a weekday and tells which (NIGHT_TRIPS). The game registers
-- no such timetables on a weekday, so they are added here, for the departure boards, the
-- waiting passengers and the trains: a temporary ControlCenter plans the Saturday as the
-- game would, and the named trips move to the weekday.
--
--
-- Author:	divadsn
-- Date:	31/12/2026
--
--

MP_Night = MP_Night or {};

--- Local midnight and noon of a day, given as days since 1970-01-01.
local function timeOfDay(day, hour)
	local date = os.date("!*t", day * 86400);
	return os.time({ year = date.year, month = date.month, day = date.day, hour = hour, min = 0, sec = 0 });
end;

--- The id of a timetable without its date prefix, as the server names trips.
local function tripKey(timetable)
	return timetable:getLatestUniqueId():sub(#(timetable.datePrefix or "") + 1);
end;

--- The timetables of a Saturday, by trip key: what the game registers and dispatches for it,
--- with the empty runs between the trips. Planned once per scenario.
function MP_Night:saturdayTimetables(saturday)
	if self.map ~= g_scenario.map then
		self.map, self.saturdays = g_scenario.map, {};
	end;
	local found = self.saturdays[saturday];
	if found ~= nil then
		return found;
	end;
	found = {};
	self.saturdays[saturday] = found;		-- once, also if it fails
	local cc = ControlCenter:new(true);
	cc.setStationList = function(center, stations)
		center.stations = stations;		-- the real one initializes the platforms on the track
	end;
	local noon = timeOfDay(saturday, 12);
	g_scenario.map:registerTimetables(cc, noon);
	cc._suppressDispatchInfo = true;
	cc:_generateTimetables(noon);		-- with the day before and after, as the game
	local midnight = timeOfDay(saturday, 0);
	for _, timetable in pairs(cc:getTimetables()) do
		if timetable:getDate() == midnight then
			found[tripKey(timetable)] = timetable;
		end;
	end;
	return found;
end;

--- Adds the named trips of the Saturday after `day` to the game, on `day`.
--- Returns how many.
function MP_Night:add(day, keys)
	local weekday = (day + 4) % 7;			-- 0 = Sunday; day 0 (1970-01-01) was a Thursday
	local saturday = self:saturdayTimetables(day + (6 - weekday));
	local midnight = timeOfDay(day, 0);
	local prefix = os.date("%y-%m-%d_", midnight);

	-- Saturday's timetable -> the one added for this day
	local clones = self.clones[day] or {};
	self.clones[day] = clones;
	local count = 0;
	for _, key in ipairs(keys) do
		local timetable = saturday[key];
		if timetable == nil then
			self.missing = self.missing + 1;
		elseif g_controlCenter:getTimetableById(prefix .. key) == nil then
			local clone = timetable:clone(timetable.departureTime);
			clone:setDate(midnight);
			g_controlCenter:addTimetableScheduled(clone);
			clones[timetable] = clone;
			count = count + 1;
		end;
	end;

	-- linked among each other only: the rest of Saturday doesn't run today
	for timetable, clone in pairs(clones) do
		clone:setSourceTimetable(clones[timetable.sourceTimetable]);
		clone:setFollowupTimetable(clones[timetable.followupTimetable]);
	end;
	return count;
end;

--- Registers the night trips the server named, once the scenario runs. Cheap when there is
--- nothing new.
function MP_Night:update()
	if MP_World.night == nil or g_controlCenter == nil or g_scenario == nil or g_scenario.map == nil or not g_scenario.hasGameStarted then
		return;
	end;
	local list = g_controlCenter:getTimetables();
	if self.list ~= list then		-- generated anew: they are gone
		self.list, self.done, self.clones = list, {}, {};
	end;
	for day, keys in pairs(MP_World.night) do
		if self.done[day] ~= #keys then
			self.done[day] = #keys;		-- once per message, also if it fails
			self.missing = 0;
			local ok, result = pcall(self.add, self, day, keys);
			if not ok then
				MP_Net.log("Night trips: %s", tostring(result));
			else
				if result > 0 and MP_Puppets ~= nil then
					MP_Puppets.timetableIndex = nil;		-- built again with them
				end;
				MP_Net.log("Night trips for %s: %d added, %d not found in this game",
					os.date("!%Y-%m-%d", day * 86400), result, self.missing);
			end;
		end;
	end;
end;
